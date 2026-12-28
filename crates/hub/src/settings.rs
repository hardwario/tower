//! `settings.json` in the data folder ([`Paths::settings`](tower_host::paths::Paths::settings)):
//! what the user chose, in one file next to `rules.json` and `dashboard.json` (D31).
//!
//! snake_case keys, `_ms` for durations, `version` 1. The file is saved atomically (a temporary
//! file, `sync_all`, a rename), readable by the user only (it holds the broker's and the remote
//! login's passwords and the API token), and keys this build does not know are kept on save: a
//! newer build wrote them. A file of another version, or with values that do not fit, is loaded
//! field by field: every value that fits is kept, the rest are defaults, and a copy of the file is
//! kept beside it. There is no upgrade ladder while TOWER has no users (AGENTS.md,
//! *Compatibility*; T14 adds one). The loader is tower-bridge's `settings.rs` without its upgrade
//! steps.

use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tracing::warn;

/// The settings file's version.
pub const VERSION: u32 = 1;

/// The REST API's port (T46) when the file names none.
pub const API_PORT: u16 = 8181;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The app's language (D29: English and Czech first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    En,
    Cs,
}

/// Where the gateway runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayMode {
    /// A Radio Dongle on this computer, run by the app with its embedded broker.
    #[default]
    Local,
    /// A gateway elsewhere (`tower gateway` on a Raspberry Pi): the app is a client of its broker.
    Remote,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewaySettings {
    pub mode: GatewayMode,
    /// The dongle's serial port, or `auto`: the Radio Dongle used last ([`dongle`](Self::dongle)),
    /// else the one among the USB serial ports (`tower_host::port::choose_dongle`).
    pub port: String,
    /// The USB serial number of the Radio Dongle used last (`""` for none), so `auto` finds it
    /// among several and in any USB socket. The hub writes it when a gateway runs on a dongle
    /// chosen by `port` or the only one there; a substitute taken while it is absent does not
    /// replace it.
    pub dongle: String,
    /// Reboot the dongle on attach (clears its RAM downlink queue).
    pub reset_on_attach: bool,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            mode: GatewayMode::Local,
            port: "auto".into(),
            dongle: String::new(),
            reset_on_attach: false,
        }
    }
}

impl GatewaySettings {
    /// The configured port; `None` = pick the Radio Dongle.
    pub fn port_choice(&self) -> Option<&str> {
        let port = self.port.trim();
        (!port.is_empty() && !port.eq_ignore_ascii_case("auto")).then_some(port)
    }

    /// Whether `other` chooses the dongle as these do (`port` and `dongle`, as the supervisor
    /// reads them: "auto" in any case or none, either name of a port): a dongle is remembered
    /// only while the settings its gateway started with still choose it so.
    pub(crate) fn same_dongle_choice(&self, other: &Self) -> bool {
        let same_port = match (self.port_choice(), other.port_choice()) {
            (Some(a), Some(b)) => crate::ports::same_port(a, b),
            (a, b) => a == b,
        };
        same_port && self.dongle_choice() == other.dongle_choice()
    }

    /// The remembered dongle's USB serial number; `None` = none.
    pub fn dongle_choice(&self) -> Option<&str> {
        let dongle = self.dongle.trim();
        (!dongle.is_empty()).then_some(dongle)
    }
}

/// The embedded broker (local mode).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrokerSettings {
    /// Where it listens. Loopback serves anonymous plain MQTT; anything else needs a login and
    /// TLS unless `allow_plaintext` (`tower_mqtt::mqtt::broker_access`).
    pub bind: String,
    pub username: String,
    pub password: String,
    /// A PKCS#12 server identity: serve TLS.
    pub tls_identity: String,
    /// Its password: a field rather than an environment variable, which an app started from the
    /// Finder never sees (docs/security-model.md names it among the residual risks).
    pub tls_identity_password: String,
    pub allow_plaintext: bool,
}

impl Default for BrokerSettings {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:1883".into(),
            username: String::new(),
            password: String::new(),
            tls_identity: String::new(),
            tls_identity_password: String::new(),
            allow_plaintext: false,
        }
    }
}

/// The remote gateway's broker (remote mode).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    /// Also trust this CA (PEM), on top of the OS roots.
    pub ca: String,
    /// Present this client certificate (PKCS#12).
    pub client_identity: String,
    pub username: String,
    pub password: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 1883,
            tls: false,
            ca: String::new(),
            client_identity: String::new(),
            username: String::new(),
            password: String::new(),
        }
    }
}

/// The local REST API (T46).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiSettings {
    pub enabled: bool,
    pub port: u16,
    /// Let API clients set properties and run commands.
    pub allow_control: bool,
    /// 48 hex characters, generated at the first run.
    pub token: String,
}

impl Default for ApiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: API_PORT,
            allow_control: false,
            token: String::new(),
        }
    }
}

/// The built-in notifications (T45).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    /// A node silent beyond 3 x its heartbeat.
    pub node_lost: bool,
    pub gateway_lost: bool,
    /// A node joined while the pairing window was open.
    pub pairing: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            node_lost: true,
            gateway_lost: true,
            pairing: true,
        }
    }
}

/// The whole file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub theme: Theme,
    pub language: Language,
    pub gateway: GatewaySettings,
    pub broker: BrokerSettings,
    pub remote: RemoteSettings,
    /// The MQTT topic prefix (normalized: a trailing `/`, or empty for none).
    pub prefix: String,
    pub api: ApiSettings,
    pub retention_days: u32,
    /// Messages the MQTT page keeps (T42).
    pub mqtt_log_size: u32,
    pub notifications: NotificationSettings,
    pub check_for_updates: bool,
    pub autostart: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            theme: Theme::System,
            language: Language::System,
            gateway: GatewaySettings::default(),
            broker: BrokerSettings::default(),
            remote: RemoteSettings::default(),
            prefix: "tower/".into(),
            api: ApiSettings::default(),
            retention_days: 90,
            mqtt_log_size: 10_000,
            notifications: NotificationSettings::default(),
            check_for_updates: true,
            autostart: false,
        }
    }
}

/// What [`Settings::load`] found at the path: one of these, never a mix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// No file yet: the first run (the GUI shows its first-run card), the defaults with a token
    /// generated.
    FirstRun,
    /// The file validates as it is.
    AsIs,
    /// Validation changed what the file holds (an API token generated, a value normalized or
    /// clamped). It must be saved, or a generated token would differ at every start and lock the
    /// API's clients out (issue #34).
    Normalized,
    /// Something was wrong with the file (why, for a notice): it was not JSON, or some values
    /// did not fit and are defaults now. The values that fit are kept; a copy of the file was
    /// kept beside it.
    Problem(String),
}

/// What [`Settings::load`] found.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    pub found: Found,
}

impl Loaded {
    /// The file does not hold what the service runs with: write it.
    pub fn needs_save(&self) -> bool {
        !matches!(self.found, Found::AsIs)
    }
}

/// When saved settings take effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applied {
    Now,
    /// They change what a started gateway runs with: at the next start of the service.
    AtNextStart,
}

impl Settings {
    /// Every value brought into its range: the version, the prefix normalized (an invalid one is
    /// the default), the remote port and the API port when 0, the retention and the MQTT log size
    /// clamped, an API token generated when there is none.
    pub fn validated(mut self) -> Self {
        self.version = VERSION;
        if let Err(e) = tower_mqtt::topics::check_prefix(&self.prefix) {
            warn!("{e}; using the default");
            self.prefix = Settings::default().prefix;
        }
        self.prefix = tower_mqtt::topics::normalize_prefix(&self.prefix);
        self.remote.host = self.remote.host.trim().to_string();
        self.gateway.dongle = self.gateway.dongle.trim().to_string();
        if self.remote.port == 0 {
            self.remote.port = if self.remote.tls { 8883 } else { 1883 };
        }
        if self.api.port == 0 {
            self.api.port = API_PORT;
        }
        self.retention_days = self.retention_days.clamp(1, 3650);
        self.mqtt_log_size = self.mqtt_log_size.clamp(1_000, 100_000);
        self.api.token = self.api.token.trim().to_string();
        if self.api.token.len() < 16 {
            self.api.token = generate_token();
        }
        self
    }

    /// What a save must refuse, with the message the user reads: a prefix MQTT cannot carry, a
    /// broker address that is not one, a half login, a broker on the network without a login
    /// and TLS (the CLI's policy and wording, `tower_mqtt::mqtt::broker_access`), remote mode
    /// without a host.
    pub fn check(&self) -> Result<(), String> {
        tower_mqtt::topics::check_prefix(&self.prefix)?;
        let bind: SocketAddr = self.broker.bind.trim().parse().map_err(|_| {
            format!(
                "the broker address \"{}\" is not an IP address with a port (127.0.0.1:1883)",
                self.broker.bind
            )
        })?;
        let creds = login(&self.broker.username, &self.broker.password, "broker")?;
        tower_mqtt::mqtt::broker_access(
            bind,
            creds.as_ref(),
            !self.broker.tls_identity.trim().is_empty(),
            self.broker.allow_plaintext,
        )?;
        login(&self.remote.username, &self.remote.password, "remote broker")?;
        if self.gateway.mode == GatewayMode::Remote && self.remote.host.trim().is_empty() {
            return Err("remote mode needs the gateway's broker host".into());
        }
        Ok(())
    }

    /// The settings in `path`. A missing file is the first run (the defaults); a file that is
    /// not JSON is moved aside (the defaults); values that do not fit, or a file of another
    /// version, keep every value that fits and copy the file aside. The result is validated.
    pub fn load(path: &Path) -> Loaded {
        let defaults = |found| Loaded {
            settings: Self::default().validated(),
            found,
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return defaults(Found::FirstRun),
            Err(e) => {
                let why = format!("the settings cannot be read ({e}); using the defaults");
                warn!("{why}");
                backup(path, false);
                return defaults(Found::Problem(why));
            }
        };
        match parse(&text) {
            Parsed::Complete(settings, found) => Loaded { settings, found },
            Parsed::Partial(settings, why) => {
                let why = format!("some settings did not fit ({why}); the others are kept");
                warn!("{why}");
                backup(path, true);
                Loaded {
                    settings,
                    found: Found::Problem(why),
                }
            }
            Parsed::NotJson(why) => {
                let why = format!("the settings file is not JSON ({why}); using the defaults");
                warn!("{why}");
                backup(path, false);
                defaults(Found::Problem(why))
            }
        }
    }

    /// Save atomically (a temporary file, flushed to the disk, then renamed), readable by the
    /// user only. Keys of the file this build does not know stay. Each save has its own
    /// temporary file, so concurrent saves cannot mix.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.tmp-{}-{n}", std::process::id()));
        let mut value = serde_json::to_value(self).map_err(std::io::Error::other)?;
        // A newer build wrote them (the app next to an older CLI): dropping them would turn its
        // settings back to their defaults.
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(old) = serde_json::from_str::<serde_json::Value>(strip_bom(&text))
        {
            keep_unknown(&mut value, &old);
        }
        let text = serde_json::to_string_pretty(&value).map_err(std::io::Error::other)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        // Without it, a power cut right after the rename can leave an empty file, and the next
        // start would fall back to the defaults.
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    }
}

/// A login pair: both or neither.
pub(crate) fn login(
    user: &str,
    password: &str,
    what: &str,
) -> Result<Option<tower_mqtt::mqtt::Credentials>, String> {
    match (user.trim(), password) {
        ("", "") => Ok(None),
        ("", _) => Err(format!("the {what} password needs a user name")),
        (_, "") => Err(format!("the {what} user needs a password")),
        (user, password) => Ok(Some(tower_mqtt::mqtt::Credentials {
            user: user.to_string(),
            password: password.to_string(),
        })),
    }
}

/// A random access token: 48 hex characters.
pub fn generate_token() -> String {
    let mut buf = [0u8; 24];
    if getrandom::fill(&mut buf).is_err() {
        // Extremely unlikely; a time-seeded value rather than no token.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (nanos >> ((i % 16) * 8)) as u8 ^ (i as u8).wrapping_mul(97);
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a settings file held.
enum Parsed {
    /// Every value fits: the settings as they are ([`Found::AsIs`]) or as validation changed
    /// them ([`Found::Normalized`]).
    Complete(Settings, Found),
    /// Some values did not fit and are defaults now, or it is of another version (why).
    Partial(Settings, String),
    NotJson(String),
}

/// Windows editors may save a byte order mark, which is no JSON.
fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn parse(text: &str) -> Parsed {
    let v = match serde_json::from_str::<serde_json::Value>(strip_bom(text)) {
        Ok(v) => v,
        Err(e) => return Parsed::NotJson(e.to_string()),
    };
    if !v.is_object() {
        return Parsed::NotJson("not an object".into());
    }
    let version = v.get("version").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        let why = match version {
            Some(n) => format!("settings version {n}, this build reads {VERSION}"),
            None => "no settings version".into(),
        };
        return Parsed::Partial(lenient(&v).validated(), why);
    }
    match serde_json::from_value::<Settings>(v.clone()) {
        Ok(s) => {
            let validated = s.clone().validated();
            let found = if validated == s {
                Found::AsIs
            } else {
                Found::Normalized
            };
            Parsed::Complete(validated, found)
        }
        Err(e) => Parsed::Partial(lenient(&v).validated(), e.to_string()),
    }
}

/// Copy into `new` the keys of `old` it does not have, in nested objects too. Values of known keys
/// are `new`'s.
fn keep_unknown(new: &mut serde_json::Value, old: &serde_json::Value) {
    let (Some(new), Some(old)) = (new.as_object_mut(), old.as_object()) else {
        return;
    };
    for (key, value) in old {
        match new.get_mut(key) {
            Some(known) => keep_unknown(known, value),
            None => {
                new.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Keep a copy of a settings file that cannot be used as it is: moved aside, or copied when the
/// part that fits is kept and saved over it.
fn backup(path: &Path, copy: bool) {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let target = path.with_extension(format!("json.bak-{stamp}"));
    let _ = if copy {
        std::fs::copy(path, &target).map(|_| ())
    } else {
        std::fs::rename(path, &target)
    };
}

/// The defaults with every value from `v` that fits, two levels deep (a bad broker field costs
/// only that field).
fn lenient(v: &serde_json::Value) -> Settings {
    let mut root = serde_json::to_value(Settings::default()).unwrap_or_default();
    merge_valid(&mut root, &mut Vec::new(), v, 2);
    serde_json::from_value(root).unwrap_or_default()
}

fn merge_valid(
    root: &mut serde_json::Value,
    path: &mut Vec<String>,
    incoming: &serde_json::Value,
    depth: usize,
) {
    let Some(map) = incoming.as_object() else {
        return;
    };
    for (key, value) in map {
        path.push(key.clone());
        let mut candidate = root.clone();
        set_at(&mut candidate, path, value.clone());
        if serde_json::from_value::<Settings>(candidate.clone()).is_ok() {
            *root = candidate;
        } else if depth > 0 && value.is_object() {
            merge_valid(root, path, value, depth - 1);
        } else {
            warn!("setting {} does not fit; using the default", path.join("."));
        }
        path.pop();
    }
}

fn set_at(v: &mut serde_json::Value, path: &[String], new: serde_json::Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut node = v;
    for key in parents {
        if !node.get(key).is_some_and(serde_json::Value::is_object) {
            node[key] = serde_json::json!({});
        }
        node = &mut node[key];
    }
    node[last] = new;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &tempfile::TempDir, text: &str) -> std::path::PathBuf {
        let path = dir.path().join("settings.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn backups(dir: &tempfile::TempDir) -> usize {
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".bak-")
            })
            .count()
    }

    #[test]
    fn the_first_run_has_defaults_and_a_token() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Settings::load(&dir.path().join("settings.json"));
        assert_eq!(loaded.found, Found::FirstRun);
        assert!(loaded.needs_save(), "the defaults are written");
        let s = loaded.settings;
        assert_eq!(s.gateway.mode, GatewayMode::Local);
        assert_eq!(s.gateway.port_choice(), None, "auto");
        assert_eq!(s.gateway.dongle_choice(), None, "no dongle used yet");
        assert_eq!(s.prefix, "tower/");
        assert_eq!(s.api.port, API_PORT);
        assert!(!s.api.enabled, "network services are off by default");
        assert_eq!(s.api.token.len(), 48);
        assert!(s.api.token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(s.api.token, Settings::default().validated().api.token, "random");
        assert_eq!(s.check(), Ok(()), "the defaults pass their own check");
    }

    #[test]
    fn a_change_made_by_validation_is_reported_for_a_save() {
        let dir = tempfile::tempdir().unwrap();
        // No token (issue #34): one is generated, and it must be saved or it changes at every start.
        let path = write(&dir, r#"{"version":1,"api":{"token":""}}"#);
        let loaded = Settings::load(&path);
        assert_eq!(loaded.found, Found::Normalized);
        assert!(loaded.needs_save());
        assert_eq!(loaded.settings.api.token.len(), 48);
        loaded.settings.save(&path).unwrap();
        let again = Settings::load(&path);
        assert_eq!(again.found, Found::AsIs, "a saved file validates as it is");
        assert!(!again.needs_save());
        assert_eq!(again.settings.api.token, loaded.settings.api.token);
    }

    #[test]
    fn a_save_is_atomic_private_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/settings.json");
        let mut s = Settings::default().validated();
        s.language = Language::Cs;
        s.gateway.port = "/dev/ttyUSB0".into();
        s.gateway.dongle = "bc-usb-dongle-r1.0-8cf56936bcb1".into();
        s.save(&path).unwrap();
        let back = Settings::load(&path);
        assert_eq!(back.found, Found::AsIs);
        assert_eq!(back.settings, s);
        assert_eq!(back.settings.gateway.port_choice(), Some("/dev/ttyUSB0"));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["settings.json"], "no temporary file left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "it holds passwords and the token");
        }
    }

    #[test]
    fn unknown_keys_are_kept_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            &dir,
            r#"{"version":1,"future":{"x":1},"broker":{"bind":"127.0.0.1:1883","later":true}}"#,
        );
        let loaded = Settings::load(&path);
        assert_eq!(
            loaded.found,
            Found::Normalized,
            "every value fits; a token is generated"
        );
        let mut s = loaded.settings;
        s.theme = Theme::Dark;
        s.save(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["future"]["x"], 1);
        assert_eq!(v["broker"]["later"], true);
        assert_eq!(v["theme"], "dark");
    }

    #[test]
    fn a_value_that_does_not_fit_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            &dir,
            "\u{feff}{\"version\":1,\"theme\":\"purple\",\"language\":\"cs\",\
             \"gateway\":{\"mode\":\"remote\",\"port\":7},\"remote\":{\"host\":\"pi\"}}",
        );
        let loaded = Settings::load(&path);
        assert!(matches!(loaded.found, Found::Problem(_)), "{:?}", loaded.found);
        let s = loaded.settings;
        assert_eq!(s.theme, Theme::System, "the bad value is the default");
        assert_eq!(s.language, Language::Cs, "the others stay");
        assert_eq!(
            s.gateway.mode,
            GatewayMode::Remote,
            "a sibling of a bad field stays"
        );
        assert_eq!(s.gateway.port, "auto");
        assert_eq!(s.remote.host, "pi");
        assert_eq!(backups(&dir), 1, "a copy of the file is kept");
        assert!(path.exists(), "the file itself stays until the next save");
    }

    #[test]
    fn an_unknown_version_loads_field_by_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            &dir,
            r#"{"version":7,"language":"cs","gateway":{"mode":"sideways","port":"COM3"}}"#,
        );
        let loaded = Settings::load(&path);
        let Found::Problem(problem) = &loaded.found else {
            panic!("{:?}", loaded.found);
        };
        assert!(problem.contains("version 7"), "{problem}");
        assert_eq!(loaded.settings.version, VERSION);
        assert_eq!(loaded.settings.language, Language::Cs);
        assert_eq!(loaded.settings.gateway.mode, GatewayMode::Local);
        assert_eq!(loaded.settings.gateway.port, "COM3");
        assert_eq!(
            loaded.settings.gateway.dongle, "",
            "a file without the key remembers none"
        );
    }

    #[test]
    fn a_file_that_is_not_json_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(&dir, "{ not json");
        let loaded = Settings::load(&path);
        let Found::Problem(problem) = &loaded.found else {
            panic!("{:?}", loaded.found);
        };
        assert!(problem.contains("not JSON"), "{problem}");
        assert_eq!(loaded.settings.prefix, "tower/");
        assert!(!path.exists());
        assert_eq!(backups(&dir), 1);
    }

    #[test]
    fn the_dongle_choice_is_the_port_and_the_dongle() {
        let started = GatewaySettings::default();
        let mut now = started.clone();
        now.reset_on_attach = true;
        assert!(now.same_dongle_choice(&started), "another gateway setting");
        now.dongle = "bc-usb-dongle-r1.0-0e4951c19b97".into();
        assert!(!now.same_dongle_choice(&started), "the user chose a dongle since");
        let mut now = started.clone();
        now.port = "/dev/ttyUSB0".into();
        assert!(!now.same_dongle_choice(&started), "the user chose a port since");
        // As the supervisor reads them: "auto" in any case or none, either name of a port.
        now.port = " AUTO ".into();
        assert!(now.same_dongle_choice(&started));
        now.port = String::new();
        assert!(now.same_dongle_choice(&started));
        let (mut cu, mut tty) = (started.clone(), started.clone());
        cu.port = "/dev/cu.usbserial-14330".into();
        tty.port = "/dev/tty.usbserial-14330".into();
        assert!(cu.same_dongle_choice(&tty));
    }

    #[test]
    fn validation_brings_values_into_range() {
        let mut s = Settings {
            prefix: "home".into(),
            retention_days: 0,
            mqtt_log_size: 5,
            ..Settings::default()
        };
        s.api.port = 0;
        s.remote.port = 0;
        s.remote.tls = true;
        s.api.token = "short".into();
        s.gateway.dongle = " bc-usb-dongle-r1.0-8cf56936bcb1\n".into();
        let s = s.validated();
        assert_eq!(s.prefix, "home/");
        assert_eq!(s.gateway.dongle, "bc-usb-dongle-r1.0-8cf56936bcb1");
        assert_eq!(s.gateway.dongle_choice(), Some("bc-usb-dongle-r1.0-8cf56936bcb1"));
        assert_eq!(s.retention_days, 1);
        assert_eq!(s.mqtt_log_size, 1_000);
        assert_eq!(s.api.port, API_PORT);
        assert_eq!(s.remote.port, 8883);
        assert_eq!(s.api.token.len(), 48);
        let bad = Settings {
            prefix: "a/#".into(),
            ..Settings::default()
        }
        .validated();
        assert_eq!(bad.prefix, "tower/");
        let token = Settings::default().validated().api.token;
        let kept = Settings {
            api: ApiSettings {
                token: token.clone(),
                ..ApiSettings::default()
            },
            ..Settings::default()
        }
        .validated();
        assert_eq!(kept.api.token, token, "a token is generated once");
    }

    #[test]
    fn a_save_refuses_what_the_broker_policy_refuses() {
        let ok = Settings::default().validated();
        let with = |f: &dyn Fn(&mut Settings)| {
            let mut s = ok.clone();
            f(&mut s);
            s.check()
        };
        assert!(with(&|s| s.prefix = "a/+".into()).is_err());
        assert!(
            with(&|s| s.broker.bind = "localhost".into())
                .unwrap_err()
                .contains("not an IP address")
        );
        assert!(
            with(&|s| s.broker.username = "u".into())
                .unwrap_err()
                .contains("needs a password")
        );
        assert!(
            with(&|s| s.broker.password = "p".into())
                .unwrap_err()
                .contains("needs a user")
        );
        // The network without a login, or without TLS, is the CLI's refusal.
        assert!(with(&|s| s.broker.bind = "0.0.0.0:1883".into()).is_err());
        assert!(
            with(&|s| {
                s.broker.bind = "0.0.0.0:1883".into();
                s.broker.username = "u".into();
                s.broker.password = "p".into();
            })
            .is_err(),
            "a login without TLS"
        );
        assert_eq!(
            with(&|s| {
                s.broker.bind = "0.0.0.0:1883".into();
                s.broker.username = "u".into();
                s.broker.password = "p".into();
                s.broker.allow_plaintext = true;
            }),
            Ok(()),
            "unless plain MQTT is allowed"
        );
        assert!(
            with(&|s| s.gateway.mode = GatewayMode::Remote)
                .unwrap_err()
                .contains("host")
        );
        assert!(with(&|s| s.remote.username = "u".into()).is_err());
    }
}
