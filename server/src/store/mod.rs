//! Unified SQLite store (plan 013).
//!
//! Machine-managed persistence with a serialized writer and independent readers.
pub mod blobs;
pub mod changes;
pub mod connections;
pub mod conversations;
pub mod paired_devices;
pub mod remote_index;
pub mod schema;
pub mod secrets;

use crate::storage::StoragePaths;
use anyhow::{Context, Result};
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{
    fs,
    fs::File,
    sync::{Arc, Mutex},
};

/// Another process holds this home's `store.lock`: a Squire is already
/// running from it. Every Squire version takes this lock, so `main` uses it
/// to hand a second launch over to the running one.
#[derive(Debug)]
pub struct HomeInUse;

impl std::fmt::Display for HomeInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Squire is already using this home directory")
    }
}

impl std::error::Error for HomeInUse {}

/// Whether another process holds this home's lock right now. Checking takes the lock for a
/// moment and releases it.
pub fn home_in_use(paths: &StoragePaths) -> Result<bool> {
    let path = paths.squire_home.join("store.lock");
    if !path.exists() {
        return Ok(false);
    }
    let file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Single serialized transaction writer, independent read-only WAL pool.
///
/// The writer is a plain `Mutex<Connection>`; all writes run in one
/// transaction on whichever blocking thread holds the lock. Reads use the
/// pool and never wait for the writer. There is exactly one writable
/// connection (this mutex); `Secrets` shares it, so multi-table writes stay
/// atomic in a single transaction.
pub struct Store {
    writer: Arc<Mutex<Connection>>,
    _home_lock: File,
    readers: Pool<SqliteConnectionManager>,
    pub blobs: blobs::BlobStore,
    pub change_notify: tokio::sync::broadcast::Sender<()>,
    pub secrets: secrets::Secrets,
    pub chatgpt_auth_path: std::path::PathBuf,
}

impl Store {
    pub fn open(paths: &StoragePaths) -> Result<Self> {
        let mut home = fs::DirBuilder::new();
        home.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut home, 0o700);
        home.create(&paths.squire_home)?;
        // The unified database also contains installation credentials. Restrict
        // access for both fresh and existing homes before opening SQLite.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&paths.squire_home, fs::Permissions::from_mode(0o700))?;
        }
        let home_lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(paths.squire_home.join("store.lock"))?;
        match home_lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(HomeInUse.into()),
            Err(fs::TryLockError::Error(error)) => {
                return Err(anyhow::Error::new(error).context("locking the Squire home directory"));
            }
        }
        let path = paths.db();
        // Sidecars inherit the database's mode; repair existing ones first.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            for (file, create) in [
                (path.clone(), true),
                (paths.squire_home.join("squire.db-wal"), false),
                (paths.squire_home.join("squire.db-shm"), false),
            ] {
                match fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(create)
                    .truncate(false)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&file)
                {
                    Ok(file) => file.set_permissions(fs::Permissions::from_mode(0o600))?,
                    Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| format!("securing {}", file.display()))
                    }
                }
            }
        }
        let mut db =
            Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
        configure(&db)?;
        schema::setup(&mut db)?;
        // A layout migration that cannot finish (for example, a legacy
        // browser process whose identity cannot be verified) must not keep
        // Squire from starting. It is retried by the browser before first use.
        if let Err(error) = migrate_filesystem_layout(&db, &paths.squire_home) {
            tracing::warn!("Filesystem layout migration deferred: {error:#}");
        }

        let manager = SqliteConnectionManager::file(&path).with_init(|db| {
            configure(db)?;
            db.execute_batch("PRAGMA query_only = ON;")
        });
        let readers = Pool::builder()
            .max_size(3)
            .min_idle(Some(1))
            .idle_timeout(Some(std::time::Duration::from_secs(60)))
            .build(manager)?;
        let writer = Arc::new(Mutex::new(db));
        let (change_notify, _) = tokio::sync::broadcast::channel(128);
        let secrets = secrets::Secrets::new(writer.clone(), readers.clone());
        Ok(Self {
            writer,
            change_notify,
            _home_lock: home_lock,
            readers,
            blobs: blobs::BlobStore::new(paths.blobs_dir(), paths.attachments_dir()),
            secrets,
            chatgpt_auth_path: paths.squire_home.join("auth").join("chatgpt.json"),
        })
    }

    pub async fn maintain(&self, retention_days: i64) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        self.write(move |db| {
            changes::prune(db, now)?;
            connections::prune_payloads(db, now, retention_days)?;
            db.execute_batch("PRAGMA optimize; PRAGMA shrink_memory;")?;
            Ok(())
        })
        .await?;
        let _ = self
            .read(|db| {
                let _ = db.execute_batch("PRAGMA shrink_memory;");
                Ok(())
            })
            .await;
        self.blobs.sweep(self, now).await?;
        Ok(())
    }

    /// Best-effort WAL checkpoint on clean shutdown so Windows does not leave
    /// a large uncheckpointed `-wal` file behind.
    pub async fn checkpoint_wal(&self) {
        let writer = self.writer.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(db) = writer.lock() {
                let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            }
        })
        .await;
    }

    /// Synchronous domain operations run on the shared writer mutex.
    /// On Tokio workers, `block_in_place` lets the runtime schedule other work.
    pub fn write_blocking<T, F>(&self, write: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    {
        let writer = self.writer.clone();
        let notify = self.change_notify.clone();
        let run = move || {
            let mut db = writer
                .lock()
                .map_err(|_| anyhow::anyhow!("sqlite writer poisoned"))?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = write(&tx)?;
            tx.commit()?;
            let _ = notify.send(());
            Ok(value)
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(run)
            }
            _ => run(),
        }
    }

    pub fn read_blocking<T, F>(&self, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        // Readers are checked out per call; the writer mutex is never held here.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                let pool = self.readers.clone();
                tokio::task::block_in_place(move || {
                    let db = pool.get()?;
                    read(&db)
                })
            }
            _ => {
                let db = self.readers.get()?;
                read(&db)
            }
        }
    }

    /// The write closure runs in one transaction on the shared writer mutex,
    /// executed on the blocking pool. Dropping an uncommitted transaction
    /// automatically rolls it back.
    pub async fn write<T, F>(&self, write: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    {
        let writer = self.writer.clone();
        let notify = self.change_notify.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = writer
                .lock()
                .map_err(|_| anyhow::anyhow!("sqlite writer poisoned"))?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = write(&tx)?;
            tx.commit()?;
            let _ = notify.send(());
            Ok(value)
        })
        .await
        .context("SQLite write task failed")?
    }

    /// Read-only work executes in Tokio's blocking pool, checking out a
    /// separate SQLite connection without waiting for the writer.
    pub async fn read<T, F>(&self, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let pool = self.readers.clone();
        tokio::task::spawn_blocking(move || {
            let db = pool.get()?;
            read(&db)
        })
        .await
        .context("SQLite read task failed")?
    }
}

impl Store {
    /// Runs the filesystem layout migration if it has not completed yet.
    /// The browser calls this before first use, so a migration deferred at
    /// startup disables only the browser until it succeeds.
    pub fn ensure_filesystem_layout(&self, squire_home: &std::path::Path) -> Result<()> {
        let home = squire_home.to_path_buf();
        self.write_blocking(move |db| migrate_filesystem_layout(db, &home))
    }
}

/// Layout migrations run once while the process holds store.lock. Record
/// completion only after filesystem work succeeds; interrupted upgrades retry.
fn migrate_filesystem_layout(db: &Connection, squire_home: &std::path::Path) -> Result<()> {
    let version: Option<String> = db
        .query_row(
            "SELECT value FROM meta WHERE key='fs_layout_version'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if version.as_deref() == Some("1") {
        return Ok(());
    }
    crate::browser::sweep_legacy_runtime_files(squire_home).map_err(anyhow::Error::msg)?;
    crate::browser::migrate_browser_profiles(squire_home).map_err(anyhow::Error::msg)?;
    db.execute(
        "INSERT INTO meta(key,value) VALUES ('fs_layout_version','1') \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [],
    )?;
    Ok(())
}

fn configure(db: &Connection) -> rusqlite::Result<()> {
    let low_ram = crate::util::low_ram_host();
    let cache_kb: i64 = if low_ram { -4000 } else { -8000 };
    // Avoid SQLite mmap on Windows (can contend with file locks and pin working
    // set pages on 4 GB machines); keep a modest cap on Unix.
    let mmap_bytes: i64 = if cfg!(windows) {
        0
    } else if low_ram {
        33_554_432
    } else {
        134_217_728
    };
    db.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = FILE;
         PRAGMA cache_size = {cache_kb};
         PRAGMA mmap_size = {mmap_bytes};
         PRAGMA journal_size_limit = 67108864;"
    ))
}
