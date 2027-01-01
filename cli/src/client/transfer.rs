//! `tower nodes export` and `tower nodes import`: the nodes of a gateway with their keys, to move them to
//! another dongle without pairing every one again.
//!
//! A key moves with its two counter floors, above which every message of either side has been so far: the
//! gateway that goes on with the key has to start above them, or it would use a nonce twice
//! (docs/security-model.md). So this is for the moment of the move and no backup: a file from before is
//! behind the counters, and nothing can tell.

use std::io::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use tower_host::term::sanitize_line;
use tower_mqtt::api::answer::{Added, Network, RevealedKey};
use tower_mqtt::api::{NodeCredentials, Request};
use tower_mqtt::client::Session;
use tower_mqtt::payload::{Node, SCHEMA};

use super::called;
use crate::ui::count;

/// What the file holds: the gateway's network, as the nodes know it, and each node as `node_add` takes
/// it.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Export {
    /// The MQTT schema whose `node_add` this is.
    schema: u32,
    gateway: Network,
    nodes: Vec<NodeCredentials>,
}

pub(super) fn export(s: &mut Session, file: &Path) -> Result<()> {
    let gateway: Network = s.request(&Request::Describe)?;
    let nodes: Vec<Node> = s.request(&Request::NodeList)?;
    let mut export = Export {
        schema: SCHEMA,
        gateway,
        nodes: Vec::new(),
    };
    for node in &nodes {
        let addr = node.addr.clone();
        let revealed: RevealedKey = s
            .request(&Request::NodeKeyReveal { addr })
            .with_context(|| format!("the key of {}", called(node)))?;
        match credentials(node, revealed) {
            Some(credentials) => export.nodes.push(credentials),
            None => eprintln!(
                "[tower] left out {}: the gateway does not know how far its key was used; pair it again there",
                called(node)
            ),
        }
    }
    write_secret(file, &serde_json::to_vec_pretty(&export)?)
        .with_context(|| format!("writing {}", file.display()))?;
    println!("{} in {}", count(export.nodes.len(), "node"), file.display());
    eprintln!(
        "[tower] the file holds their keys. Import it now, and let this gateway send nothing more: after that \
         the file is out of date"
    );
    Ok(())
}

/// The node as another gateway takes it; `None` if its key must not move (its counter's history is not
/// known).
fn credentials(node: &Node, revealed: RevealedKey) -> Option<NodeCredentials> {
    (revealed.tx_floor != u32::MAX).then(|| NodeCredentials {
        addr: node.addr.clone(),
        key: revealed.key,
        name: Some(node.name.clone()).filter(|n| !n.is_empty()),
        class: Some(node.class),
        tx_floor: revealed.tx_floor,
        rx_floor: revealed.rx_floor,
    })
}

/// A new file that only its owner can read. One that exists is not written over: it may be the only copy
/// of other keys.
fn write_secret(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(file)?;
    out.write_all(text)?;
    out.write_all(b"\n")
}

pub(super) fn import(s: &mut Session, file: &Path) -> Result<()> {
    let text = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let export = parse(&text).with_context(|| format!("{}", file.display()))?;
    let here: Network = s.request(&Request::Describe)?;
    same_network(&export.gateway, &here)?;
    let registered: Vec<Node> = s.request(&Request::NodeList)?;
    let mut added = 0;
    for node in export.nodes {
        let name = node.name.clone().unwrap_or_else(|| node.addr.clone());
        let name = sanitize_line(&name).into_owned();
        // It has a key here, and has moved on with it: the one in the file would take its counters back.
        if registered.iter().any(|n| n.addr == node.addr) {
            eprintln!("[tower] left {name} as it is: the gateway has it already");
            continue;
        }
        s.request::<Added>(&Request::NodeAdd(node))
            .with_context(|| format!("adding {name} ({added} added before it)"))?;
        println!("added {name}");
        added += 1;
    }
    println!("{} added", count(added, "node"));
    Ok(())
}

fn parse(text: &[u8]) -> Result<Export> {
    // The schema first: a file of another one may not even read as this.
    let value: serde_json::Value = serde_json::from_slice(text)?;
    match value.get("schema").and_then(serde_json::Value::as_u64) {
        Some(schema) if schema == u64::from(SCHEMA) => Ok(serde_json::from_value(value)?),
        Some(schema) => bail!("written for MQTT schema {schema}, and this is {SCHEMA}"),
        None => bail!("not a file of `tower nodes export`"),
    }
}

/// A node sends to one address, on one band and channel, and no gateway can tell it another: the new one
/// has to take the place of the old one exactly.
fn same_network(old: &Network, new: &Network) -> Result<()> {
    let set: String = [
        ("addr", &old.addr, &new.addr),
        ("band", &old.band, &new.band),
        ("channel", &old.channel.to_string(), &new.channel.to_string()),
    ]
    .into_iter()
    .filter(|(_, old, new)| old != new)
    .map(|(name, old, _)| format!("`system settings set {name}={}`, ", sanitize_line(old)))
    .collect();
    if set.is_empty() {
        return Ok(());
    }
    bail!(
        "these nodes look for another network than this gateway's: on its USB console, {set}`system reboot`, \
         then import again"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_mqtt::api::NodeKey;
    use tower_mqtt::payload::{Class, Health};

    fn network(addr: &str, channel: u8) -> Network {
        Network {
            addr: addr.into(),
            band: "eu868".into(),
            channel,
        }
    }

    fn node() -> Node {
        Node {
            addr: "0x0000ab12".into(),
            name: "hall".into(),
            kind: "climate".into(),
            table: None,
            class: Class::Sleeping,
            last_seen: None,
            health: Health::Unknown,
            rssi: None,
            uplinks: 0,
            queued: 0,
            renewing: false,
        }
    }

    fn revealed(tx_floor: u32) -> RevealedKey {
        RevealedKey {
            addr: "0x0000ab12".into(),
            key: NodeKey([7; 16]),
            tx_floor,
            rx_floor: 5,
        }
    }

    #[test]
    fn a_key_moves_with_its_floors_or_not_at_all() {
        let moved = credentials(&node(), revealed(900)).unwrap();
        assert_eq!((moved.tx_floor, moved.rx_floor), (900, 5));
        assert_eq!(moved.name.as_deref(), Some("hall"));
        assert_eq!(credentials(&node(), revealed(u32::MAX)), None);

        let export = Export {
            schema: SCHEMA,
            gateway: network("0x0000c0de", 0),
            nodes: vec![moved],
        };
        assert_eq!(parse(&serde_json::to_vec(&export).unwrap()).unwrap(), export);
        let why = |text: &str| parse(text.as_bytes()).unwrap_err().to_string();
        assert!(why(r#"{"schema":8,"nodes":{}}"#).contains("schema 8"));
        assert!(why(r#"{"nodes":[]}"#).contains("not a file of"));
    }

    #[test]
    fn a_gateway_of_another_address_or_channel_is_told_apart() {
        let old = network("0x0000c0de", 1);
        assert!(same_network(&old, &old).is_ok());
        let why = same_network(&old, &network("0x0000beef", 0))
            .unwrap_err()
            .to_string();
        let set =
            "`system settings set addr=0x0000c0de`, `system settings set channel=1`, `system reboot`, then";
        assert!(why.contains(set), "{why}");
    }

    #[test]
    fn a_file_of_keys_is_its_owners_and_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nodes.json");
        write_secret(&file, b"{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(write_secret(&file, b"other").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{}\n");
    }
}
