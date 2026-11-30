use anyhow::{Context, Result};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsStr,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// A fieldless enum stored and serialized as fixed text, with the
/// `as_str`/`parse` pair that round-trips it through storage.
#[macro_export]
macro_rules! text_enum {
    ($(#[$meta:meta])* $vis:vis enum $name:ident {
        $($(#[$doc:meta])* $variant:ident = $text:literal,)+
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        $vis enum $name {
            $($(#[$doc])* #[serde(rename = $text)] $variant,)+
        }

        impl $name {
            /// Every stored text value, in declaration order.
            #[allow(dead_code)]
            pub const NAMES: &'static [&'static str] = &[$($text,)+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

/// Escapes text placed inside Squire-written markup (a routine's opening
/// message, a finished-jobs notice) so it cannot open or close a tag.
pub(crate) fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// [`escape_markup`] for an attribute value, which also stays on its line.
pub(crate) fn escape_attribute(text: &str) -> String {
    escape_markup(&text.replace('\n', " "))
}

/// Reverses [`escape_markup`].
pub(crate) fn unescape_markup(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

/// The unescaped value of `name="…"` in a markup tag's attribute text.
pub(crate) fn markup_attribute(tag: &str, name: &str) -> Option<String> {
    // The leading space keeps `title` from matching inside `subject_title`.
    let tag = format!(" {tag}");
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = tag[start..].find('"')? + start;
    Some(unescape_markup(&tag[start..end]))
}

/// The current time in Unix milliseconds, the unit every stored timestamp uses.
pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The API's RFC 3339 rendering of a stored Unix-millisecond timestamp.
pub(crate) fn format_timestamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .expect("valid stored timestamp")
        .to_rfc3339()
}

pub fn arg_str<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .get(name)
        .and_then(Value::as_str)
        .with_context(|| format!("Missing {name}"))
}

pub fn arg_usize(value: &Value, name: &str, default: usize) -> Result<usize> {
    match value.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|v| v as usize)
            .with_context(|| format!("{name} must be a non-negative integer")),
        Some(_) => anyhow::bail!("{name} must be a non-negative integer"),
    }
}

pub(crate) fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (slot, chunk) in out.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(out)
}

/// The program to start for `program`, searched for on `path` (or Squire's
/// own PATH). Windows only finds `.exe` files by itself, so a command
/// installed as a `.cmd` or `.bat` shim, like npm, npx, pnpm and yarn, is
/// resolved to its full path here, trying PATHEXT in order as the shell does.
/// A path, or a name with an extension, is started as given.
pub fn resolve_program(program: &OsStr, path: Option<&OsStr>) -> PathBuf {
    #[cfg(windows)]
    if let Some(found) = find_on_path(program, path) {
        return found;
    }
    #[cfg(not(windows))]
    let _ = path;
    PathBuf::from(program)
}

#[cfg(windows)]
fn find_on_path(program: &OsStr, path: Option<&OsStr>) -> Option<PathBuf> {
    let name = Path::new(program);
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let pathext: Vec<&str> = extensions
        .split(';')
        .filter(|extension| !extension.is_empty())
        .collect();
    let has_pathext = name.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        pathext
            .iter()
            .any(|known| known.trim_start_matches('.').eq_ignore_ascii_case(ext))
    });
    if has_pathext {
        return None;
    }
    // Explicit relative or absolute path without an executable extension (e.g.
    // `./bin/server` or `C:\venv\Scripts\pytest`): probe PATHEXT suffixes directly.
    if name.components().count() != 1 {
        if name.is_file() {
            return Some(name.to_path_buf());
        }
        return pathext
            .iter()
            .map(|extension| {
                let mut file = program.to_os_string();
                file.push(extension);
                PathBuf::from(file)
            })
            .find(|candidate| candidate.is_file());
    }
    let path = path
        .map(OsStr::to_os_string)
        .or_else(|| env::var_os("PATH"))?;
    env::split_paths(&path).find_map(|directory| {
        pathext
            .iter()
            .map(|extension| {
                let mut file = program.to_os_string();
                file.push(extension);
                directory.join(file)
            })
            .find(|candidate| candidate.is_file())
    })
}

/// Windows-aware path containment check: strips verbatim `\\?\` / `\\?\UNC\`
/// prefixes and compares components case-insensitively on Windows so long
/// paths (>260 chars) and drive/folder casing differences match canonical roots.
pub fn path_starts_with(path: &Path, base: &Path) -> bool {
    #[cfg(not(windows))]
    {
        path.starts_with(base)
    }
    #[cfg(windows)]
    {
        strip_prefix_windows(path, base).is_some()
    }
}

/// Strips `base` from `path` using Windows-aware (verbatim-stripping and
/// case-insensitive) comparison on Windows, and `Path::strip_prefix` on Unix.
pub fn strip_path_prefix(path: &Path, base: &Path) -> Option<PathBuf> {
    #[cfg(not(windows))]
    {
        path.strip_prefix(base).ok().map(Path::to_path_buf)
    }
    #[cfg(windows)]
    {
        strip_prefix_windows(path, base)
    }
}

#[cfg(windows)]
fn strip_prefix_windows(path: &Path, base: &Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};

    fn eq_prefix(a: Prefix<'_>, b: Prefix<'_>) -> bool {
        match (a, b) {
            (
                Prefix::Disk(x) | Prefix::VerbatimDisk(x),
                Prefix::Disk(y) | Prefix::VerbatimDisk(y),
            ) => x.eq_ignore_ascii_case(&y),
            (
                Prefix::UNC(s1, sh1) | Prefix::VerbatimUNC(s1, sh1),
                Prefix::UNC(s2, sh2) | Prefix::VerbatimUNC(s2, sh2),
            ) => {
                s1.to_string_lossy()
                    .eq_ignore_ascii_case(&s2.to_string_lossy())
                    && sh1
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&sh2.to_string_lossy())
            }
            _ => a == b,
        }
    }

    fn eq_component(a: &Component<'_>, b: &Component<'_>) -> bool {
        match (a, b) {
            (Component::Prefix(pa), Component::Prefix(pb)) => eq_prefix(pa.kind(), pb.kind()),
            (Component::Normal(na), Component::Normal(nb)) => {
                na.to_string_lossy().to_lowercase() == nb.to_string_lossy().to_lowercase()
            }
            _ => a == b,
        }
    }

    let mut path_iter = path.components();
    for base_comp in base.components() {
        let path_comp = path_iter.next()?;
        if !eq_component(&path_comp, &base_comp) {
            return None;
        }
    }
    Some(path_iter.as_path().to_path_buf())
}

/// Retries a filesystem operation briefly when Windows Defender or an antivirus
/// scanner holds a transient sharing/access lock (`ERROR_ACCESS_DENIED` = 5,
/// `ERROR_SHARING_VIOLATION` = 32, `ERROR_LOCK_VIOLATION` = 33).
pub fn windows_retry_io<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    #[cfg(not(windows))]
    {
        op()
    }
    #[cfg(windows)]
    {
        const DELAYS_MS: [u64; 7] = [25, 50, 75, 100, 150, 200, 250];
        let mut attempt = 0usize;
        loop {
            match op() {
                Ok(value) => return Ok(value),
                Err(error) if attempt < DELAYS_MS.len() && is_transient_windows_lock(&error) => {
                    std::thread::sleep(std::time::Duration::from_millis(DELAYS_MS[attempt]));
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(windows)]
fn is_transient_windows_lock(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

pub fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    windows_retry_io(|| fs::rename(from, to))
}

pub fn remove_dir_all_with_retry(path: &Path) -> std::io::Result<()> {
    windows_retry_io(|| fs::remove_dir_all(path))
}

/// Where Termux installs its packages: `$PREFIX`, which Termux sets in every
/// session, or its fixed location when Squire runs without it (a service).
#[cfg(any(target_os = "android", test))]
pub fn termux_prefix() -> PathBuf {
    env::var_os("PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/data/com.termux/files/usr"))
}

/// Starts a console program without a console window of its own, which
/// Windows opens for it whenever Squire itself runs without one.
pub fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Whether this machine has <= 8 GiB of physical RAM (or `SQUIRE_LOW_RAM=1` is
/// set). Used to choose leaner browser, Wasmtime, and SQLite memory profiles so
/// 4–8 GB Windows devices stay responsive without pagefile thrashing.
pub fn low_ram_host() -> bool {
    static LOW_RAM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOW_RAM.get_or_init(|| {
        if let Ok(flag) = env::var("SQUIRE_LOW_RAM") {
            let trimmed = flag.trim();
            if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
                return true;
            }
            if trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
                return false;
            }
        }
        use sysinfo::{MemoryRefreshKind, RefreshKind, System};
        let sys = System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        let total = sys.total_memory();
        total > 0 && total <= 8 * 1024 * 1024 * 1024
    })
}

pub fn home_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .context("Could not determine the home directory")
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .context("Could not determine the home directory")
    }
}

pub fn write_json(path: PathBuf, value: impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing parent")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temp, &value)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    // `tempfile::NamedTempFile::persist` already replaces existing files via
    // `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)` on Windows. Never delete
    // the destination before retrying—on Windows a failure is typically a
    // transient antivirus/Defender scan lock, and deleting `path` first risks
    // losing the existing file if the retry also fails.
    #[cfg(windows)]
    {
        const DELAYS_MS: [u64; 7] = [25, 50, 75, 100, 150, 200, 250];
        let mut attempt = 0usize;
        let mut pending = temp;
        loop {
            match pending.persist(&path) {
                Ok(_) => break,
                Err(err) if attempt < DELAYS_MS.len() && is_transient_windows_lock(&err.error) => {
                    pending = err.file;
                    std::thread::sleep(std::time::Duration::from_millis(DELAYS_MS[attempt]));
                    attempt += 1;
                }
                Err(err) => {
                    return Err(anyhow::anyhow!("persist {}: {}", path.display(), err.error));
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        temp.persist(&path)
            .map_err(|err| anyhow::anyhow!("persist {}: {}", path.display(), err.error))?;
    }
    // Best-effort directory sync so the rename survives a crash.
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Escapes the five characters that are unsafe in HTML text and quoted
/// attribute values, so server-rendered pages can embed dynamic strings.
pub fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

pub fn json_error(status: StatusCode, error: impl ToString) -> Response {
    (status, Json(json!({ "error": error.to_string() }))).into_response()
}

/// Windows rejects DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`9`,
/// `LPT1`-`9`) regardless of case or file extension.
pub fn is_windows_reserved_device_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    if matches!(
        base.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
    ) {
        return true;
    }
    let bytes = base.as_bytes();
    bytes.len() == 4
        && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
        && matches!(bytes[3], b'1'..=b'9')
}

/// Resolves the current Windows user's SID string (e.g. `S-1-5-21-...`),
/// which works reliably for Local, Domain, Microsoft Account, and Entra ID
/// accounts where `USERDOMAIN\USERNAME` can fail in Task Scheduler or `icacls`.
#[cfg(windows)]
pub fn current_user_sid() -> Result<String> {
    use windows::core::PWSTR;
    use windows::Win32::{
        Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenUser, TOKEN_QUERY,
            TOKEN_USER,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .context("OpenProcessToken failed")?;
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            anyhow::bail!("GetTokenInformation(TokenUser) returned zero length");
        }
        let mut buffer = vec![0u8; needed as usize];
        let info_res = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        info_res.context("GetTokenInformation(TokenUser) failed")?;
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut wide = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut wide)
            .context("ConvertSidToStringSidW failed")?;
        let sid = wide.to_string();
        let _ = LocalFree(Some(HLOCAL(wide.0.cast())));
        sid.context("invalid UTF-16 in Windows user SID")
    }
}

/// Creates a credential directory and tightens permissions even when it
/// exists. On Windows that takes a separate `icacls` run, so it happens only
/// when the directory is created.
pub fn create_private_dir(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        anyhow::bail!(
            "private data directory cannot be a symlink: {}",
            path.display()
        );
    }
    #[cfg(windows)]
    let existed = path.is_dir();
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    if !existed {
        // Prefer `*<SID>` so `icacls` works for Microsoft Account and Entra ID
        // profiles; fall back to `USERDOMAIN\USERNAME` if SID lookup fails.
        let principal =
            current_user_sid()
                .map(|sid| format!("*{sid}"))
                .or_else(|_| -> Result<String> {
                    Ok(format!(
                        "{}\\{}",
                        env::var("USERDOMAIN")?,
                        env::var("USERNAME")?
                    ))
                })?;
        let icacls = env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("icacls.exe"))
            .filter(|candidate| candidate.is_file())
            .unwrap_or_else(|| PathBuf::from("icacls.exe"));
        let mut command = std::process::Command::new(icacls);
        hide_console(&mut command);
        let output = command
            .arg(path)
            .args([
                "/inheritance:r",
                "/grant:r",
                &format!("{principal}:(OI)(CI)F"),
            ])
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "failed to restrict data directory permissions: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Enforce a response size limit while streaming chunks, even when
/// `Content-Length` is missing (chunked or gzip-compressed responses).
pub(crate) async fn limited_bytes(
    mut response: reqwest::Response,
    limit: usize,
    error: &str,
) -> Result<Vec<u8>> {
    anyhow::ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "{error}"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(bytes.len() + chunk.len() <= limit, "{error}");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Levenshtein edit distance for ranking closest valid options .
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// Candidates closest to `needle`, for validation errors that name valid options.
pub(crate) fn rank_closest<'a>(
    needle: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Vec<&'a str> {
    let lower = needle.to_lowercase();
    let mut scored: Vec<(&'a str, usize, usize)> = candidates
        .into_iter()
        .map(|cand| {
            let cl = cand.to_lowercase();
            let substr_bonus = usize::from(!(cl.contains(&lower) || lower.contains(&cl)));
            (cand, substr_bonus, edit_distance(&lower, &cl))
        })
        .collect();
    scored.sort_by_key(|(cand, bonus, dist)| (*bonus, *dist, *cand));
    scored.into_iter().map(|(cand, _, _)| cand).collect()
}

pub(crate) fn format_choices(ranked: &[&str]) -> String {
    if ranked.is_empty() {
        "(none available)".into()
    } else {
        ranked
            .iter()
            .take(8)
            .map(|c| format!("`{c}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}
