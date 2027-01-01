//! `tower nodes queue` and `tower nodes unqueue`: the commands on their way to a node.

use std::num::NonZeroU16;
use std::time::Duration;

use anyhow::Result;
use tower_host::term::sanitize_line;
use tower_mqtt::api::Request;
use tower_mqtt::client::Session;
use tower_mqtt::payload::{Command, QueueState, Queued};
use tower_mqtt::topics;

use super::columns;
use crate::props::plain;

/// What waits for the node at `addr`.
pub(super) fn read(s: &mut Session, addr: u32) -> Result<Vec<Queued>> {
    let topic = topics::node_queue(s.prefix(), addr);
    let entries = s
        .retained(&topic, Duration::from_secs(2))?
        .and_then(|raw| serde_json::from_slice(&raw).ok());
    Ok(entries.unwrap_or_default())
}

pub(super) fn show(s: &mut Session, node: &str, json: bool) -> Result<()> {
    let (addr, _) = s.find_node(node)?;
    let entries = read(s, addr)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else if entries.is_empty() {
        println!("nothing is queued");
    } else {
        for line in lines(&entries) {
            println!("{line}");
        }
    }
    Ok(())
}

fn lines(entries: &[Queued]) -> Vec<String> {
    let header = ["REF", "STATE", "COMMAND"].map(String::from);
    let rows: Vec<_> = std::iter::once(header).chain(entries.iter().map(row)).collect();
    columns(&rows, [true, false, false])
}

fn row(e: &Queued) -> [String; 3] {
    let state = match e.state {
        QueueState::Waiting => "waiting",
        QueueState::Queued => "queued",
        QueueState::Delivered => "delivered",
    };
    let at = e.r#ref.map_or("-".into(), |r| r.to_string());
    let what = match &e.what {
        Command::Set { prop, value } => format!("set {prop} {}", plain(value)),
        Command::Shell { line, .. } => format!("shell \"{line}\""),
        Command::Time => "the time, which the node asked for".into(),
        Command::Describe => "a question: what the node is".into(),
    };
    [at, state.into(), what]
}

pub(super) fn drop(s: &mut Session, node: &str, at: Option<NonZeroU16>) -> Result<()> {
    s.request::<()>(&Request::QueueDrop {
        addr: node.into(),
        r#ref: at,
    })?;
    match at {
        Some(at) => println!("took back {at}"),
        None => println!("took back everything that waited for {}", sanitize_line(node)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_reads_as_a_line_and_is_escaped() {
        let queued = |at, state, what| Queued {
            r#ref: at,
            state,
            what,
        };
        let set = Command::Set {
            prop: "power-relay".into(),
            value: true.into(),
        };
        let shell = Command::Shell {
            id: "u1".into(),
            line: "evil\x1b[2J".into(),
        };
        let rows = [
            queued(None, QueueState::Waiting, set),
            queued(Some(12), QueueState::Delivered, shell),
            queued(Some(13), QueueState::Queued, Command::Time),
            queued(Some(14), QueueState::Queued, Command::Describe),
        ];
        insta::assert_snapshot!(lines(&rows).join("\n"));
    }
}
