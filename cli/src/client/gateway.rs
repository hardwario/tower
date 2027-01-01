//! `tower gateway status` and `tower gateway reboot`: the running gateway, over MQTT. A script gets its
//! state as an exit code without owning any serial port.

use std::time::Duration;

use anyhow::{Result, bail};
use clap::Subcommand;
use tower_mqtt::api::Request;
use tower_mqtt::client::{ClientError, Session};
use tower_mqtt::payload::{GatewayState, SCHEMA, Stats, Status};
use tower_mqtt::topics;

use super::{MqttOpts, connect, line};
use crate::ui::ago;

#[derive(Subcommand, Debug)]
pub(crate) enum GatewayCmd {
    /// Say how the running gateway is: its state, its network, what it heard.
    #[command(
        after_help = "Exits with 0 when the gateway is online and with 4 when it is not: the bridge does not run, \
                      or it does and its dongle does not answer."
    )]
    Status {
        /// Print it as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        mqtt: MqttOpts,
    },
    /// Restart its dongle, and wait until it is back.
    Reboot {
        #[command(flatten)]
        mqtt: MqttOpts,
    },
}

/// How long `reboot` waits for the gateway's new session (it boots in a few seconds).
const REBOOT_WAIT: Duration = Duration::from_secs(20);
/// How long what the broker retains may take to come.
const RETAINED: Duration = Duration::from_secs(2);

pub(crate) fn run(cmd: GatewayCmd) -> Result<()> {
    match cmd {
        GatewayCmd::Status { json, mqtt } => status(&mut connect(&mqtt)?, json),
        GatewayCmd::Reboot { mqtt } => reboot(&mut connect(&mqtt)?),
    }
}

/// The gateway's word about itself, or that there has never been one here.
fn read_status(s: &mut Session) -> Result<Status> {
    let Some(status) = s.gateway(RETAINED, |_| true)? else {
        return Err(ClientError::Offline.into());
    };
    if status.schema != SCHEMA {
        return Err(ClientError::Schema(status.schema).into());
    }
    Ok(status)
}

fn reboot(s: &mut Session) -> Result<()> {
    let before = read_status(s)?.session_id;
    s.request::<()>(&Request::Reboot)?;
    eprintln!("[tower] the gateway restarts…");
    let back = |now: &Status| {
        now.state == GatewayState::Online && now.session_id.is_some() && now.session_id != before
    };
    let Some(status) = s.gateway(REBOOT_WAIT, back)? else {
        bail!(
            "the gateway is not back within {} s (`tower gateway status` says how it is)",
            REBOOT_WAIT.as_secs()
        );
    };
    println!(
        "the gateway is back, session {}",
        status.session_id.unwrap_or_default()
    );
    Ok(())
}

fn status(s: &mut Session, json: bool) -> Result<()> {
    let status = read_status(s)?;
    let topic = topics::gateway_stats(s.prefix());
    let stats: Option<Stats> = s
        .retained(&topic, RETAINED)?
        .and_then(|raw| serde_json::from_slice(&raw).ok());
    if json {
        let mut value = serde_json::to_value(&status)?;
        value["stats"] = serde_json::to_value(&stats)?;
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        for line in lines(&status, stats.as_ref()) {
            println!("{line}");
        }
    }
    // What was asked for is printed; whether all is well is the exit code.
    if status.state == GatewayState::Online {
        Ok(())
    } else {
        Err(ClientError::Offline.into())
    }
}

fn lines(status: &Status, stats: Option<&Stats>) -> Vec<String> {
    if status.state == GatewayState::Offline {
        // The broker said this for a bridge that is gone: the other fields are empty, not data.
        return vec![line("state", "offline (the bridge does not run)")];
    }
    let state = match status.state {
        GatewayState::Degraded => "degraded (the dongle does not answer)",
        other => other.name(),
    };
    let mut lines = vec![
        line("state", state),
        line("addr", &status.addr),
        line(
            "firmware",
            format!("{} {}", status.firmware, status.firmware_version).trim_end(),
        ),
        line("port", &status.serial_port),
        line("wire", &format!("{}, MQTT schema {}", status.wire, status.schema)),
    ];
    if let Some(stats) = stats {
        lines.extend([
            line("nodes", &stats.nodes.to_string()),
            // (`ago` has no word for less than 2 s but `now`.)
            line(
                "uplinks",
                &format!("{} in {}", stats.uplinks, ago(stats.uptime.max(2))),
            ),
            line("queued", &stats.queued.to_string()),
        ]);
        if let (Some(rssi), Some(channel)) = (stats.rssi, stats.channel) {
            lines.push(line("radio", &format!("{rssi} dBm on channel {channel}")));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_reads_as_lines_and_is_escaped() {
        let status = Status {
            state: GatewayState::Online,
            schema: SCHEMA,
            addr: "0x0000c0de".into(),
            firmware: "radio_gateway\x1b[2J".into(),
            firmware_version: "v1.2.0".into(),
            session_id: Some(7),
            wire: "console 0x1111 radio 0x2222".into(),
            serial_port: "/dev/ttyUSB0".into(),
        };
        let stats = Stats {
            uptime: 7200,
            nodes: 2,
            uplinks: 40,
            queued: 0,
            rssi: Some(-97),
            channel: Some(1),
        };
        insta::assert_snapshot!(lines(&status, Some(&stats)).join("\n"));
        let degraded = Status {
            state: GatewayState::Degraded,
            ..status.clone()
        };
        assert_eq!(
            lines(&degraded, None)[0],
            "state:     degraded (the dongle does not answer)"
        );
        // Of a last will nothing else is known.
        let gone = Status {
            state: GatewayState::Offline,
            ..status
        };
        assert_eq!(lines(&gone, None).len(), 1);
    }
}
