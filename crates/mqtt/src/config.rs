//! How a connection to a broker is configured, and what can be wrong with it: plain data that the CLI
//! makes of its flags and TOWER Playground of its settings. Everything in it is checked, and every file
//! read, before a serial port is opened or a thread started.

use std::path::{Path, PathBuf};

use crate::broker::AccessRefusal;
use crate::login::LoginError;

/// A broker to connect to, as a person names it.
#[derive(Debug, Clone, Default)]
pub struct Server {
    /// `HOST[:PORT]` (plain, port 1883) or `mqtts://HOST[:PORT]` (TLS, port 8883).
    pub address: String,
    /// Connect over TLS (the same as `mqtts://`).
    pub tls: bool,
    /// Trust the CAs in this PEM file too, next to those of the operating system.
    pub ca: Option<PathBuf>,
    /// The certificate this side presents, for a broker that asks its clients for one.
    pub identity: Option<Identity>,
}

/// A certificate with its private key: a PKCS#12 file and its password (empty: none).
#[derive(Clone)]
pub struct Identity {
    pub path: PathBuf,
    pub password: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({}, <redacted>)", self.path.display())
    }
}

/// What is wrong with a configuration. Nothing was touched yet.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Prefix(String),
    #[error("{0}")]
    Login(#[from] LoginError),
    /// The broker's address does not read as one.
    #[error("{0}")]
    Address(String),
    /// A CA or a client certificate for a link that has no use for them.
    #[error("a CA file and a client certificate are for a TLS link, and this one is plain MQTT")]
    NotTls,
    #[error("{what} {}: {why}", path.display())]
    File {
        what: TlsFile,
        path: PathBuf,
        why: String,
    },
    #[error("setting up TLS: {0}")]
    Tls(String),
    /// The embedded broker may not be served like this.
    #[error("{0}")]
    Access(#[from] AccessRefusal),
}

impl ConfigError {
    pub(crate) fn file(what: TlsFile, path: &Path, why: impl ToString) -> Self {
        Self::File {
            what,
            path: path.to_path_buf(),
            why: why.to_string(),
        }
    }
}

/// The files that TLS needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsFile {
    /// [`Server::ca`].
    Ca,
    /// [`Server::identity`].
    ClientIdentity,
    /// The embedded broker's own.
    BrokerIdentity,
}

impl std::fmt::Display for TlsFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ca => "the CA file",
            Self::ClientIdentity => "the client certificate",
            Self::BrokerIdentity => "the broker's certificate",
        })
    }
}
