pub(crate) mod auto_pair;
pub mod catalog;
pub(crate) mod device_identity;
pub(crate) mod direct;
pub mod index;
pub mod manager;
pub mod pairing;
pub mod pairing_string;
pub mod protocol;
pub mod proxy;
#[cfg(unix)]
pub(crate) mod sftp;
#[cfg(unix)]
pub mod ssh;
pub(crate) mod tunnel;
pub(crate) mod websocket;

pub use manager::Manager;

use anyhow::{Context, Result};
use axum::http::{header, HeaderMap};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use subtle::ConstantTimeEq;

/// Current wall-clock timestamp in Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The path a paired controller asks a target for to open SSH.
pub(crate) const SSH_PATH: &str = "/desktop/remote/ssh";
/// The `Upgrade` protocol spoken on [`SSH_PATH`].
pub(crate) const SSH_PROTOCOL: &str = "squire-ssh";
/// Carries the [`SshToken`] from the local CLI to this computer's proxy.
pub(crate) const SSH_TOKEN_HEADER: &str = "x-squire-ssh-token";

/// Proof that a local request to open SSH comes from the account running
/// Squire. The loopback API answers any local process, including other users'
/// on a shared machine, but only this account can read Squire's home.
pub struct SshToken(String);

impl SshToken {
    fn path(squire_home: &Path) -> PathBuf {
        squire_home.join("ssh-token")
    }

    /// A fresh token for this run, in an owner-only file.
    pub(crate) fn issue(squire_home: &Path) -> Result<Self> {
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let mut file = tempfile::NamedTempFile::new_in(squire_home)?;
        file.write_all(token.as_bytes())?;
        file.persist(Self::path(squire_home))?;
        Ok(Self(token))
    }

    pub(crate) fn read(squire_home: &Path) -> Result<String> {
        fs::read_to_string(Self::path(squire_home)).context(
            "The running Squire is older than this command. Restart it to use SSH \
                 (`squire service install` restarts the service).",
        )
    }

    /// Whether a local request may go on: one that mentions the SSH protocol
    /// anywhere in `Upgrade` must carry this token.
    pub(crate) fn admits(&self, headers: &HeaderMap) -> bool {
        let asks = headers.get_all(header::UPGRADE).iter().any(|value| {
            value.to_str().map_or(true, |value| {
                value
                    .split(',')
                    .any(|protocol| protocol.trim().eq_ignore_ascii_case(SSH_PROTOCOL))
            })
        });
        let presented = headers
            .get(SSH_TOKEN_HEADER)
            .map_or(&[][..], |value| value.as_bytes());
        let expected = self.0.as_bytes();
        // Compared in constant time, so timing reveals nothing of the token.
        !asks || bool::from(presented.ct_eq(expected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_upgrades_need_the_token_however_they_are_spelled() {
        let token = SshToken("secret".to_owned());
        let mut headers = HeaderMap::new();
        assert!(token.admits(&headers));
        headers.insert(header::UPGRADE, "websocket".parse().unwrap());
        assert!(token.admits(&headers));
        headers.insert(header::UPGRADE, "websocket, Squire-SSH".parse().unwrap());
        assert!(!token.admits(&headers));
        headers.insert(SSH_TOKEN_HEADER, "secreT".parse().unwrap());
        assert!(!token.admits(&headers));
        headers.insert(SSH_TOKEN_HEADER, "secret".parse().unwrap());
        assert!(token.admits(&headers));
    }
}
