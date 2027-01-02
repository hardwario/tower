//! The settings as the window sees them: whole, but for the secrets. A page needs to know whether there is a
//! password, never which, and what never reaches the webview cannot leave through it. (The one exception is
//! the token of the MCP endpoint, which the user copies into another program: `commands::get_api_token`.)
//!
//! A secret is `true` (there is one) or `false` on its way to the window. On its way back a text is the new
//! secret (an empty one removes it), and anything else keeps what is stored.

use serde_json::Value;
use tower_hub::Settings;

const SECRETS: [(&str, &str); 5] = [
    ("broker", "password"),
    ("broker", "tls_identity_password"),
    ("remote", "password"),
    ("remote", "client_identity_password"),
    ("api", "token"),
];

/// What the window gets.
pub fn shown(settings: &Settings) -> Value {
    let mut shown = json(settings);
    for (section, field) in SECRETS {
        let secret = &mut shown[section][field];
        *secret = secret.as_str().is_some_and(|text| !text.is_empty()).into();
    }
    shown
}

/// What the window gives back, with the secrets it did not change.
pub fn taken(mut window: Value, stored: &Settings) -> serde_json::Result<Settings> {
    let mut stored = json(stored);
    for (section, field) in SECRETS {
        if let Some(secret) = window
            .get_mut(section)
            .and_then(Value::as_object_mut)
            .filter(|fields| !fields.get(field).is_some_and(Value::is_string))
        {
            secret.insert(field.into(), stored[section][field].take());
        }
    }
    serde_json::from_value(window)
}

fn json(settings: &Settings) -> Value {
    serde_json::to_value(settings).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.broker.username = "tower".into();
        s.broker.password = "hush-broker".into();
        s.broker.tls_identity_password = "hush-identity".into();
        s.remote.client_identity_password = "hush-client".into();
        s.api.token = "hush-token".into();
        s
    }

    #[test]
    fn no_secret_reaches_the_window() {
        let shown = shown(&settings());
        assert!(!shown.to_string().contains("hush"), "{shown}");
        assert_eq!(shown["broker"]["username"], "tower");
        assert_eq!(shown["broker"]["password"], true);
        assert_eq!(shown["remote"]["password"], false);
        // One that is added to the settings has to be added here.
        for (section, fields) in shown.as_object().unwrap() {
            for (field, value) in fields.as_object().into_iter().flatten() {
                let secret = field.contains("password") || field.contains("token");
                assert_eq!(secret, SECRETS.contains(&(section, field)), "{section}.{field}");
                assert!(!secret || value.is_boolean(), "{section}.{field}");
            }
        }
    }

    #[test]
    fn a_secret_changes_only_when_the_window_writes_one() {
        let stored = settings();
        assert_eq!(taken(shown(&stored), &stored).unwrap(), stored);

        let mut window = shown(&stored);
        window["broker"]["password"] = "new".into();
        window["api"]["token"] = "".into();
        window["prefix"] = "home/".into();
        let taken = taken(window, &stored).unwrap();
        assert_eq!(taken.broker.password, "new");
        assert_eq!(taken.api.token, "");
        assert_eq!(taken.prefix, "home/");
        assert_eq!(taken.broker.tls_identity_password, "hush-identity");
    }

    #[test]
    fn settings_that_are_none_are_refused() {
        assert!(taken(Value::from("text"), &settings()).is_err());
    }
}
