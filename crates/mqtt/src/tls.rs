//! MQTT over TLS: where a client connects ([`Endpoint`]), the client's TLS connector (our MQTT clients,
//! and the bridge toward an external broker), and the embedded broker's server identity.
//!
//! Every TLS stack here is the platform's own, through native-tls: Security.framework on macOS,
//! SChannel on Windows, OpenSSL on Linux (built from source and linked statically, so a release
//! binary stays self-contained). One stack for every connection, one kind of certificate file (PKCS#12),
//! and the trust store the computer's owner looks after; rustls would be a second one.
//!
//! The rules, in one place:
//! - a client trusts the OS roots plus the CAs it is given ([`Server::ca`]), and ALWAYS checks that the
//!   broker's certificate names the host it dials. There is no "insecure" switch: a self-signed
//!   broker is trusted by handing over its CA, not by turning the checks off;
//! - a PKCS#12 password is passed in and never repeated in a message;
//! - every file is read and validated at startup, so a wrong path or password fails before any
//!   serial port is opened, with the file named in the message ([`ConfigError::File`]).

use std::path::Path;

use native_tls::{Certificate, TlsConnector};

use crate::config::{ConfigError, Identity, Server, TlsFile};

/// The MQTT port without and with TLS (IANA: 1883 `mqtt`, 8883 `secure-mqtt`).
pub const MQTT_PORT: u16 = 1883;
pub const MQTTS_PORT: u16 = 8883;

/// A parsed broker address: host, port and whether the link is TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

/// Parse a broker's address: `HOST`, `HOST:PORT`, `mqtt://HOST[:PORT]` (plain) or `mqtts://HOST[:PORT]`
/// (TLS). `tls_wanted` makes a scheme-less address TLS too. The default port follows
/// the transport: 1883 plain, 8883 TLS. IPv6 literals take the bracketed form (`[::1]:8883`); a
/// bare one (`::1`) is all host. Strict on purpose: a typo in the port is an error, not a silent
/// fallback to the default.
pub fn parse_endpoint(spec: &str, tls_wanted: bool) -> Result<Endpoint, String> {
    let (tls, rest) = match spec.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "mqtts" => (true, rest),
            "mqtt" if tls_wanted => {
                return Err(format!(
                    "{spec} is plain MQTT (mqtt://), and TLS is asked for; use mqtts://"
                ));
            }
            "mqtt" => (false, rest),
            other => {
                return Err(format!(
                    "a broker's address starts with mqtt:// or mqtts://, not with \"{other}://\""
                ));
            }
        },
        None => (tls_wanted, spec),
    };
    // Never echo an address that holds a login: it may carry a password.
    if rest.contains('@') {
        return Err(
            "the broker's address must not hold a login: give the user and the password apart".into(),
        );
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains('/') {
        return Err(format!(
            "{spec}: a broker's address is [mqtts://]HOST[:PORT], without a path"
        ));
    }
    let default_port = if tls { MQTTS_PORT } else { MQTT_PORT };
    let (host, port) = split_host_port(rest, default_port).map_err(|e| format!("{spec}: {e}"))?;
    if host.is_empty() {
        return Err(format!("{spec}: no host"));
    }
    Ok(Endpoint { host, port, tls })
}

/// Split `HOST[:PORT]` (see [`parse_endpoint`]).
fn split_host_port(s: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(rest) = s.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or("an IPv6 address needs its closing ']'")?;
        let port = match tail {
            "" => default_port,
            t => parse_port(t.strip_prefix(':').ok_or("expected :PORT after ']'")?)?,
        };
        return Ok((host.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Ok((host.to_string(), parse_port(port)?)),
        _ => Ok((s.to_string(), default_port)),
    }
}

fn parse_port(p: &str) -> Result<u16, String> {
    p.parse::<u16>()
        .ok()
        .filter(|&n| n != 0)
        .ok_or_else(|| format!("invalid port \"{p}\" (1-65535)"))
}

/// Where and how an MQTT client connects: the host it dials (and that the broker's certificate
/// must name), the port, and the TLS connector (`None` = plain MQTT).
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub tls: Option<TlsConnector>,
}

impl Target {
    /// The address as an operator would type it back (`mqtts://host:8883`, `[::1]:1883`).
    pub fn url(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let scheme = if self.tls.is_some() { "mqtts://" } else { "" };
        format!("{scheme}{host}:{}", self.port)
    }
}

/// What `server` names, its files read and validated.
pub fn resolve(server: &Server) -> Result<Target, ConfigError> {
    let Endpoint { host, port, tls } =
        parse_endpoint(&server.address, server.tls).map_err(ConfigError::Address)?;
    if !tls && (server.ca.is_some() || server.identity.is_some()) {
        return Err(ConfigError::NotTls);
    }
    let tls = tls
        .then(|| client_connector(server.ca.as_deref(), server.identity.as_ref()))
        .transpose()?;
    Ok(Target { host, port, tls })
}

/// The client's TLS connector: the OS roots plus every certificate in `ca` (PEM), and the client
/// identity for mutual TLS if one is given. native-tls's defaults stand: TLS 1.2 at least, chain
/// AND hostname verification on.
fn client_connector(ca: Option<&Path>, identity: Option<&Identity>) -> Result<TlsConnector, ConfigError> {
    let mut builder = TlsConnector::builder();
    if let Some(path) = ca {
        for cert in read_ca(path)? {
            builder.add_root_certificate(cert);
        }
    }
    if let Some(identity) = identity {
        builder.identity(load_identity(TlsFile::ClientIdentity, identity)?);
    }
    builder.build().map_err(|e| ConfigError::Tls(e.to_string()))
}

/// Every `CERTIFICATE` block of a CA file (a bundle may hold several roots).
fn read_ca(path: &Path) -> Result<Vec<Certificate>, ConfigError> {
    let wrong = |why: String| ConfigError::file(TlsFile::Ca, path, why);
    let pem = std::fs::read(path).map_err(|e| wrong(e.to_string()))?;
    let blocks = pem_certificates(&pem);
    if blocks.is_empty() {
        return Err(wrong(
            "no PEM certificate (-----BEGIN CERTIFICATE-----) in the file".into(),
        ));
    }
    blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            Certificate::from_pem(block.as_bytes())
                .map_err(|e| wrong(format!("certificate #{} is not valid: {e}", i + 1)))
        })
        .collect()
}

/// The `CERTIFICATE` blocks of a PEM file, each with its BEGIN/END lines (anything else, e.g. a
/// comment or a key, is skipped). native-tls parses one certificate per call.
fn pem_certificates(pem: &[u8]) -> Vec<String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let text = String::from_utf8_lossy(pem);
    let mut rest = &text[..];
    let mut out = Vec::new();
    while let Some(start) = rest.find(BEGIN) {
        let Some(len) = rest[start..].find(END) else {
            break;
        };
        let end = start + len + END.len();
        out.push(format!("{}\n", &rest[start..end]));
        rest = &rest[end..];
    }
    out
}

/// Load a PKCS#12 identity (certificate chain + private key).
fn load_identity(what: TlsFile, identity: &Identity) -> Result<native_tls::Identity, ConfigError> {
    let wrong = |why: String| ConfigError::file(what, &identity.path, why);
    let der = std::fs::read(&identity.path).map_err(|e| wrong(e.to_string()))?;
    pkcs12_identity(&der, &identity.password).map_err(|e| {
        wrong(format!(
            "not a usable PKCS#12 identity (a certificate with its private key), or its password is \
             wrong: {e}"
        ))
    })
}

/// `Identity::from_pkcs12`, minus a panic: native-tls's macOS backend panics ("Pkcs12 files must
/// include an identity") on a PKCS#12 that holds no private key, e.g. a certificate exported on
/// its own, where the other backends return an error. Catch it and report it like any other
/// unusable file, without a panic report ([`quietly`]).
fn pkcs12_identity(der: &[u8], password: &str) -> Result<native_tls::Identity, String> {
    match quietly(|| native_tls::Identity::from_pkcs12(der, password)) {
        Ok(Ok(id)) => Ok(id),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("the file holds no private key".into()),
    }
}

/// Run `f`, and catch a panic of it without the report that a panic prints. The panic hook belongs to
/// the whole process, where other threads may panic for their own reasons: it is wrapped once, and is
/// silent on a thread that is in here.
fn quietly<T>(f: impl FnOnce() -> T + std::panic::UnwindSafe) -> std::thread::Result<T> {
    use std::cell::Cell;
    thread_local!(static QUIET: Cell<bool> = const { Cell::new(false) });
    static WRAP: std::sync::Once = std::sync::Once::new();
    WRAP.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            if !QUIET.get() {
                report(panic);
            }
        }));
    });
    QUIET.set(true);
    let result = std::panic::catch_unwind(f);
    QUIET.set(false);
    result
}

/// The embedded broker's TLS server identity, loaded: what its front end
/// (`broker::front`) serves. The file is read once, at startup, and the password is not kept:
/// the file may move afterwards, and a new certificate takes a restart (a per-connection reload
/// would let every unauthenticated peer trigger a PKCS#12 decryption, and on Windows a key
/// import).
pub struct BrokerIdentity {
    pub acceptor: native_tls::TlsAcceptor,
}

impl BrokerIdentity {
    /// Load it, validated the way the broker uses it: as a TLS server identity, not just a parseable
    /// file. native-tls's defaults stand: TLS 1.2 at least, no client certificate requested.
    pub fn load(identity: &Identity) -> Result<Self, ConfigError> {
        let what = TlsFile::BrokerIdentity;
        let id = load_identity(what, identity)?;
        let acceptor = native_tls::TlsAcceptor::new(id).map_err(|e| {
            let why = format!("not usable as a TLS server identity: {e}");
            ConfigError::file(what, &identity.path, why)
        })?;
        Ok(Self { acceptor })
    }
}

/// Is `host` (as a person gave it) this machine: `localhost` or a loopback IP literal? Names are
/// not resolved: anything else counts as the network.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// The one-line warning for a login sent over plain MQTT to another machine. Not refused: the
/// broker may sit on a trusted segment; but the operator should know the password (and any node
/// key a command adds or reveals) crosses the network in clear text.
pub fn cleartext_login_warning(target: &Target, have_login: bool) -> Option<String> {
    (have_login && target.tls.is_none() && !is_loopback_host(&target.host)).then(|| {
        format!(
            "{} is plain MQTT: the login (and any node key a command adds or reveals) crosses the \
             network in clear text; use mqtts://",
            target.url()
        )
    })
}

/// Appended to a failed or silent plain-MQTT connect: a TLS-only port closes on the first
/// non-TLS byte, or (some TLS stacks) waits for a whole record that never comes.
pub const PLAIN_TO_TLS_HINT: &str = "if the port speaks TLS, connect with mqtts://";

/// What to check after a failed TLS handshake (`ConnectionError::Tls`). The platform stacks word
/// the cause differently ("certificate was not trusted", "certificate verify failed", "host name
/// mismatch", a bare "handshake failure" when the broker wanted a client certificate), so the
/// hint names everything a handshake needs from this side.
pub fn handshake_hint(host: &str) -> String {
    format!(
        " (the broker's certificate must chain to a trusted root, of the operating system or of the CA \
         file given, and name \"{host}\", the host that is dialed; the port must speak TLS; a broker \
         that asks its clients for a certificate needs one)"
    )
}

/// A throwaway PKI for the TLS tests, minted at test time so nothing in the tree can expire: a CA
/// and identities signed by it, valid from yesterday for 30 days (macOS refuses any TLS server
/// certificate valid for more than 825 days, custom roots included).
#[cfg(test)]
pub mod test_pki {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use chrono::{Datelike, Duration, Utc};
    use p12_keystore::{KeyStore, KeyStoreEntry, PrivateKeyChain};
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
        KeyUsagePurpose, date_time_ymd,
    };

    use crate::config::Identity;

    /// The password of every PKCS#12 file here.
    pub const PASSWORD: &str = "test-only";

    /// The identity in the PKCS#12 file at `path`.
    pub fn identity(path: &Path) -> Identity {
        Identity {
            path: path.to_path_buf(),
            password: PASSWORD.into(),
        }
    }

    /// The files, in a directory of their own that is removed on drop.
    pub struct Pki {
        dir: PathBuf,
        /// The CA certificate (PEM).
        pub ca_pem: PathBuf,
        /// Server identity for `localhost` and `127.0.0.1`.
        pub server_p12: PathBuf,
        /// Server identity for `tower.invalid` only (a hostname mismatch on localhost).
        pub other_p12: PathBuf,
        /// Client identity (mutual TLS).
        pub client_p12: PathBuf,
        /// A PKCS#12 holding only a certificate, no key.
        pub cert_only_p12: PathBuf,
    }

    impl Drop for Pki {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn validity(params: &mut CertificateParams) {
        let day = |d: chrono::DateTime<Utc>| date_time_ymd(d.year(), d.month() as u8, d.day() as u8);
        params.not_before = day(Utc::now() - Duration::days(1));
        params.not_after = day(Utc::now() + Duration::days(30));
    }

    /// `name` is the alias and the localKeyId, unique per file: Windows persists every imported
    /// key under the user's key store, and tests running in parallel with the same name replace
    /// each other's key, so the certificate no longer matches it ("No identity found").
    fn p12(name: &str, chain: &[&rcgen::Certificate], key: &KeyPair, with_key: bool) -> Vec<u8> {
        let certs: Vec<_> = chain
            .iter()
            .map(|c| p12_keystore::Certificate::from_der(c.der()).unwrap())
            .collect();
        let mut store = KeyStore::new();
        if with_key {
            let key = p12_keystore::PrivateKey::from_der(&key.serialize_der()).unwrap();
            let entry = PrivateKeyChain::new(name.as_bytes(), key, certs);
            store.add_entry(name, KeyStoreEntry::PrivateKeyChain(entry));
        } else {
            store.add_entry(name, KeyStoreEntry::Certificate(certs[0].clone()));
        }
        store.writer(PASSWORD).write().unwrap()
    }

    pub fn make() -> Pki {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tower-tls-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| -> PathBuf { Path::new(&dir).join(name) };

        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.distinguished_name.push(DnType::CommonName, "tower test CA");
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        validity(&mut ca);
        let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();

        let leaf = |names: &[&str], eku: ExtendedKeyUsagePurpose| {
            let mut p =
                CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
            p.distinguished_name.push(DnType::CommonName, names[0]);
            p.is_ca = IsCa::ExplicitNoCa;
            p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            p.extended_key_usages = vec![eku];
            validity(&mut p);
            let key = KeyPair::generate().unwrap();
            let cert = p.signed_by(&key, &ca).unwrap();
            (cert, key)
        };
        let (server, server_key) = leaf(&["localhost", "127.0.0.1"], ExtendedKeyUsagePurpose::ServerAuth);
        let (other, other_key) = leaf(&["tower.invalid"], ExtendedKeyUsagePurpose::ServerAuth);
        let (client, client_key) = leaf(&["tower-test-client"], ExtendedKeyUsagePurpose::ClientAuth);

        let pki = Pki {
            ca_pem: path("ca.pem"),
            server_p12: path("server.p12"),
            other_p12: path("other.p12"),
            client_p12: path("client.p12"),
            cert_only_p12: path("cert-only.p12"),
            dir: dir.clone(),
        };
        let ca_cert: &rcgen::Certificate = ca.as_ref();
        std::fs::write(&pki.ca_pem, ca.pem()).unwrap();
        let id = dir.file_name().unwrap().to_string_lossy().into_owned();
        let name = |file: &str| format!("{id}-{file}");
        std::fs::write(
            &pki.server_p12,
            p12(&name("server"), &[&server, ca_cert], &server_key, true),
        )
        .unwrap();
        std::fs::write(
            &pki.other_p12,
            p12(&name("other"), &[&other, ca_cert], &other_key, true),
        )
        .unwrap();
        std::fs::write(
            &pki.client_p12,
            p12(&name("client"), &[&client, ca_cert], &client_key, true),
        )
        .unwrap();
        std::fs::write(
            &pki.cert_only_p12,
            p12(&name("cert-only"), &[&server], &server_key, false),
        )
        .unwrap();
        pki
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(host: &str, port: u16, tls: bool) -> Endpoint {
        Endpoint {
            host: host.into(),
            port,
            tls,
        }
    }

    #[test]
    fn endpoint_forms_and_default_ports() {
        let p = |s: &str, tls: bool| parse_endpoint(s, tls).unwrap();
        assert_eq!(p("host", false), ep("host", 1883, false));
        assert_eq!(p("host:1884", false), ep("host", 1884, false));
        assert_eq!(p("mqtt://host", false), ep("host", 1883, false));
        assert_eq!(p("mqtts://host", false), ep("host", 8883, true));
        assert_eq!(p("MQTTS://host:9000/", false), ep("host", 9000, true));
        // TLS asked for: a scheme-less address is TLS and defaults to 8883.
        assert_eq!(p("host", true), ep("host", 8883, true));
        assert_eq!(p("host:1883", true), ep("host", 1883, true));
        assert_eq!(p("mqtts://host", true), ep("host", 8883, true));
        // IPv6: bracketed with or without a port; a bare literal is all host.
        assert_eq!(p("[::1]:1884", false), ep("::1", 1884, false));
        assert_eq!(p("[::1]", false), ep("::1", 1883, false));
        assert_eq!(p("mqtts://[::1]", false), ep("::1", 8883, true));
        assert_eq!(p("::1", false), ep("::1", 1883, false), "bare v6 is all host");
    }

    #[test]
    fn endpoint_errors_are_explicit() {
        let e = |s: &str, tls: bool| parse_endpoint(s, tls).unwrap_err();
        assert!(e("mqtt://host", true).contains("TLS is asked for"));
        assert!(e("ws://host", false).contains("ws://"));
        assert!(e("host:99999", false).contains("invalid port"));
        assert!(e("host:0", false).contains("invalid port"));
        assert!(e("host:abc", false).contains("invalid port"));
        assert!(e("[::1", false).contains("']'"));
        assert!(e("mqtts://", false).contains("no host"));
        assert!(e("mqtts://host/tower", false).contains("without a path"));
        // A login in the URL is refused without echoing it.
        let m = e("mqtts://ops:s3cret@host", false);
        assert!(
            m.contains("must not hold a login") && !m.contains("s3cret"),
            "{m}"
        );
    }

    #[test]
    fn target_url_round_trips() {
        let t = |host: &str, tls: bool| Target {
            host: host.into(),
            port: 8883,
            tls: tls.then(|| TlsConnector::new().unwrap()),
        };
        assert_eq!(t("broker.lan", true).url(), "mqtts://broker.lan:8883");
        assert_eq!(t("::1", false).url(), "[::1]:8883");
    }

    #[test]
    fn loopback_hosts() {
        for h in [
            "localhost",
            "LOCALHOST",
            "localhost.",
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "broker.lan",
            "192.168.1.5",
            "0.0.0.0",
            "::",
            "localhost.example.com",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
    }

    #[test]
    fn cleartext_login_warning_matrix() {
        let target = |host: &str, tls: bool| Target {
            host: host.into(),
            port: 1883,
            tls: tls.then(|| TlsConnector::new().unwrap()),
        };
        // Warned: a login over plain MQTT to another machine.
        let w = cleartext_login_warning(&target("broker.lan", false), true).unwrap();
        assert!(
            w.contains("clear text") && w.contains("mqtts://") && !w.contains('\n'),
            "{w}"
        );
        // Not warned: TLS, no login, or loopback.
        assert!(cleartext_login_warning(&target("broker.lan", true), true).is_none());
        assert!(cleartext_login_warning(&target("broker.lan", false), false).is_none());
        assert!(cleartext_login_warning(&target("localhost", false), true).is_none());
        assert!(cleartext_login_warning(&target("127.0.0.1", false), true).is_none());
    }

    #[test]
    fn pem_bundle_splits_into_certificates() {
        let one = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----";
        let bundle = format!("# root A\n{one}\nnoise\n{one}\n-----BEGIN PRIVATE KEY-----\nBBBB\n");
        let blocks = pem_certificates(bundle.as_bytes());
        assert_eq!(blocks.len(), 2);
        assert!(
            blocks
                .iter()
                .all(|b| b.starts_with("-----BEGIN") && b.ends_with("-----\n"))
        );
        assert!(pem_certificates(b"\x30\x82\x01\x00 DER bytes").is_empty());
    }

    fn server(address: &str, tls: bool, ca: Option<&Path>, identity: Option<Identity>) -> Server {
        Server {
            address: address.into(),
            tls,
            ca: ca.map(Into::into),
            identity,
        }
    }

    #[test]
    fn client_tls_config_construction() {
        let pki = test_pki::make();
        let ca = Some(pki.ca_pem.as_path());
        let id = || Some(test_pki::identity(&pki.client_p12));

        // Plain MQTT: no connector, and what is for TLS only is refused rather than ignored.
        let t = resolve(&server("broker.lan", false, None, None)).unwrap();
        assert!(t.tls.is_none());
        let refused = |s| resolve(&s).err().expect("refused");
        assert!(matches!(
            refused(server("broker.lan", false, ca, None)),
            ConfigError::NotTls
        ));
        assert!(matches!(
            refused(server("mqtt://h", false, None, id())),
            ConfigError::NotTls
        ));

        // TLS with the OS roots only, with an extra CA, and with a client identity.
        let t = resolve(&server("mqtts://broker.lan", false, None, None)).unwrap();
        assert!(t.tls.is_some() && t.port == MQTTS_PORT);
        assert!(resolve(&server("broker.lan", true, ca, None)).is_ok());
        assert!(resolve(&server("broker.lan", true, ca, id())).is_ok());
    }

    #[test]
    fn unusable_files_are_named_and_no_password_is_repeated() {
        let pki = test_pki::make();
        let wrong = |ca: Option<&Path>, identity: Option<Identity>| {
            let error = resolve(&server("mqtts://h", false, ca, identity))
                .err()
                .expect("must fail");
            let text = error.to_string();
            let ConfigError::File { what, path, .. } = error else {
                panic!("{text}");
            };
            assert!(
                text.contains(path.file_name().unwrap().to_str().unwrap()),
                "{text}"
            );
            (what, text)
        };
        let missing = pki.ca_pem.with_file_name("missing.pem");
        assert_eq!(wrong(Some(&missing), None).0, TlsFile::Ca);
        // A PKCS#12 is not a PEM CA.
        let (_, m) = wrong(Some(&pki.server_p12), None);
        assert!(m.contains("no PEM certificate"), "{m}");
        let (what, m) = wrong(
            None,
            Some(Identity {
                path: pki.client_p12.clone(),
                password: "wrong-pass".into(),
            }),
        );
        assert_eq!(what, TlsFile::ClientIdentity);
        assert!(m.contains("its password is wrong"), "{m}");
        assert!(
            !m.contains("wrong-pass") && !m.contains(test_pki::PASSWORD),
            "{m}"
        );
        // A certificate without its key: an error, not a panic (native-tls on macOS panics).
        wrong(None, Some(test_pki::identity(&pki.cert_only_p12)));
        // Not a file at all.
        wrong(None, Some(test_pki::identity(&missing)));
    }

    #[test]
    fn broker_identity_is_validated_up_front() {
        let pki = test_pki::make();
        assert!(BrokerIdentity::load(&test_pki::identity(&pki.server_p12)).is_ok());
        for (path, password) in [
            (&pki.server_p12, "wrong-pass"),
            (&pki.cert_only_p12, test_pki::PASSWORD),
            (&pki.ca_pem, test_pki::PASSWORD),
        ] {
            let identity = Identity {
                path: path.clone(),
                password: password.into(),
            };
            let error = BrokerIdentity::load(&identity).err().expect("must fail");
            let m = error.to_string();
            assert!(
                matches!(
                    error,
                    ConfigError::File {
                        what: TlsFile::BrokerIdentity,
                        ..
                    }
                ),
                "{m}"
            );
            assert!(!m.contains("wrong-pass"), "{m}");
        }
    }
}
