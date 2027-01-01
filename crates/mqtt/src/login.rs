//! The login of an MQTT connection: a user with a password, or nobody.

/// One MQTT login. Its debug print leaves the password out: it must never land in a log line or a
/// panic message.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credentials({:?}, <redacted>)", self.user)
    }
}

/// Half a login. It is an error, not a login left out: an anonymous connection would only be refused
/// by a broker that wants one, with no hint why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error("the MQTT user is empty")]
    EmptyUser,
    #[error("the MQTT user has no password")]
    NoPassword,
    #[error("an MQTT password without a user")]
    NoUser,
}

impl Credentials {
    /// Both, or neither: no login.
    pub fn pair(user: Option<&str>, password: Option<&str>) -> Result<Option<Self>, LoginError> {
        match (user, password) {
            (Some(""), _) => Err(LoginError::EmptyUser),
            (Some(user), Some(password)) => Ok(Some(Self {
                user: user.to_string(),
                password: password.to_string(),
            })),
            (Some(_), None) => Err(LoginError::NoPassword),
            (None, Some(_)) => Err(LoginError::NoUser),
            (None, None) => Ok(None),
        }
    }

    /// Whether a client that says `user` and `password` is this one.
    pub fn is(&self, user: &[u8], password: &[u8]) -> bool {
        // Both are compared, whatever the first says.
        constant_time_eq(user, self.user.as_bytes()) & constant_time_eq(password, self.password.as_bytes())
    }
}

/// Compares without an early exit, so the time taken says nothing about a secret (but its length).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_whole_or_an_error() {
        assert_eq!(Credentials::pair(None, None), Ok(None));
        let login = Credentials::pair(Some("u"), Some("p")).unwrap().unwrap();
        assert_eq!((login.user.as_str(), login.password.as_str()), ("u", "p"));
        assert_eq!(Credentials::pair(Some("u"), None), Err(LoginError::NoPassword));
        assert_eq!(Credentials::pair(None, Some("p")), Err(LoginError::NoUser));
        assert_eq!(Credentials::pair(Some(""), Some("p")), Err(LoginError::EmptyUser));
    }

    #[test]
    fn a_login_is_the_user_and_the_password() {
        let login = Credentials::pair(Some("u"), Some("pass")).unwrap().unwrap();
        assert!(login.is(b"u", b"pass"));
        for (user, password) in [
            ("u", "past"),
            ("u", ""),
            ("u", "pass1"),
            ("v", "pass"),
            ("", "pass"),
        ] {
            assert!(
                !login.is(user.as_bytes(), password.as_bytes()),
                "{user:?} {password:?}"
            );
        }
    }

    #[test]
    fn a_debug_print_keeps_the_password() {
        let login = Credentials {
            user: "ops".into(),
            password: "s3cret".into(),
        };
        assert_eq!(format!("{login:?}"), r#"Credentials("ops", <redacted>)"#);
    }
}
