//! What to do about an error, in the words of this program: its options and environment variables. The
//! libraries say what went wrong by their typed errors and know nothing of a command line (TOWER
//! Playground has other words for the same); `main` prints this as a `hint:` below the error.

use tower_host::port::{OpenError, OpenErrorKind, PickError};
use tower_mqtt::bridge::StartError;
use tower_mqtt::broker::{AccessRefusal, BrokerError};
use tower_mqtt::client::{Cause, ClientError};
use tower_mqtt::config::{ConfigError, TlsFile};
use tower_mqtt::login::LoginError;
use tower_mqtt::pair::PairError;

/// The hint for `e`, when there is something to add to what it says.
pub(crate) fn of(e: &anyhow::Error) -> Option<String> {
    e.chain().find_map(advice)
}

fn advice(cause: &(dyn std::error::Error + 'static)) -> Option<String> {
    if let Some(e) = cause.downcast_ref::<StartError>() {
        return match e {
            StartError::Config(e) => config(e),
            StartError::Pick(e) => pick(e),
            StartError::Port(e) => open(e),
            StartError::Broker(e) => broker(e),
            StartError::Refused(_) | StartError::Thread(_) => None,
        };
    }
    if let Some(e) = cause.downcast_ref::<ClientError>() {
        return match e {
            ClientError::Config(e) => config(e),
            ClientError::Connect { cause, .. } => connect(*cause).map(Into::into),
            ClientError::Offline => Some(
                "start `tower gateway`, or name the broker of a running one with --mqtt (and its --prefix)"
                    .into(),
            ),
            _ => None,
        };
    }
    if let Some(PairError::Port(e)) = cause.downcast_ref() {
        return open(e);
    }
    if let Some(e) = cause.downcast_ref::<tower_flasher::error::Error>() {
        return flasher(e);
    }
    cause
        .downcast_ref::<OpenError>()
        .and_then(open)
        .or_else(|| cause.downcast_ref::<PickError>().and_then(pick))
        .or_else(|| cause.downcast_ref::<ConfigError>().and_then(config))
}

fn pick(e: &PickError) -> Option<String> {
    matches!(e, PickError::Several(_))
        .then(|| "name one with -d/--device (`tower devices --ask` says what each runs)".into())
}

fn open(e: &OpenError) -> Option<String> {
    match e.kind {
        OpenErrorKind::Busy => Some(
            "another program has the port open: a running `tower gateway`, a console, TOWER Playground"
                .into(),
        ),
        // Only of a serial port: a file that may not be read (an image, a certificate) is nothing that
        // the port's group helps with.
        OpenErrorKind::Denied if cfg!(target_os = "linux") => Some(
            "the serial port belongs to the `dialout` group (`uucp` on Arch): `sudo usermod -aG dialout \
             $USER`, then log out and back in"
                .into(),
        ),
        _ => None,
    }
}

fn flasher(e: &tower_flasher::error::Error) -> Option<String> {
    use tower_flasher::error::Error;
    match e {
        Error::Open(e) => open(e),
        Error::Usb { source, .. }
            if cfg!(target_os = "linux") && source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            Some(
                "allow your user to open the STM32 DFU bootloader with a udev rule, e.g. \
                 /etc/udev/rules.d/50-stm32-dfu.rules containing \
                 SUBSYSTEM==\"usb\", ATTRS{idVendor}==\"0483\", ATTRS{idProduct}==\"df11\", TAG+=\"uaccess\" \
                 (then `sudo udevadm control --reload` and replug)"
                    .into(),
            )
        }
        _ => None,
    }
}

fn connect(cause: Cause) -> Option<&'static str> {
    Some(match cause {
        Cause::NotRunning => {
            "nothing listens there: start `tower gateway`, or name the broker of a running one with --mqtt"
        }
        // The library's text says what to check about the handshake itself.
        Cause::Tls => "--mqtt-ca trusts a private CA; the name after --mqtt must be one of the certificate's",
        Cause::Closed => "a login is --mqtt-user (or TOWER_MQTT_USER) with TOWER_MQTT_PASSWORD",
        Cause::Silent | Cause::Other => return None,
    })
}

fn config(e: &ConfigError) -> Option<String> {
    let hint = match e {
        ConfigError::Login(LoginError::NoUser) => "the user is --mqtt-user or TOWER_MQTT_USER",
        ConfigError::Login(LoginError::NoPassword) => {
            "the password is best given in TOWER_MQTT_PASSWORD (`ps` shows --mqtt-password to everybody)"
        }
        ConfigError::Login(LoginError::EmptyUser) => "see --mqtt-user and TOWER_MQTT_USER",
        ConfigError::Address(_) => {
            "--mqtt takes HOST[:PORT] or mqtts://HOST[:PORT]; a login goes in --mqtt-user (or \
             TOWER_MQTT_USER) and TOWER_MQTT_PASSWORD"
        }
        ConfigError::NotTls => "for TLS: --mqtt mqtts://HOST, or --mqtt-tls",
        ConfigError::File { what, .. } => match what {
            TlsFile::Ca => "--mqtt-ca takes a PEM file",
            TlsFile::ClientIdentity => {
                "--mqtt-client-identity takes a PKCS#12 file, its password is \
                 TOWER_MQTT_CLIENT_IDENTITY_PASSWORD"
            }
            TlsFile::BrokerIdentity => {
                "--broker-tls-identity takes a PKCS#12 file, its password is TOWER_BROKER_TLS_PASSWORD"
            }
        },
        ConfigError::Access(refusal) => return Some(access(refusal)),
        ConfigError::Prefix(_) | ConfigError::Tls(_) => return None,
    };
    Some(hint.into())
}

/// The ways out of a refused bind: what it lacks, or no other address than this computer's.
fn access(refusal: &AccessRefusal) -> String {
    let mut needs = Vec::new();
    if refusal.no_login {
        needs.push("--mqtt-user with TOWER_MQTT_PASSWORD");
    }
    if refusal.no_tls {
        needs.push(
            "--broker-tls-identity (or --broker-allow-plaintext, which accepts clear text on a network you \
             trust)",
        );
    }
    format!(
        "give it {}; or keep it on 127.0.0.1 and reach it through an SSH tunnel or a VPN",
        needs.join(" and ")
    )
}

fn broker(e: &BrokerError) -> Option<String> {
    matches!(e, BrokerError::Bind { .. }).then(|| {
        "another broker already running there is used with --mqtt HOST[:PORT]; --broker ADDR:PORT picks \
         another port"
            .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use tower_flasher::error::Error as Flasher;

    fn hint(e: impl std::error::Error + Send + Sync + 'static) -> Option<String> {
        of(&anyhow::Error::new(e).context("doing something"))
    }

    fn open_error(kind: io::ErrorKind) -> OpenError {
        OpenError::new(
            "/dev/ttyUSB0",
            &serialport::Error::new(serialport::ErrorKind::Io(kind), "open"),
        )
    }

    /// The group that opens a serial port is told for a denied open, however the error is wrapped, and
    /// for nothing else.
    #[test]
    fn a_denied_port_is_told_from_a_denied_file() {
        let denied = || open_error(io::ErrorKind::PermissionDenied);
        for hint in [
            hint(denied()),
            hint(Flasher::Open(denied())),
            hint(StartError::Port(denied())),
            hint(PairError::Port(denied())),
        ] {
            assert_eq!(
                hint.is_some_and(|h| h.contains("dialout")),
                cfg!(target_os = "linux")
            );
        }
        assert_eq!(hint(open_error(io::ErrorKind::NotFound)), None);
        assert_eq!(hint(io::Error::from(io::ErrorKind::PermissionDenied)), None);
        assert_eq!(of(&anyhow::anyhow!("permission denied (only words)")), None);
    }

    /// Every way out that an option gives is named, and no password is asked for on the command line.
    #[test]
    fn a_refused_broker_names_its_options() {
        let refusal = |no_login, no_tls| {
            let listen = "0.0.0.0:1883".parse().unwrap();
            let refusal = AccessRefusal {
                listen,
                no_login,
                no_tls,
            };
            hint(StartError::Config(refusal.into())).unwrap()
        };
        assert!(
            refusal(true, true).contains("--mqtt-user with TOWER_MQTT_PASSWORD and --broker-tls-identity")
        );
        assert!(!refusal(true, false).contains("--broker-tls-identity"));
        let clear = refusal(false, true);
        assert!(!clear.contains("--mqtt-user") && clear.contains("--broker-allow-plaintext"));
    }

    /// The names in the hints are options of this program.
    #[test]
    fn the_options_named_exist() {
        use clap::CommandFactory as _;
        let mut command = crate::args::Cli::command();
        command.build();
        let mut options = std::collections::BTreeSet::new();
        let mut commands = vec![&command];
        while let Some(c) = commands.pop() {
            options.extend(c.get_arguments().filter_map(|a| a.get_long()));
            commands.extend(c.get_subcommands());
        }
        let source = include_str!("advice.rs");
        for word in source.split(|c: char| !(c.is_ascii_lowercase() || c == '-')) {
            // `cargo` and `udevadm` have options of their own.
            if let Some(name) = word
                .strip_prefix("--")
                .filter(|n| !n.is_empty() && *n != "reload")
            {
                assert!(options.contains(name), "--{name}");
            }
        }
    }
}
