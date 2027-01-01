//! The PPK2: the current sidecar `ppk2d.py`, spoken to in line-JSON over its stdio.

use std::io::{BufRead, BufReader, Write};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

/// A client for the `ppk2d.py` current sidecar. Protocol is **line-JSON over stdio**: the sidecar
/// first writes one startup line naming its backend, then we write one command per line and read
/// one JSON reply per line. Every reply carries `"ok"`; anything but `"ok": true` is an error
/// (its `"error"` text is surfaced). Commands:
///
/// - startup                    → `{"ok":true,"backend":"real"|"stub","port":…}` (or an error +
///   exit when no PPK2 initialises; the stub is opt-in only, `TOWER_PPK2_STUB=1`)
/// - `{"cmd":"on","mv":<mV>}`:    enable source-measure at `<mV>`
/// - `{"cmd":"off"}`:             disable the supply
/// - `{"cmd":"cycle","mv":<mV>}`: power-cycle (off→settle→on) at `<mV>` (clears the probe's
///   debug-domain residual current: confounder #1)
/// - `{"cmd":"avg","ms":<ms>}`:   sample for `<ms>` → `{"median_ua","mean_ua","samples"}`
///
/// The sidecar encodes the three known confounders (see `ppk2d.py`); this client speaks the
/// protocol with a deadline on every reply (a wedged sidecar must fail the test, not hang it). It
/// is only spawned by the `power`-gated tests.
pub struct Ppk2 {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    /// Reply lines, read by a helper thread so every wait can time out.
    replies: std::sync::mpsc::Receiver<String>,
    backend: String,
}

/// Reject any current reading above this: mid-SWD-flash the PPK2's CDC can desync and report
/// garbage tens of mA (confounder #3). A real deep-sleep floor is single-digit µA, so >50 mA is
/// never a valid STOP reading; treat it as a desync and fail loudly rather than pass/fail on noise.
pub const PPK2_SANE_MAX_UA: f64 = 50_000.0;

/// Sidecar startup budget: a venv re-exec, the `ppk2-api` import, and up to two CDC candidates'
/// stale-stream drain + calibration-read retries (~3 s each): generous, but finite.
const PPK2_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Reply budget for a non-sampling command (`on` / `off` / `cycle`, ~0.3 s settle inside).
const PPK2_CMD_TIMEOUT: Duration = Duration::from_secs(10);

/// One `avg` window from the PPK2: both statistics, because they answer different questions.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Ppk2Reading {
    /// Median of the samples: the quiescent STOP **floor** (robust to the brief periodic wake
    /// spikes).
    pub median_ua: f64,
    /// Arithmetic mean: the true average draw (what a battery sees), wake spikes included.
    pub mean_ua: f64,
    /// Plausible samples the statistics were computed over.
    pub samples: u64,
}

impl Ppk2 {
    /// Spawn the sidecar (`python3 ppk2d.py`) and read its startup line. `python3` is the
    /// launcher; the path is resolved relative to this crate so it works from any CWD. Fails
    /// unless the sidecar drives a REAL PPK2; the modelled stub (a plausible fake ~12 µA) is
    /// accepted only when `TOWER_PPK2_STUB=1` explicitly opts in to a plumbing run.
    pub fn spawn() -> Result<Self, String> {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/ppk2d.py");
        let mut child = Command::new("python3")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("HIL: spawn ppk2d.py: {e}"))?;
        let stdin = child.stdin.take().ok_or("HIL: ppk2d stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("HIL: ppk2d stdout unavailable")?;
        let (tx, replies) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut ppk2 = Self {
            child,
            stdin,
            replies,
            backend: String::new(),
        };
        let hello = ppk2.recv(PPK2_STARTUP_TIMEOUT, "startup")?;
        ppk2.backend = hello["backend"].as_str().unwrap_or_default().to_string();
        let stub_ok = std::env::var("TOWER_PPK2_STUB").is_ok_and(|v| v == "1");
        match ppk2.backend.as_str() {
            "real" => {}
            "stub" if stub_ok => eprintln!(
                "HIL: ppk2d is the MODELLED STUB (TOWER_PPK2_STUB=1), a plumbing run; its \
                 readings are fake and prove nothing about the board"
            ),
            other => {
                return Err(format!(
                    "HIL: ppk2d backend {other:?} is not a real PPK2 (startup: {hello}); refusing \
                     to measure; set TOWER_PPK2_STUB=1 only for a deliberate plumbing run"
                ));
            }
        }
        Ok(ppk2)
    }

    /// The sidecar's backend: `"real"` (a calibrated PPK2) or `"stub"` (opt-in plumbing run).
    pub fn backend(&self) -> &str {
        &self.backend
    }

    /// Wait up to `timeout` for the next reply line and require `"ok": true`. On a timeout or a
    /// closed pipe the sidecar is killed, since a late reply would desync the line protocol anyway.
    fn recv(&mut self, timeout: Duration, what: &str) -> Result<Value, String> {
        let line = match self.replies.recv_timeout(timeout) {
            Ok(line) => line,
            Err(e) => {
                let _ = self.child.kill();
                let why = match e {
                    std::sync::mpsc::RecvTimeoutError::Timeout => format!("no reply within {timeout:?}"),
                    std::sync::mpsc::RecvTimeoutError::Disconnected => "closed the pipe".to_string(),
                };
                return Err(format!(
                    "HIL: ppk2d {why} ({what}); killed it (its stderr is above)"
                ));
            }
        };
        parse_reply(&line).map_err(|e| format!("HIL: ppk2d {what} failed: {e}"))
    }

    fn send(&mut self, command: Value, timeout: Duration) -> Result<Value, String> {
        writeln!(self.stdin, "{command}").map_err(|e| format!("HIL: ppk2d write: {e}"))?;
        self.stdin.flush().map_err(|e| format!("HIL: ppk2d flush: {e}"))?;
        self.recv(timeout, &command.to_string())
    }

    /// Power-cycle the supply at `mv`: the standard preamble to any measurement, because a
    /// debug probe leaves the STM32 debug domain powered (~+200 µA) until a clean power cycle
    /// (confounder #1). Always cycle before measuring.
    pub fn cycle(&mut self, mv: u32) -> Result<(), String> {
        self.send(json!({ "cmd": "cycle", "mv": mv }), PPK2_CMD_TIMEOUT)
            .map(drop)
    }

    /// Enable the supply at `mv`.
    pub fn on(&mut self, mv: u32) -> Result<(), String> {
        self.send(json!({ "cmd": "on", "mv": mv }), PPK2_CMD_TIMEOUT)
            .map(drop)
    }

    /// Disable the supply.
    pub fn off(&mut self) -> Result<(), String> {
        self.send(json!({ "cmd": "off" }), PPK2_CMD_TIMEOUT).map(drop)
    }

    /// Sample the current for `ms` milliseconds: median (the STOP floor) and mean (the average
    /// draw), in microamps. Rejects an insane reading (> [`PPK2_SANE_MAX_UA`]) as a CDC desync
    /// rather than returning noise.
    pub fn measure(&mut self, ms: u32) -> Result<Ppk2Reading, String> {
        let timeout = PPK2_CMD_TIMEOUT + Duration::from_millis(u64::from(ms));
        let reply = self.send(json!({ "cmd": "avg", "ms": ms }), timeout)?;
        let reading: Ppk2Reading =
            serde_json::from_value(reply).map_err(|e| format!("HIL: ppk2d avg reply: {e}"))?;
        let worst = reading.median_ua.max(reading.mean_ua);
        if worst > PPK2_SANE_MAX_UA {
            return Err(format!(
                "HIL: PPK2 reading {worst:.0} µA > {PPK2_SANE_MAX_UA:.0} µA: CDC desync (do not \
                 sample mid-flash); retry after the flash settles"
            ));
        }
        Ok(reading)
    }
}

impl Drop for Ppk2 {
    fn drop(&mut self) {
        // Best-effort: cut the supply and reap the sidecar so a panicking test doesn't leave the
        // board powered or the process lingering. Bounded (a wedged sidecar gets the command
        // timeout, then the kill), so Drop can never hang the test binary.
        let _ = self.off();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A reply line, when it says `"ok": true`; its error otherwise.
fn parse_reply(line: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(line) {
        Ok(reply) if reply["ok"] == true => Ok(reply),
        Ok(reply) => Err(reply["error"].as_str().unwrap_or(line).to_string()),
        Err(_) => Err(line.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_read_by_its_ok() {
        let avg = "{\"ok\": true, \"median_ua\": 5.1, \"mean_ua\": 9.75, \"samples\": 98000}";
        let reading: Ppk2Reading = serde_json::from_value(parse_reply(avg).unwrap()).unwrap();
        assert_eq!(
            reading,
            Ppk2Reading {
                median_ua: 5.1,
                mean_ua: 9.75,
                samples: 98_000
            }
        );
        let err = "{\"ok\": false, \"error\": \"averaged 6e4 \\u00b5A > max \\\"x\\\", ok\"}";
        assert_eq!(parse_reply(err).unwrap_err(), "averaged 6e4 µA > max \"x\", ok");
        // What is not a reply at all is its own error.
        assert_eq!(parse_reply("Traceback").unwrap_err(), "Traceback");
        assert!(serde_json::from_value::<Ppk2Reading>(json!({ "ok": true })).is_err());
    }
}
