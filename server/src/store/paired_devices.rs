//! Pairing state; secret values live only in the `secrets` table.
use super::{secrets::Secrets, Store};
use crate::remote::pairing_string::{
    fingerprint, invalid, validate_kind, validate_name, Invitation, PublicKey, LIFETIME,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

const IDENTITY_SECRET: &str = "paired:identity";
const ROTATION_REFUSED: &str =
    "Squire cannot repair this device's pairing setup. Restore this profile from a backup, \
     or use a new one.";
const PENDING_CONFLICT: &str = "This device is already waiting to pair with that one. \
     Remove it first, then paste the new string.";
const NO_MATCH: &str = "There is no paired device with that name. Check the list of devices.";
const AMBIGUOUS: &str = "More than one paired device has that name. Remove it from the list \
     of devices instead.";
const SELECTOR_REQUIRED: &str = "Choose which device to remove.";
const NO_IDENTITY: &str = "This device has no pairing setup yet. Restart Squire to create one.";
const NO_KEY: &str =
    "This device's pairing key is missing. Restore this profile from a backup, or use a new one.";
const LOST_SECRET: &str = "Squire lost this pairing's secret. Start the pairing again.";
const NO_WAITING: &str =
    "This device is no longer waiting to pair with that one. Create a new pairing string.";
const NOT_WAITING: &str = "This device is no longer waiting to pair. Create a new pairing string.";
const NOT_PAIRED: &str = "That device is no longer paired with this one.";
const SECRET_FAILED: &str = "Squire could not create the pairing string. Try again.";
const SELF_PAIRING: &str = "This pairing string was created on this device. \
     Paste it on the other one.";
const EXPIRED_STRING: &str = "This pairing string has expired. On the device it came from, open \
     Settings > Devices > Add device and copy the new one.";
const NEXT_EXPIRY: &str = "SELECT min(expires_at) FROM (SELECT expires_at FROM \
     paired_pending UNION ALL SELECT expires_at FROM paired_invitations)";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub public_key: String,
    pub fingerprint: String,
    pub created_at: i64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: Option<String>,
    pub public_key: String,
    pub fingerprint: String,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub kind: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub controllers: Vec<Entry>,
    pub targets: Vec<Entry>,
    pub pending_pairings: Vec<Entry>,
    pub invitations: Vec<Entry>,
}
/// What `unpair` removed, so a live tunnel for that key can be closed.
pub struct Removed {
    pub fingerprint: String,
    pub public_key: PublicKey,
    /// The account device ID of a removed target, whose index rows go too.
    pub device_id: Option<String>,
}
/// The invitation behind the current pairing string on this installation.
pub struct OpenInvitation {
    pub id: String,
    pub secret: [u8; 16],
    pub expires_at: i64,
}

/// Whether the relay socket has a reason to stay open without Remote Access.
pub fn has_pairing(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM paired_controllers UNION ALL \
             SELECT 1 FROM paired_pending WHERE expires_at>?1",
        )?
        .exists([chrono::Utc::now().timestamp()])?)
}
pub async fn controller_generation(store: &Store, public: &PublicKey) -> Result<Option<String>> {
    let public = *public;
    store
        .read(move |db| {
            Ok(db
                .query_row(
                    "SELECT generation FROM paired_controllers WHERE public_key=?1",
                    [public.as_slice()],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .await
}
pub async fn pending_secret(
    store: &Store,
    public: &PublicKey,
) -> Result<Option<(String, [u8; 16])>> {
    let public = *public;
    store
        .read(move |db| {
            let reference: Option<String> = db
                .query_row(
                    "SELECT secret_ref FROM paired_pending \
                     WHERE public_key=?1 AND expires_at>?2",
                    params![public.as_slice(), chrono::Utc::now().timestamp()],
                    |row| row.get(0),
                )
                .optional()?;
            reference
                .map(|reference| Ok((reference.clone(), secret::<16>(db, &reference)?)))
                .transpose()
        })
        .await
}
pub async fn open_invitation(store: &Store) -> Result<Option<OpenInvitation>> {
    store
        .read(|db| {
            let row: Option<(String, String, i64)> = db
                .query_row(
                    "SELECT id,secret_ref,expires_at FROM paired_invitations \
                     WHERE expires_at>?1 ORDER BY created_at DESC LIMIT 1",
                    [chrono::Utc::now().timestamp()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            row.map(|(id, reference, expires_at)| {
                Ok(OpenInvitation {
                    id,
                    secret: secret::<16>(db, &reference)?,
                    expires_at,
                })
            })
            .transpose()
        })
        .await
}
/// Whether `device` is a target this installation pinned.
pub async fn pinned_target(store: &Store, device: String) -> Result<bool> {
    store
        .read(move |db| {
            Ok(db
                .prepare("SELECT 1 FROM paired_targets WHERE device_id=?1")?
                .exists([device])?)
        })
        .await
}
fn key(bytes: Vec<u8>) -> Result<PublicKey> {
    bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid stored pairing public key"))
}
fn secret<const N: usize>(db: &Connection, reference: &str) -> Result<[u8; N]> {
    let encoded = Secrets::get_in(db, reference)?.context(invalid(LOST_SECRET))?;
    URL_SAFE_NO_PAD
        .decode(encoded)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .context(invalid(LOST_SECRET))
}
fn identity_row(db: &Connection) -> Result<Option<(PublicKey, i64)>> {
    let row = db
        .query_row(
            "SELECT public_key, created_at FROM paired_identity WHERE id=1",
            [],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(bytes, created)| Ok((key(bytes)?, created)))
        .transpose()
}
/// Startup only: runs before the HTTP server, so it uses the blocking bridge.
pub fn ensure_identity(store: &Store) -> Result<Identity> {
    let (public, created_at) = store.write_blocking(|db| {
        if let Some(row) = identity_row(db)? {
            let _: [u8; 32] = secret(db, IDENTITY_SECRET)?;
            return Ok(row);
        }
        ensure!(
            Secrets::get_in(db, IDENTITY_SECRET)?.is_none(),
            ROTATION_REFUSED
        );
        let params = "Noise_KK_25519_ChaChaPoly_SHA256".parse()?;
        let pair = snow::Builder::new(params).generate_keypair()?;
        let public = key(pair.public)?;
        let now = chrono::Utc::now().timestamp();
        Secrets::set_in(db, IDENTITY_SECRET, &URL_SAFE_NO_PAD.encode(pair.private))?;
        db.execute(
            "INSERT INTO paired_identity(id,public_key,secret_ref,created_at) \
             VALUES(1,?1,?2,?3)",
            params![public.as_slice(), IDENTITY_SECRET, now],
        )?;
        Ok((public, now))
    })?;
    Ok(Identity {
        public_key: URL_SAFE_NO_PAD.encode(public),
        fingerprint: fingerprint(&public),
        created_at,
    })
}
/// This installation's public key, for the controller's preamble.
pub fn identity_public_key(store: &Store) -> Result<PublicKey> {
    store.read_blocking(|db| {
        identity_row(db)?
            .map(|(public, _)| public)
            .context(NO_IDENTITY)
    })
}
/// The pinned key of a target, by the hosted device id it was paired with.
pub async fn pinned_key(store: &Store, device: String) -> Result<Option<PublicKey>> {
    store
        .read(move |db| {
            let bytes: Option<Vec<u8>> = db
                .query_row(
                    "SELECT public_key FROM paired_targets WHERE device_id=?1",
                    [device],
                    |row| row.get(0),
                )
                .optional()?;
            bytes.map(key).transpose()
        })
        .await
}
/// Stage 3 only; no endpoint returns this.
pub fn private_key(store: &Store) -> Result<[u8; 32]> {
    let encoded = store.secrets.get(IDENTITY_SECRET)?.context(NO_KEY)?;
    URL_SAFE_NO_PAD
        .decode(encoded)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .context(NO_KEY)
}

pub async fn create_invitation(
    store: &Store,
    name: String,
    kind: Option<String>,
) -> Result<(String, i64)> {
    validate_name(&name)?;
    validate_kind(kind.as_deref())?;
    store
        .write(move |db| {
            let now = chrono::Utc::now().timestamp();
            let (public_key, _) = identity_row(db)?.context(NO_IDENTITY)?;
            // A string already copied must keep working until the other device has
            // pasted it, which on a server includes installing Squire and signing in.
            // So the open invitation is reused while half its life is left, and only
            // then replaced: every window and every request shows the same string.
            let open: Option<(String, Option<String>, String, i64)> = db
                .query_row(
                    "SELECT name,kind,secret_ref,expires_at FROM paired_invitations \
                     WHERE public_key=?1 AND expires_at>?2 ORDER BY created_at DESC LIMIT 1",
                    params![public_key.as_slice(), now + LIFETIME / 2],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            if let Some((name, kind, reference, expires_at)) = open {
                let invitation = Invitation {
                    public_key,
                    secret: secret::<16>(db, &reference)?,
                    expires_at,
                    name,
                    kind,
                };
                return Ok((invitation.encode()?, expires_at));
            }
            // One open invitation per controller: a new string replaces the old one.
            remove_rows(
                db,
                "paired_invitations",
                "public_key=?1",
                &public_key.as_slice(),
            )?;
            let mut random = [0; 16];
            getrandom::fill(&mut random).map_err(|_| invalid(SECRET_FAILED))?;
            let invitation = Invitation {
                public_key,
                secret: random,
                expires_at: now + LIFETIME,
                name,
                kind,
            };
            let encoded = invitation.encode()?;
            let id = uuid::Uuid::new_v4().to_string();
            let reference = format!("paired:invitation:{id}");
            Secrets::set_in(db, &reference, &URL_SAFE_NO_PAD.encode(random))?;
            db.execute(
                "INSERT INTO paired_invitations \
                 (id,public_key,name,kind,secret_ref,created_at,expires_at) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    id,
                    public_key.as_slice(),
                    invitation.name,
                    invitation.kind,
                    reference,
                    now,
                    invitation.expires_at,
                ],
            )?;
            Ok((encoded, invitation.expires_at))
        })
        .await
}

pub async fn accept(store: &Store, value: String) -> Result<bool> {
    // Re-check expiry inside the writer.
    let invitation = Invitation::decode(&value, chrono::Utc::now().timestamp())?;
    store
        .write(move |db| {
            let now = chrono::Utc::now().timestamp();
            ensure!(invitation.expires_at > now, invalid(EXPIRED_STRING));
            let (local, _) = identity_row(db)?.context(NO_IDENTITY)?;
            ensure!(local != invitation.public_key, invalid(SELF_PAIRING));
            let existing: Option<(String, String, i64)> = db
                .query_row(
                    "SELECT secret_ref,name,expires_at FROM paired_pending \
                     WHERE public_key=?1",
                    [invitation.public_key.as_slice()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((reference, name, expiry)) = existing {
                let same = expiry == invitation.expires_at
                    && name == invitation.name
                    && secret::<16>(db, &reference)? == invitation.secret;
                ensure!(expiry > now && same, invalid(PENDING_CONFLICT));
                return Ok(false);
            }
            let reference = format!("paired:pending:{}", uuid::Uuid::new_v4());
            Secrets::set_in(db, &reference, &URL_SAFE_NO_PAD.encode(invitation.secret))?;
            db.execute(
                "INSERT INTO paired_pending \
                 (public_key,name,kind,secret_ref,created_at,expires_at) \
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    invitation.public_key.as_slice(),
                    invitation.name,
                    invitation.kind,
                    reference,
                    now,
                    invitation.expires_at,
                ],
            )?;
            Ok(true)
        })
        .await
}

fn remove_rows(
    db: &Connection,
    table: &str,
    filter: &str,
    value: &dyn rusqlite::ToSql,
) -> Result<usize> {
    // Table and filter are fixed internal fragments, never request values.
    let references = {
        let sql = format!("SELECT secret_ref FROM {table} WHERE {filter}");
        let mut statement = db.prepare(&sql)?;
        let rows = statement.query_map([value], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let count = db.execute(&format!("DELETE FROM {table} WHERE {filter}"), [value])?;
    for reference in references {
        Secrets::delete_in(db, &reference)?;
    }
    Ok(count)
}

pub async fn prune(store: &Store) -> Result<bool> {
    store
        .write(|db| {
            let now = chrono::Utc::now().timestamp();
            let removed = remove_rows(db, "paired_pending", "expires_at<=?1", &now)?
                + remove_rows(db, "paired_invitations", "expires_at<=?1", &now)?;
            Ok(removed > 0)
        })
        .await
}
pub async fn next_expiry(store: &Store) -> Result<Option<i64>> {
    store
        .read(|db| Ok(db.query_row(NEXT_EXPIRY, [], |row| row.get(0))?))
        .await
}

/// `id` is the column that names an entry to the user, or `NULL` for none.
fn entries(db: &Connection, table: &str, id: &str, completed: bool) -> Result<Vec<Entry>> {
    let (created, used, expiry) = if completed {
        ("paired_at", "last_used_at", "NULL")
    } else {
        ("created_at", "NULL", "expires_at")
    };
    let sql = format!(
        "SELECT {id},public_key,name,{created},{used},{expiry},kind \
         FROM {table} ORDER BY {created},public_key"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;
    rows.map(|row| {
        let (id, bytes, name, created_at, last_used_at, expires_at, kind) = row?;
        let public = key(bytes)?;
        Ok(Entry {
            id,
            public_key: URL_SAFE_NO_PAD.encode(public),
            fingerprint: fingerprint(&public),
            name,
            created_at,
            last_used_at,
            expires_at,
            kind,
        })
    })
    .collect()
}
pub async fn list(store: &Store) -> Result<Listing> {
    store
        .read(|db| {
            // One read transaction: no mixed list from concurrent expiry/unpair.
            let tx = db.unchecked_transaction()?;
            Ok(Listing {
                controllers: entries(&tx, "paired_controllers", "NULL", true)?,
                targets: entries(&tx, "paired_targets", "device_id", true)?,
                pending_pairings: entries(&tx, "paired_pending", "NULL", false)?,
                invitations: entries(&tx, "paired_invitations", "id", false)?,
            })
        })
        .await
}

pub async fn unpair(store: &Store, selector: String) -> Result<Removed> {
    ensure!(!selector.trim().is_empty(), invalid(SELECTOR_REQUIRED));
    store
        .write(move |db| {
            let compact = selector.trim().replace('-', "");
            let own = identity_row(db)?.context(NO_IDENTITY)?.0;
            let invitation = db
                .prepare("SELECT 1 FROM paired_invitations WHERE id=?1")?
                .exists([&selector])?;
            if invitation {
                remove_rows(db, "paired_invitations", "id=?1", &selector)?;
                return Ok(Removed {
                    public_key: own,
                    fingerprint: fingerprint(&own),
                    device_id: None,
                });
            }
            let mut matches = Vec::new();
            // Invitations carry our own key, so unpair never selects them.
            for (table, completed) in [
                ("paired_controllers", true),
                ("paired_targets", true),
                ("paired_pending", false),
            ] {
                for entry in entries(db, table, "NULL", completed)? {
                    let by_fingerprint = entry.fingerprint.eq_ignore_ascii_case(&compact);
                    let by_dashes = entry.fingerprint.eq_ignore_ascii_case(selector.trim());
                    let by_name = entry.name.eq_ignore_ascii_case(selector.trim());
                    if by_fingerprint || by_dashes || by_name {
                        let public = key(URL_SAFE_NO_PAD.decode(entry.public_key)?)?;
                        if !matches.contains(&public) {
                            matches.push(public);
                        }
                    }
                }
            }
            ensure!(!matches.is_empty(), invalid(NO_MATCH));
            ensure!(matches.len() == 1, invalid(AMBIGUOUS));
            let public = matches[0];
            let device_id: Option<String> = db
                .query_row(
                    "SELECT device_id FROM paired_targets WHERE public_key=?1",
                    [public.as_slice()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            db.execute(
                "DELETE FROM paired_controllers WHERE public_key=?1",
                [public.as_slice()],
            )?;
            db.execute(
                "DELETE FROM paired_targets WHERE public_key=?1",
                [public.as_slice()],
            )?;
            remove_rows(db, "paired_pending", "public_key=?1", &public.as_slice())?;
            let invitations = entries(db, "paired_invitations", "id", false)?;
            for invitation in invitations {
                if let Some(id) = invitation.id {
                    remove_rows(db, "paired_invitations", "id=?1", &id)?;
                }
            }
            Ok(Removed {
                fingerprint: fingerprint(&public),
                public_key: public,
                device_id,
            })
        })
        .await
}

/// Stage 3 only, after authenticated controller confirmation.
pub async fn trust_controller(store: &Store, public: PublicKey, generation: String) -> Result<()> {
    store
        .write(move |db| {
            let now = chrono::Utc::now().timestamp();
            let pending: Option<(String, Option<String>)> = db
                .query_row(
                    "SELECT name,kind FROM paired_pending \
                     WHERE public_key=?1 AND expires_at>?2 AND secret_ref=?3",
                    params![public.as_slice(), now, generation],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let (name, kind) = pending.context(invalid(NO_WAITING))?;
            db.execute(
                "INSERT INTO paired_controllers(public_key,name,kind,paired_at,last_used_at,generation) \
                 VALUES(?1,?2,?3,?4,?4,?5) ON CONFLICT(public_key) DO UPDATE SET \
                 name=excluded.name,kind=excluded.kind,last_used_at=excluded.last_used_at",
                params![public.as_slice(), name, kind, now, generation],
            )?;
            Ok(())
        })
        .await
}
/// Stage 3 only, after authenticated target confirmation.
pub async fn pin_target(
    store: &Store,
    public: PublicKey,
    name: String,
    kind: Option<String>,
    invitation_id: String,
    device_id: String,
) -> Result<()> {
    validate_name(&name)?;
    validate_kind(kind.as_deref())?;
    store
        .write(move |db| {
            let now = chrono::Utc::now().timestamp();
            let invited = db
                .prepare("SELECT 1 FROM paired_invitations WHERE id=?1 AND expires_at>?2")?
                .exists(params![invitation_id, now])?;
            ensure!(invited, invalid(NOT_WAITING));
            db.execute(
                "INSERT INTO paired_targets \
                 (public_key,name,kind,paired_at,last_used_at,device_id) \
                 VALUES(?1,?2,?3,?4,?4,?5) ON CONFLICT(public_key) DO UPDATE SET \
                 name=excluded.name,kind=excluded.kind,device_id=excluded.device_id,\
                 last_used_at=excluded.last_used_at",
                params![public.as_slice(), name, kind, now, device_id],
            )?;
            remove_rows(db, "paired_invitations", "id=?1", &invitation_id)?;
            Ok(())
        })
        .await
}
/// Stage 3 only, after authenticated pinned session.
pub async fn controller_used(store: &Store, public: PublicKey, generation: String) -> Result<()> {
    store
        .write(move |db| {
            let updated = db.execute(
                "UPDATE paired_controllers SET last_used_at=?2 WHERE public_key=?1 AND generation=?3",
                params![public.as_slice(), chrono::Utc::now().timestamp(), generation],
            )?;
            ensure!(updated == 1, invalid(NOT_PAIRED));
            remove_rows(db, "paired_pending", "public_key=?1", &public.as_slice())?;
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paired_target_listing_keeps_its_device_id() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(&crate::storage::StoragePaths::from_home(
            home.path().to_owned(),
        ))?;
        store
            .write(|db| {
                db.execute(
                    "INSERT INTO paired_targets \
                     (public_key,name,kind,paired_at,last_used_at,device_id) \
                     VALUES (?1,'Mac',NULL,1,1,'device-123')",
                    [[7u8; 32].as_slice()],
                )?;
                Ok(())
            })
            .await?;
        let paired = list(&store).await?.targets;
        assert_eq!(paired.len(), 1);
        assert_eq!(paired[0].id.as_deref(), Some("device-123"));
        Ok(())
    }
}
