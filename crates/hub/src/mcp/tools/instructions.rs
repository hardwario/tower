//! What the model reads first: what the tools reach and how to use them, with the node kinds
//! from the property tables, so a new kind or property shows up here by itself.

use tower_protocol::props::{self, Access, Class, Kind, Prop};

use super::views::unit;
use crate::settable;

/// One of a kind's own properties: its name, its unit, and whether it is set or an event.
fn property(p: &Prop) -> String {
    let notes: Vec<&str> = [
        unit(p),
        settable(p).is_ok().then_some("settable"),
        (p.access == Access::Event).then_some("event"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match notes.as_slice() {
        [] => p.name.to_string(),
        notes => format!("{} ({})", p.name, notes.join(", ")),
    }
}

/// A kind's line: its name, its class and its own properties.
fn kind(k: &Kind) -> String {
    let class = match k.class {
        Class::Sleeping => "sleeping",
        Class::Listening => "listening",
    };
    let own = match k.props {
        [] => "the common properties only".to_string(),
        props => props.iter().map(property).collect::<Vec<_>>().join(", "),
    };
    format!("- {} ({class}): {own}", k.name)
}

pub(super) fn instructions() -> String {
    let kinds = props::KINDS.iter().map(kind).collect::<Vec<_>>().join("\n");
    format!(
        "TOWER Playground's view of a HARDWARIO TOWER radio network: a gateway (a Radio Dongle on this \
computer, or another computer's gateway) and the nodes paired with it, boards running a TOWER app. \
Name a node by its address (0x0000ab12) or its exact name. Values carry their units; times are local. \
Start with get_app_status or list_nodes; get_node gives a node's values and what can be set on it.\n\n\
Every node has temperature/system (°C, the Core Module's own thermometer, a little above the room \
when powered by USB), the button and tilt events, and settings such as heartbeat, sample-period and \
led. The kinds and their own properties:\n{kinds}\n\n\
A listening node takes a set or a shell line at once; a sleeping node only after its next uplink (at \
the latest after its heartbeat, 900 s by default). A set is confirmed by the node's next report of \
the property.\n\n\
The app keeps what the nodes say (get_history) and runs rules while it is open (list_rules): for \
\"when this happens, do that\" save a rule rather than watch the nodes yourself.\n\n\
The tools that change anything (start_pairing, cancel_pairing, pair_by_cable, set_property, save_rule, \
run_rule, delete_rule, rename_node, remove_node, renew_node_key, reboot_gateway, reset_device, flash_firmware, node_shell, mqtt_publish, \
update_settings) are listed only while the app's settings allow control (api.allow_control in \
settings.json, which no tool changes).\n\n\
A simulated app (get_app_status: simulated) runs a simulated gateway and nodes and leaves the boards \
on USB alone: the board tools refuse there."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_name_every_kind() {
        let text = instructions();
        for kind in props::KINDS {
            assert!(text.contains(&format!("- {} (", kind.name)), "{}", kind.name);
        }
        assert!(text.contains("power-relay (settable)"), "{text}");
        assert!(text.contains("setpoint (°C, settable)"), "{text}");
    }
}
