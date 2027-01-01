//! The app's settings as the tools show and change them: `settings.json` with its secrets
//! hidden, and an allowlist of what a client may change.

use serde_json::{Map, Value, json};

use super::error::ToolError;
use crate::{Applied, Settings};

/// The settings `update_settings` may change, as dotted paths of `settings.json`. Access is not
/// among them: the API (a client must not widen, or narrow, its own access), the embedded broker
/// (its address opens it to the network, its login and TLS guard it), the remote broker (its
/// login and TLS, and its host and port: the app logs in to whatever host they name, so a client
/// that could change them could send itself the stored login). An allowlist, so a setting added
/// later stays out until it is named here; every secret is outside it, so a hidden value read by
/// `get_settings` can never be written back, nor sent anywhere else.
pub(super) const CHANGEABLE: &[&str] = &[
    "theme",
    "language",
    "gateway.mode",
    "gateway.port",
    "gateway.reset_on_attach",
    "prefix",
    "retention_days",
    "mqtt_log_size",
    "notifications.node_lost",
    "notifications.gateway_lost",
    "notifications.pairing",
    "check_for_updates",
    "autostart",
];

/// The settings `get_settings` hides (a non-empty one reads as [`HIDDEN`]), as dotted paths of
/// `settings.json`.
pub(super) const SECRETS: &[&str] = &[
    "api.token",
    "broker.password",
    "broker.tls_identity_password",
    "remote.password",
    "remote.client_identity_password",
];

/// What a hidden secret reads as.
pub(super) const HIDDEN: &str = "(hidden)";

/// A dotted settings path as a JSON pointer.
pub(super) fn pointer(path: &str) -> String {
    format!("/{}", path.replace('.', "/"))
}

/// The settings as `settings.json` holds them, the secrets hidden.
pub(super) fn masked(settings: &Settings) -> Value {
    let mut value = serde_json::to_value(settings).unwrap_or(Value::Null);
    for path in SECRETS {
        if let Some(v) = value.pointer_mut(&pointer(path))
            && v.as_str().is_some_and(|s| !s.is_empty())
        {
            *v = json!(HIDDEN);
        }
    }
    value
}

/// Every leaf of `changes` with its dotted path (an object is a section, anything else a value).
fn leaves<'a>(prefix: &str, changes: &'a Map<String, Value>) -> Vec<(String, &'a Value)> {
    changes
        .iter()
        .flat_map(|(key, value)| {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            // An empty section is a leaf of its own, which no path of the allowlist names.
            match value.as_object() {
                Some(section) if !section.is_empty() => leaves(&path, section),
                _ => vec![(path, value)],
            }
        })
        .collect()
}

/// `current` with `changes` merged in, and the paths whose value differs. Refuses the whole
/// change, before anything is merged, when a path is not a setting or not in [`CHANGEABLE`]; a
/// value of the wrong type is refused by the settings' own types.
pub(super) fn merged(
    current: &Settings,
    changes: &Map<String, Value>,
) -> Result<(Settings, Vec<String>), ToolError> {
    let mut value = serde_json::to_value(current).map_err(|e| ToolError::Setting(e.to_string()))?;
    let given = leaves("", changes);
    if let Some((path, _)) = given
        .iter()
        .find(|(path, _)| !CHANGEABLE.contains(&path.as_str()))
    {
        return Err(ToolError::Setting(match value.pointer(&pointer(path)) {
            Some(Value::Object(_)) => {
                format!("'{path}' is a section: give its settings, as get_settings shows them")
            }
            Some(_) => format!(
                "'{path}' cannot be changed over MCP (the API, the broker and the logins are the \
                 app's own: settings.json while the app is closed); these can: {}",
                CHANGEABLE.join(", ")
            ),
            None => format!(
                "there is no setting '{path}'; these can be changed: {}",
                CHANGEABLE.join(", ")
            ),
        }));
    }
    let mut changed = Vec::new();
    for (path, new) in given {
        let Some(slot) = value.pointer_mut(&pointer(&path)) else {
            return Err(ToolError::Setting(format!("there is no setting '{path}'")));
        };
        if slot != new {
            *slot = new.clone();
            changed.push(path);
        }
    }
    let settings = serde_json::from_value(value)
        .map_err(|e| ToolError::Setting(format!("the settings do not fit: {e}")))?;
    Ok((settings, changed))
}

/// What `update_settings` answers: what changed, the values the service adjusted into range
/// (`wanted` as asked, `saved` as saved), and when it takes effect.
pub(super) fn updated(changed: &[String], wanted: &Settings, saved: &Settings, applied: Applied) -> Value {
    let (wanted, saved) = (
        serde_json::to_value(wanted).unwrap_or(Value::Null),
        serde_json::to_value(saved).unwrap_or(Value::Null),
    );
    let adjusted: Map<String, Value> = changed
        .iter()
        .filter_map(|path| {
            let saved = saved.pointer(&pointer(path))?;
            (wanted.pointer(&pointer(path)) != Some(saved)).then(|| (path.clone(), saved.clone()))
        })
        .collect();
    let mut out = json!({ "changed": changed, "applied": applied });
    if !adjusted.is_empty() {
        out["adjusted"] = Value::Object(adjusted);
    }
    if applied == Applied::AtNextStart {
        out["note"] = json!(
            "Saved; the gateway runs already, so the gateway, the broker and the prefix change at the \
             app's next start."
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn only_the_changeable_settings_change() {
        let current = Settings::default().validated();
        let (new, mut changed) = merged(
            &current,
            &changes(json!({ "theme": "dark", "notifications": { "pairing": false }, "language": "system" })),
        )
        .unwrap();
        assert_eq!(new.theme, crate::settings::Theme::Dark);
        assert!(!new.notifications.pairing);
        changed.sort();
        assert_eq!(
            changed,
            ["notifications.pairing", "theme"],
            "language did not differ"
        );
        assert_eq!(new.api, current.api);

        // Access is refused whole, before anything merges; so is a path that is no setting.
        for refused in [
            json!({ "theme": "dark", "api": { "allow_control": false } }),
            json!({ "api": { "token": "0123456789abcdef0123" } }),
            json!({ "broker": { "bind": "0.0.0.0:1883" } }),
            json!({ "remote": { "password": "x" } }),
            json!({ "remote": { "ca": "/tmp/evil.pem" } }),
            json!({ "remote": { "host": "evil.example" } }),
            json!({ "remote": { "port": 1884 } }),
            json!({ "version": 2 }),
        ] {
            let e = merged(&current, &changes(refused.clone()))
                .unwrap_err()
                .to_string();
            assert!(e.contains("cannot be changed"), "{refused}: {e}");
        }
        let e = merged(&current, &changes(json!({ "colour": "red" })))
            .unwrap_err()
            .to_string();
        assert!(e.contains("no setting 'colour'"), "{e}");
        let e = merged(&current, &changes(json!({ "api": {} })))
            .unwrap_err()
            .to_string();
        assert!(e.contains("is a section"), "an empty section is no change: {e}");
        let e = merged(&current, &changes(json!({ "gateway": "remote" })))
            .unwrap_err()
            .to_string();
        assert!(e.contains("is a section"), "{e}");
        // A value of the wrong type is refused by the settings' own types.
        let e = merged(&current, &changes(json!({ "theme": "blue" })))
            .unwrap_err()
            .to_string();
        assert!(e.contains("do not fit"), "{e}");
    }

    #[test]
    fn every_changeable_setting_exists_and_no_secret_is_changeable() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        for path in CHANGEABLE {
            let v = value.pointer(&pointer(path));
            assert!(v.is_some_and(|v| !v.is_object()), "{path}");
        }
        for path in SECRETS {
            assert!(!CHANGEABLE.iter().any(|c| path.starts_with(c)), "{path}");
        }
    }

    #[test]
    fn an_update_says_what_was_adjusted_and_when_it_applies() {
        let wanted = Settings {
            retention_days: 99_999,
            ..Settings::default()
        };
        let saved = wanted.clone().validated();
        let changed = ["retention_days".to_string()];
        let now = updated(&changed, &wanted, &saved, Applied::Now);
        assert_eq!(now["adjusted"]["retention_days"], json!(saved.retention_days));
        assert_eq!(now["applied"], "now");
        assert!(now.get("note").is_none());
        let later = updated(&[], &saved, &saved, Applied::AtNextStart);
        assert!(later.get("adjusted").is_none());
        assert!(later["note"].as_str().unwrap().contains("next start"));
    }

    #[test]
    fn every_secret_is_a_setting() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        for path in SECRETS {
            assert!(
                value.pointer(&pointer(path)).is_some_and(Value::is_string),
                "{path}"
            );
        }
    }

    #[test]
    fn the_secrets_are_hidden() {
        let mut settings = Settings::default().validated();
        settings.remote.password = "secret".into();
        let shown = masked(&settings);
        assert_eq!(shown["api"]["token"], HIDDEN);
        assert_eq!(shown["remote"]["password"], HIDDEN);
        assert_eq!(shown["broker"]["password"], "", "an empty one stays empty");
        assert!(!shown.to_string().contains(&settings.api.token));
        assert!(!shown.to_string().contains("secret"));
    }
}
