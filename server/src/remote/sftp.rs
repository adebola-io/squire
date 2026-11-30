//! SFTP v3 over an SSH subsystem channel, served in-process so it behaves the
//! same whether or not OpenSSH's sftp-server is installed.
use russh_sftp::{
    protocol::{
        Attrs, Data, File as Entry, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode,
    },
    server::{self, Handler},
};
use std::{
    collections::HashMap,
    fs::FileTimes,
    io,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::OwnedSemaphorePermit,
};
use uuid::Uuid;

enum Opened {
    File(File),
    Directory(fs::ReadDir),
}

struct Files {
    home: PathBuf,
    handles: HashMap<String, Opened>,
    /// Counts against the SSH connection's channel limit until the subsystem ends.
    _slot: OwnedSemaphorePermit,
}

impl Files {
    /// Relative paths and `~` resolve against the account's home, as with OpenSSH.
    fn path(&self, raw: &str) -> PathBuf {
        match raw {
            "~" => self.home.clone(),
            _ => self.home.join(raw.strip_prefix("~/").unwrap_or(raw)),
        }
    }

    fn insert(&mut self, id: u32, opened: Opened) -> Handle {
        let handle = Uuid::new_v4().to_string();
        self.handles.insert(handle.clone(), opened);
        Handle { id, handle }
    }

    fn file(&self, handle: &str) -> Result<&File, StatusCode> {
        match self.handles.get(handle) {
            Some(Opened::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure),
        }
    }

    fn file_mut(&mut self, handle: &str) -> Result<&mut File, StatusCode> {
        match self.handles.get_mut(handle) {
            Some(Opened::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure),
        }
    }
}

fn attrs_reply(id: u32, meta: std::fs::Metadata) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes::from(&meta),
    }
}

fn single_name(id: u32, path: PathBuf) -> Name {
    Name {
        id,
        files: vec![Entry::dummy(path.to_string_lossy())],
    }
}

fn permissions_from(mode: u32) -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(mode & 0o7777)
}

async fn apply_times(file: std::fs::File, times: FileTimes) -> Result<(), StatusCode> {
    tokio::task::spawn_blocking(move || file.set_times(times))
        .await
        .map_err(|_| StatusCode::Failure)?
        .map_err(error)
}

fn error(err: io::Error) -> StatusCode {
    match err.kind() {
        io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

/// The times a client asked to set, if any. OpenSSH clients send them to
/// preserve timestamps (`scp -p`, `put -p`).
fn file_times(attrs: &FileAttributes) -> Option<FileTimes> {
    let at = |seconds: u32| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.into());
    let mut times = FileTimes::new();
    if let Some(atime) = attrs.atime {
        times = times.set_accessed(at(atime));
    }
    if let Some(mtime) = attrs.mtime {
        times = times.set_modified(at(mtime));
    }
    (attrs.atime.is_some() || attrs.mtime.is_some()).then_some(times)
}

impl Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let mut options = fs::OpenOptions::from(std::fs::OpenOptions::from(pflags));
        if let Some(mode) = attrs.permissions {
            options.mode(mode & 0o7777);
        }
        let file = options.open(self.path(&filename)).await.map_err(error)?;
        Ok(self.insert(id, Opened::File(file)))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusCode> {
        self.handles.remove(&handle).ok_or(StatusCode::Failure)?;
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let file = self.file_mut(&handle)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(error)?;
        let mut bytes = vec![0u8; len.min(256 * 1024) as usize];
        let size = file.read(&mut bytes).await.map_err(error)?;
        if size == 0 {
            return Err(StatusCode::Eof);
        }
        bytes.truncate(size);
        Ok(Data { id, data: bytes })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let file = self.file_mut(&handle)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(error)?;
        file.write_all(&data).await.map_err(error)?;
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, raw: String) -> Result<Attrs, StatusCode> {
        Ok(attrs_reply(
            id,
            fs::metadata(self.path(&raw)).await.map_err(error)?,
        ))
    }

    async fn lstat(&mut self, id: u32, raw: String) -> Result<Attrs, StatusCode> {
        Ok(attrs_reply(
            id,
            fs::symlink_metadata(self.path(&raw)).await.map_err(error)?,
        ))
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        Ok(attrs_reply(
            id,
            self.file(&handle)?.metadata().await.map_err(error)?,
        ))
    }

    async fn opendir(&mut self, id: u32, raw: String) -> Result<Handle, StatusCode> {
        let dir = fs::read_dir(self.path(&raw)).await.map_err(error)?;
        Ok(self.insert(id, Opened::Directory(dir)))
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
        let Some(Opened::Directory(dir)) = self.handles.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        let mut files = Vec::new();
        for _ in 0..64 {
            let Some(entry) = dir.next_entry().await.map_err(error)? else {
                break;
            };
            // A directory entry's metadata does not follow symlinks.
            let meta = entry.metadata().await.map_err(error)?;
            files.push(Entry::new(
                entry.file_name().to_string_lossy().into_owned(),
                FileAttributes::from(&meta),
            ));
        }
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files })
    }

    async fn realpath(&mut self, id: u32, raw: String) -> Result<Name, StatusCode> {
        Ok(single_name(
            id,
            fs::canonicalize(self.path(&raw)).await.map_err(error)?,
        ))
    }

    async fn readlink(&mut self, id: u32, raw: String) -> Result<Name, StatusCode> {
        Ok(single_name(
            id,
            fs::read_link(self.path(&raw)).await.map_err(error)?,
        ))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        raw: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let mut builder = fs::DirBuilder::new();
        if let Some(mode) = attrs.permissions {
            builder.mode(mode & 0o7777);
        }
        builder.create(self.path(&raw)).await.map_err(error)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, raw: String) -> Result<Status, StatusCode> {
        fs::remove_dir(self.path(&raw)).await.map_err(error)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, raw: String) -> Result<Status, StatusCode> {
        fs::remove_file(self.path(&raw)).await.map_err(error)?;
        Ok(ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, StatusCode> {
        fs::rename(self.path(&oldpath), self.path(&newpath))
            .await
            .map_err(error)?;
        Ok(ok(id))
    }

    async fn symlink(
        &mut self,
        id: u32,
        linkpath: String,
        targetpath: String,
    ) -> Result<Status, StatusCode> {
        // OpenSSH sends (target, link) on the wire despite the RFC argument order.
        fs::symlink(linkpath, self.path(&targetpath))
            .await
            .map_err(error)?;
        Ok(ok(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        raw: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let target = self.path(&raw);
        if let Some(size) = attrs.size {
            fs::OpenOptions::new()
                .write(true)
                .open(&target)
                .await
                .map_err(error)?
                .set_len(size)
                .await
                .map_err(error)?;
        }
        if let Some(times) = file_times(&attrs) {
            let file = fs::File::open(&target)
                .await
                .map_err(error)?
                .into_std()
                .await;
            apply_times(file, times).await?;
        }
        if let Some(permissions) = attrs.permissions {
            fs::set_permissions(&target, permissions_from(permissions))
                .await
                .map_err(error)?;
        }
        Ok(ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let file = self.file_mut(&handle)?;
        if let Some(size) = attrs.size {
            file.set_len(size).await.map_err(error)?;
        }
        if let Some(permissions) = attrs.permissions {
            file.set_permissions(permissions_from(permissions))
                .await
                .map_err(error)?;
        }
        if let Some(times) = file_times(&attrs) {
            let file = file.try_clone().await.map_err(error)?.into_std().await;
            apply_times(file, times).await?;
        }
        Ok(ok(id))
    }
}

/// Serves SFTP on `io` until the client closes it, on a task of its own.
pub async fn serve(
    io: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    home: PathBuf,
    slot: OwnedSemaphorePermit,
) {
    let files = Files {
        home,
        handles: HashMap::new(),
        _slot: slot,
    };
    server::run(io, files).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{MetadataExt, PermissionsExt},
        sync::Arc,
    };
    use tokio::sync::Semaphore;

    #[tokio::test]
    async fn sftp_keeps_directory_mode_and_sets_file_mode_and_times() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut files = Files {
            home: temp.path().to_owned(),
            handles: HashMap::new(),
            _slot: Arc::new(Semaphore::new(1)).try_acquire_owned()?,
        };
        files
            .mkdir(
                1,
                "private".to_owned(),
                FileAttributes {
                    permissions: Some(0o700),
                    ..Default::default()
                },
            )
            .await
            .map_err(|status| anyhow::anyhow!("mkdir failed: {status:?}"))?;
        let directory = temp.path().join("private");
        assert_eq!(
            std::fs::metadata(&directory)?.permissions().mode() & 0o777,
            0o700
        );
        fs::write(directory.join("file"), "data").await?;
        let timestamp = 1_700_000_000_u32;
        files
            .setstat(
                2,
                "~/private/file".to_owned(),
                FileAttributes {
                    permissions: Some(0o600),
                    atime: Some(timestamp),
                    mtime: Some(timestamp),
                    ..Default::default()
                },
            )
            .await
            .map_err(|status| anyhow::anyhow!("setstat failed: {status:?}"))?;
        let metadata = std::fs::metadata(directory.join("file"))?;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(metadata.mtime(), i64::from(timestamp));
        assert_eq!(metadata.atime(), i64::from(timestamp));
        Ok(())
    }
}
