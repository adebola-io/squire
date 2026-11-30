//! Pairing-string encoding and fingerprints.
use anyhow::{bail, ensure, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};

pub const PREFIX: &str = "squire-pair-1:";
pub const LIFETIME: i64 = 600;
pub type PublicKey = [u8; 32];
/// The device kinds the account page draws an icon for.
pub const KINDS: [&str; 5] = ["laptop", "desktop", "server", "tablet", "phone"];

const NAME_RULE: &str =
    "This device's name can't go in a pairing string. Use a name under 256 characters.";
const DAMAGED: &str = "This pairing string is incomplete. Copy the whole string again.";
const NOT_PAIRING: &str = "That isn't a pairing string. Copy it again from the other device.";
const EXPIRED: &str = "This pairing string has expired. On the device it came from, open \
     Settings > Devices > Add device and copy the new one.";
const OTHER_VERSION: &str = "This pairing string came from a different version of Squire. \
     Update Squire on both devices.";

// No Debug/Serialize: these fields include a bootstrap secret.
pub struct Invitation {
    pub public_key: PublicKey,
    pub secret: [u8; 16],
    pub expires_at: i64,
    pub name: String,
    pub kind: Option<String>,
}

pub fn validate_kind(kind: Option<&str>) -> Result<()> {
    match kind {
        None => Ok(()),
        Some(kind) if KINDS.contains(&kind) => Ok(()),
        Some(_) => bail!(invalid(NOT_PAIRING)),
    }
}

#[derive(Debug)]
pub struct InputError(pub String);
impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for InputError {}
pub fn invalid(message: &str) -> anyhow::Error {
    InputError(message.to_owned()).into()
}

pub fn validate_name(name: &str) -> Result<()> {
    let named = !name.trim().is_empty();
    let fits = name.len() <= 256;
    let plain = !name.chars().any(char::is_control);
    ensure!(named && fits && plain, invalid(NAME_RULE));
    Ok(())
}

impl Invitation {
    pub fn encode(&self) -> Result<String> {
        validate_name(&self.name)?;
        validate_kind(self.kind.as_deref())?;
        let kind = self.kind.as_deref().unwrap_or_default();
        let mut bytes = Vec::with_capacity(63 + self.name.len() + kind.len());
        bytes.extend_from_slice(&self.public_key);
        bytes.extend_from_slice(&self.secret);
        bytes.extend_from_slice(&self.expires_at.to_be_bytes());
        bytes.extend_from_slice(&(self.name.len() as u16).to_be_bytes());
        bytes.extend_from_slice(self.name.as_bytes());
        bytes.push(kind.len() as u8);
        bytes.extend_from_slice(kind.as_bytes());
        let checksum = Sha256::digest(&bytes);
        bytes.extend_from_slice(&checksum[..4]);
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub fn decode(value: &str, now: i64) -> Result<Self> {
        let value = value.trim();
        if value.starts_with("squire-pair-") && !value.starts_with(PREFIX) {
            bail!(invalid(OTHER_VERSION));
        }
        let Some(encoded) = value.strip_prefix(PREFIX) else {
            bail!(invalid(NOT_PAIRING));
        };
        ensure!(encoded.len() <= 1024, invalid(NOT_PAIRING));
        let damaged = || invalid(DAMAGED);
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| damaged())?;
        ensure!(bytes.len() >= 63, damaged());
        let payload_len = bytes.len() - 4;
        let digest = Sha256::digest(&bytes[..payload_len]);
        ensure!(digest[..4] == bytes[payload_len..], damaged());
        let expires_at = i64::from_be_bytes(bytes[48..56].try_into()?);
        ensure!(expires_at > now, invalid(EXPIRED));
        ensure!(expires_at <= now + LIFETIME, invalid(NOT_PAIRING));
        let name_len = usize::from(u16::from_be_bytes(bytes[56..58].try_into()?));
        ensure!(payload_len >= 59 + name_len, damaged());
        let name =
            std::str::from_utf8(&bytes[58..58 + name_len]).map_err(|_| invalid(NOT_PAIRING))?;
        validate_name(name)?;
        let kind_len = usize::from(bytes[58 + name_len]);
        ensure!(payload_len == 59 + name_len + kind_len, damaged());
        let kind = std::str::from_utf8(&bytes[59 + name_len..payload_len])
            .map_err(|_| invalid(NOT_PAIRING))?;
        let kind = Some(kind)
            .filter(|kind| !kind.is_empty())
            .map(str::to_owned);
        validate_kind(kind.as_deref())?;
        Ok(Self {
            public_key: bytes[..32].try_into()?,
            secret: bytes[32..48].try_into()?,
            expires_at,
            name: name.to_owned(),
            kind,
        })
    }
}

pub fn fingerprint(key: &PublicKey) -> String {
    let digest = Sha256::digest(key);
    let groups = digest[..8].as_chunks::<2>().0.iter();
    let hex: Vec<String> = groups
        .map(|pair| format!("{:02x}{:02x}", pair[0], pair[1]))
        .collect();
    hex.join("-")
}
