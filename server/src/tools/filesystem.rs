use super::gitignore;
use crate::{roots, state::AppState, util};
use anyhow::{bail, Context, Result};
use ignore::WalkBuilder;
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

/// Upper bound on entries scanned for "did you mean" suggestions, so a typo
/// never costs a walk of an entire large root.
const SUGGESTION_SCAN_LIMIT: usize = 20_000;
/// Cap bytes scanned to reach late line ranges in very large files.
const READ_RANGE_SCAN_LIMIT: u64 = 32 * 1024 * 1024;

fn checked_path(state: &AppState, target: &str, readable: bool) -> Result<PathBuf> {
    let path = if readable {
        roots::resolve_readable(state, target)?
    } else {
        roots::resolve_safe(state, target)?
    };
    assert_not_git_ignored_kind(&path, path.is_dir())?;
    Ok(path)
}

pub(crate) fn visible_existing_path(state: &AppState, target: &str) -> Result<PathBuf> {
    existing_path(state, target, false)
}

fn existing_path(state: &AppState, target: &str, readable: bool) -> Result<PathBuf> {
    let path = checked_path(state, target, readable)?;
    if !path.exists() {
        let raw_attachments = state.config.storage.attachments_dir();
        let attachments = dunce::canonicalize(&raw_attachments).unwrap_or(raw_attachments);
        if util::path_starts_with(&path, &attachments) {
            bail!("Path does not exist");
        }
        let name = path.file_name();
        let mut suggestions = Vec::new();
        let roots = roots::enabled(state)?;
        let root = roots
            .visible()
            .iter()
            .find(|root| util::path_starts_with(&path, root))
            .context("Path escapes the allowed root directories")?;
        let start_dir = path
            .parent()
            .map(nearest_existing_parent)
            .filter(|dir| dir.is_dir() && util::path_starts_with(dir, root))
            .unwrap_or(root);
        let mut scanned = 0usize;
        let mut previous: Option<PathBuf> = None;
        let mut current = Some(start_dir.to_path_buf());
        while let Some(dir) = current {
            if suggestions.len() >= 3 || scanned >= SUGGESTION_SCAN_LIMIT {
                break;
            }
            let mut builder = non_grep_walk_builder(&dir);
            if let Some(skip_dir) = previous.clone() {
                builder.filter_entry(move |entry| {
                    entry.file_name() != ".git" && entry.path() != skip_dir
                });
            }
            for entry in builder.build() {
                if scanned >= SUGGESTION_SCAN_LIMIT {
                    break;
                }
                scanned += 1;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        tracing::debug!("suggestion scan skipped entry: {error}");
                        continue;
                    }
                };
                if Some(entry.file_name()) == name {
                    let candidate = entry.into_path();
                    if !suggestions.contains(&candidate) {
                        suggestions.push(candidate);
                        if suggestions.len() == 3 {
                            break;
                        }
                    }
                }
            }
            if dir == *root {
                break;
            }
            current = dir
                .parent()
                .filter(|parent| util::path_starts_with(parent, root))
                .map(Path::to_path_buf);
            previous = Some(dir);
        }
        if !suggestions.is_empty() {
            bail!(
                "Path does not exist. Did you mean one of these? {}",
                suggestions
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        bail!("Path does not exist");
    }
    Ok(path)
}

pub(crate) fn visible_file_path(state: &AppState, target: &str) -> Result<PathBuf> {
    let path = existing_path(state, target, true)?;
    anyhow::ensure!(path.is_file(), "Not a file");
    Ok(path)
}

pub(crate) fn visible_directory_path(state: &AppState, target: &str) -> Result<PathBuf> {
    let path = existing_path(state, target, true)?;
    anyhow::ensure!(path.is_dir(), "Not a directory");
    Ok(path)
}

struct ReadFileOutput {
    content: String,
    total_lines: Option<usize>,
}

fn parse_line_bound(args: &Value, key: &str) -> Result<Option<usize>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(Some(
            n.as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .filter(|v| *v >= 1)
                .with_context(|| format!("{key} must be an integer >= 1"))?,
        )),
        Some(_) => bail!("{key} must be an integer >= 1"),
    }
}

fn read_file(state: &AppState, args: &Value) -> Result<ReadFileOutput> {
    let path = visible_file_path(state, util::arg_str(args, "path")?)?;
    // Parse once; reject wrong types instead of silently falling back.
    let start = parse_line_bound(args, "start")?;
    let end = parse_line_bound(args, "end")?;
    if start.zip(end).is_some_and(|(start, end)| end < start) {
        bail!("end must be greater than or equal to start");
    }
    let has_range = start.is_some() || end.is_some();
    let file = fs::File::open(&path)?;
    let len = file.metadata()?.len();
    let limit = if has_range {
        max_file_size(state)
    } else {
        max_read_file_size(state)
    };
    read_text_lines_bounded(
        file,
        len,
        limit,
        start.unwrap_or(1),
        end,
        has_range,
        READ_RANGE_SCAN_LIMIT,
    )
}

/// Locate requested lines and prefix each with its 1-indexed line number without
/// keeping preceding lines in memory. When the file fits within `scan_limit`,
/// remaining newlines are counted in a fixed buffer so `total_lines` is exact.
fn read_text_lines_bounded(
    file: fs::File,
    len: u64,
    limit: usize,
    start: usize,
    end: Option<usize>,
    has_range: bool,
    scan_limit: u64,
) -> Result<ReadFileOutput> {
    let mut reader = BufReader::new(file.take(scan_limit));
    let mut selected = Vec::new();
    let mut line = Vec::new();
    let mut line_number = 1usize;
    let mut lines_seen = 0usize;
    let mut scanned = 0u64;
    let mut complete = false;
    let mut output_capped = false;
    let mut stopped_at_line_end = true;

    loop {
        line.clear();
        let count = reader.read_until(b'\n', &mut line)?;
        if count == 0 {
            // EOF from Take may mean the scan cap, not the source file's EOF.
            complete = scanned >= len;
            break;
        }
        scanned += count as u64;
        lines_seen = line_number;
        let last_requested = end == Some(line_number);
        let line_complete = line.ends_with(b"\n") || scanned == len;
        if line_number >= start {
            let prefix = format!("{line_number}\t");
            let slice = if last_requested {
                line.strip_suffix(b"\r\n")
                    .or_else(|| line.strip_suffix(b"\n"))
                    .unwrap_or(&line[..])
            } else {
                &line[..]
            };
            let remaining = limit.saturating_sub(selected.len());
            if prefix.len() + slice.len() > remaining {
                if remaining > prefix.len() {
                    selected.extend_from_slice(prefix.as_bytes());
                    selected.extend_from_slice(&slice[..remaining - prefix.len()]);
                }
                output_capped = true;
                stopped_at_line_end = line.ends_with(b"\n");
                break;
            }
            selected.extend_from_slice(prefix.as_bytes());
            selected.extend_from_slice(slice);
        }
        if last_requested {
            complete = line_complete;
            stopped_at_line_end = line.ends_with(b"\n");
            break;
        }
        line_number += 1;
    }

    let total_lines = if len <= scan_limit {
        if scanned >= len {
            Some(lines_seen)
        } else if stopped_at_line_end {
            Some(lines_seen + count_remaining_lines(&mut reader)?)
        } else {
            Some(lines_seen)
        }
    } else {
        None
    };

    let truncated = output_capped || (!complete && scanned < len);
    let text = decode_read_text(&selected, truncated)?;
    let content = if truncated {
        let reason = if output_capped {
            if has_range {
                "file truncated at output limit; request a smaller range"
            } else {
                "file truncated; request a smaller range"
            }
        } else {
            "file truncated at scan limit; request a smaller range"
        };
        marked_read_prefix(&text, limit, reason)
    } else {
        text
    };
    Ok(ReadFileOutput {
        content,
        total_lines,
    })
}

fn count_remaining_lines(reader: &mut impl BufRead) -> std::io::Result<usize> {
    let mut count = 0usize;
    let mut last_byte = None;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        count += buf.iter().filter(|&&byte| byte == b'\n').count();
        last_byte = Some(buf[buf.len() - 1]);
        let len = buf.len();
        reader.consume(len);
    }
    if let Some(last) = last_byte {
        if last != b'\n' {
            count += 1;
        }
    }
    Ok(count)
}

fn decode_read_text(bytes: &[u8], truncated: bool) -> Result<String> {
    let valid_len = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) if truncated && error.error_len().is_none() => error.valid_up_to(),
        Err(error) => return Err(error.into()),
    };
    Ok(String::from_utf8(bytes[..valid_len].to_vec())?)
}

/// Keep the truncation marker *inside* the output limit and on a UTF-8 boundary.
fn marked_read_prefix(text: &str, limit: usize, reason: &str) -> String {
    let detailed = format!("\n[{reason}]");
    let marker = if detailed.len() <= limit {
        detailed.as_str()
    } else if limit >= "\n[file truncated]".len() {
        "\n[file truncated]"
    } else {
        "\n[truncated]"
    };
    if marker.len() >= limit {
        return utf8_read_prefix(marker, limit).to_owned();
    }
    format!("{}{marker}", utf8_read_prefix(text, limit - marker.len()))
}

fn utf8_read_prefix(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(crate) fn read_files(state: &AppState, args: Value) -> Result<Value> {
    let values = non_empty_array(&args, "files")?;
    let mut files = Vec::with_capacity(values.len());
    let mut errors = Vec::new();

    for file in values {
        let result = validate_object_fields(file, &["path", "start", "end"], "file")
            .and_then(|()| read_file(state, file));
        match result {
            Ok(output) => {
                let mut value = Map::new();
                for field in ["path", "start", "end"] {
                    if let Some(field_value) = file.get(field) {
                        value.insert(field.into(), field_value.clone());
                    }
                }
                if let Some(total_lines) = output.total_lines {
                    value.insert("total_lines".into(), json!(total_lines));
                }
                value.insert("content".into(), Value::String(output.content));
                files.push(Value::Object(value));
            }
            Err(error) => errors.push(json!({
                "path": file.get("path"),
                "message": error.to_string(),
            })),
        }
    }

    Ok(json!({ "files": files, "errors": errors }))
}

pub(crate) fn edit_files(state: &AppState, args: Value) -> Result<Value> {
    let edits = non_empty_array(&args, "edits")?;
    let mut requests = Vec::with_capacity(edits.len());

    for edit in edits {
        validate_object_fields(edit, &["path", "find", "replace"], "edit")?;
        let path = visible_existing_file_for_mutation(state, required_str(edit, "path")?)?;
        let find = required_str(edit, "find")?;
        if find.is_empty() {
            bail!("find must not be empty");
        }
        requests.push(EditFileRequest {
            path,
            find,
            replace: required_str(edit, "replace")?,
        });
    }

    let mut files = Vec::<EditedFile>::new();
    let mut file_indexes = HashMap::<&Path, usize>::new();
    for request in &requests {
        if file_indexes.contains_key(request.path.as_path()) {
            continue;
        }
        let mut file = fs::File::open(&request.path)?;
        let len = file.metadata()?.len();
        if len as usize > max_file_size(state) {
            bail!("File too large");
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.read_to_end(&mut bytes)?;
        if is_binary(&bytes) {
            bail!("Binary files are not supported");
        }
        file_indexes.insert(&request.path, files.len());
        files.push(EditedFile {
            path: &request.path,
            content: String::from_utf8(bytes).context("Invalid UTF-8")?,
        });
    }

    for request in &requests {
        let file = &mut files[file_indexes[request.path.as_path()]];
        if replace_unique(
            &mut file.content,
            &request.path,
            request.find,
            request.replace,
        )? {
            continue;
        }
        // Git for Windows checks files out with CRLF by default, while models
        // emit LF in JSON. If an exact match misses on a CRLF file, retry with
        // CRLF-normalized `find` and preserve the file's CRLF endings in `replace`.
        if file.content.contains("\r\n")
            && !request.find.contains("\r\n")
            && request.find.contains('\n')
        {
            let crlf_find = request.find.replace('\n', "\r\n");
            let crlf_replace = request.replace.replace("\r\n", "\n").replace('\n', "\r\n");
            if replace_unique(&mut file.content, &request.path, &crlf_find, &crlf_replace)? {
                continue;
            }
        }
        bail!(
            "{}",
            text_not_found_message(&request.path, &file.content, request.find)
        );
    }

    for file in &files {
        if file.content.len() > max_file_size(state) {
            bail!("Updated file would be too large");
        }
    }
    for file in &files {
        fs::write(file.path, &file.content)?;
    }

    Ok(json!({
        "files": files.len(),
        "replacements": requests.len(),
    }))
}

/// Recover two unambiguous shapes emitted by some models while keeping
/// multi-file writes strict: a flat {path, content}, or a single file whose
/// path was placed alongside `files` instead of inside it.
fn normalize_write_files_args(mut args: Value) -> Value {
    let Some(object) = args.as_object_mut() else {
        return args;
    };

    if !object.contains_key("files") {
        if let (Some(path), Some(content)) = (
            object.get("path").and_then(Value::as_str),
            object.get("content").and_then(Value::as_str),
        ) {
            let files = json!([{ "path": path, "content": content }]);
            object.remove("path");
            object.remove("content");
            object.insert("files".into(), files);
        }
    } else if let Some(path) = object
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        let mut moved = false;
        if let Some(files) = object.get_mut("files").and_then(Value::as_array_mut) {
            if files.len() == 1 {
                if let Some(file) = files[0].as_object_mut() {
                    if !file.contains_key("path") {
                        file.insert("path".into(), Value::String(path));
                        moved = true;
                    }
                }
            }
        }
        if moved {
            object.remove("path");
        }
    }

    args
}

pub(crate) fn write_files(state: &AppState, args: Value) -> Result<Value> {
    let args = normalize_write_files_args(args);
    let files = non_empty_array(&args, "files")?;
    let mut writes = Vec::with_capacity(files.len());

    for file in files {
        validate_object_fields(file, &["path", "content"], "file")?;
        let path = visible_write_path(state, required_str(file, "path")?)?;
        if path.is_dir() {
            bail!("Path is a directory");
        }
        let content = required_str(file, "content")?;
        if content.len() > max_file_size(state) {
            bail!("File content would be too large");
        }
        writes.push((path, content));
    }

    for (path, _) in &writes {
        fs::create_dir_all(path.parent().context("Missing parent")?)?;
    }
    for (path, content) in &writes {
        fs::write(path, content)?;
    }

    Ok(json!({ "files": writes.len() }))
}

fn replace_unique(content: &mut String, path: &Path, find: &str, replace: &str) -> Result<bool> {
    let mut matches = content.match_indices(find).map(|(index, _)| index);
    let Some(index) = matches.next() else {
        return Ok(false);
    };
    let others = matches.count();
    anyhow::ensure!(
        others == 0,
        "Text is ambiguous in {}: found {} matches",
        path.display(),
        others + 1
    );
    content.replace_range(index..index + find.len(), replace);
    Ok(true)
}

/// Prepares every path, ensures they are disjoint, then trashes them in order.
/// A failure partway through leaves the earlier paths changed, and the error says how many.
pub(crate) fn delete(state: &AppState, args: Value) -> Result<Value> {
    let values = non_empty_array(&args, "paths")?;
    let mut paths = Vec::with_capacity(values.len());
    let mut seen = HashSet::with_capacity(values.len());
    for value in values {
        // Do not follow a symlink/junction on the final component: deleting
        // a link must remove the link itself, never trash its target.
        let path = roots::resolve_safe_no_follow(state, value.as_str().context("Missing path")?)?;
        let meta =
            fs::symlink_metadata(&path).map_err(|_| anyhow::anyhow!("Path does not exist"))?;
        assert_not_git_ignored_kind(&path, meta.file_type().is_dir())?;
        anyhow::ensure!(seen.insert(path.clone()), "Duplicate path");
        paths.push(path);
    }
    for outer in &paths {
        if let Some(inner) = paths.iter().find(|p| *p != outer && p.starts_with(outer)) {
            bail!(
                "{} is inside {}; list only {}",
                inner.display(),
                outer.display(),
                outer.display()
            );
        }
    }
    for (done, path) in paths.iter().enumerate() {
        move_to_trash(path).with_context(|| {
            format!(
                "{}: {done} of {} paths were already done",
                path.display(),
                paths.len()
            )
        })?;
    }
    Ok(json!({ "files": paths.len() }))
}

/// Moves `path` to the system trash, the Recycle Bin on Windows, so a deletion can be undone.
/// A path that cannot be trashed is an error rather than a permanent deletion.
#[cfg(not(target_os = "android"))]
fn move_to_trash(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // `trash` initializes STA COM (`COINIT_APARTMENTTHREADED`) in a thread-local
        // and panics if another caller already initialized MTA COM on the same Tokio
        // blocking worker thread. Run on a fresh dedicated thread to isolate STA COM.
        let owned = path.to_path_buf();
        return std::thread::spawn(move || {
            trash::TrashContext::default()
                .delete(&owned)
                .with_context(|| format!("Could not move {} to the trash", owned.display()))
        })
        .join()
        .map_err(|_| anyhow::anyhow!("Trash worker thread panicked"))?;
    }
    #[cfg(not(windows))]
    {
        #[allow(unused_mut)]
        let mut context = trash::TrashContext::default();
        #[cfg(target_os = "macos")]
        {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            // The default asks Finder to delete, which needs permission to control Finder.
            context.set_delete_method(DeleteMethod::NsFileManager);
        }
        context
            .delete(path)
            .with_context(|| format!("Could not move {} to the trash", path.display()))
    }
}

/// Android has no trash, so Termux deletes permanently.
#[cfg(target_os = "android")]
fn move_to_trash(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

struct EditFileRequest<'a> {
    path: PathBuf,
    find: &'a str,
    replace: &'a str,
}

struct EditedFile<'a> {
    path: &'a Path,
    content: String,
}

fn visible_write_path(state: &AppState, target: &str) -> Result<PathBuf> {
    let path = checked_path(state, target, false)?;
    // resolve_safe already canonicalized the nearest existing ancestor and
    // rejected escapes; only ensure the ancestor is a directory.
    let parent = nearest_existing_parent(path.parent().context("Missing parent")?);
    anyhow::ensure!(parent.is_dir(), "Parent is not a directory");
    Ok(path)
}

fn visible_existing_file_for_mutation(state: &AppState, target: &str) -> Result<PathBuf> {
    let path = checked_path(state, target, false)?;
    anyhow::ensure!(path.exists(), "Path does not exist");
    anyhow::ensure!(path.is_file(), "Not a file");
    Ok(path)
}

fn non_empty_array<'a>(args: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    let values = args
        .get(key)
        .and_then(Value::as_array)
        .with_context(|| format!("Missing {key}"))?;
    if values.is_empty() {
        bail!("Missing {key}");
    }
    Ok(values)
}

fn required_str<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("Missing {key}"))
}

fn validate_object_fields(value: &Value, allowed: &[&str], label: &str) -> Result<()> {
    let object = value.as_object().context("Invalid item")?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        bail!("Unknown {label} field: {key}");
    }
    Ok(())
}

struct TreeEntry {
    path: PathBuf,
    is_dir: bool,
    git_ignored: bool,
}

pub(crate) fn file_tree(state: &AppState, args: Value) -> Result<Value> {
    let default_max = state
        .config
        .settings
        .limits
        .tree_max_results
        .get()
        .min(super::registry::TREE_MAX_RESULTS_MAX)
        .max(super::registry::TREE_MAX_RESULTS_MIN);
    let (path, max_depth, max_results) = super::args::FileTreeArgs::parse(args, default_max)?;
    let path = visible_directory_path(state, &path)?;
    let mut entries = walk_entries(&path, max_depth, max_results + 1)?;
    append_git_ignored_children(&path, &mut entries)?;
    let truncated = entries.len() > max_results;
    entries.truncate(max_results);
    Ok(json!({ "content": render_tree(&path, &entries, max_depth, truncated) }))
}

pub(crate) fn non_grep_walk_builder(root: impl AsRef<Path>) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    builder
}

/// Walk entries (including `root` itself) with their kind taken from the
/// walker rather than an extra `stat` per path.
fn walk_entries(root: &Path, max_depth: usize, limit: usize) -> Result<Vec<TreeEntry>> {
    let mut builder = non_grep_walk_builder(root);
    builder.max_depth(Some(max_depth));
    let mut entries = Vec::new();
    for entry in builder.build() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::debug!("file_tree skipped entry: {error}");
                continue;
            }
        };
        let is_dir = match entry.file_type() {
            Some(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => entry.path().is_dir(),
        };
        entries.push(TreeEntry {
            path: entry.into_path(),
            is_dir,
            git_ignored: false,
        });
        if entries.len() >= limit {
            break;
        }
    }
    Ok(entries)
}

/// Lists the direct children of `dir` that git ignores, which the walker
/// skips.
fn append_git_ignored_children(dir: &Path, entries: &mut Vec<TreeEntry>) -> Result<()> {
    let mut children = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        children.push((entry.path(), is_dir));
    }
    let ignored = gitignore::ignored_flags(
        dir,
        children
            .iter()
            .map(|(path, is_dir)| (path.as_path(), *is_dir)),
    )?;
    entries.extend(
        children
            .into_iter()
            .zip(ignored)
            .filter_map(|((path, is_dir), ignored)| {
                ignored.then_some(TreeEntry {
                    path,
                    is_dir,
                    git_ignored: true,
                })
            }),
    );
    Ok(())
}

struct TreeNode {
    name: String,
    is_dir: bool,
    truncated: bool,
    children: Vec<usize>,
}

/// Renders `entries` as an indented tree: directories first, then by name.
fn render_tree(root: &Path, entries: &[TreeEntry], max_depth: usize, truncated: bool) -> String {
    let mut nodes = vec![TreeNode {
        name: String::new(),
        is_dir: true,
        truncated: false,
        children: Vec::new(),
    }];
    let mut index = HashMap::<PathBuf, usize>::new();
    for entry in entries {
        let relative = entry.path.strip_prefix(root).unwrap_or(&entry.path);
        let depth_count = relative.components().count();
        let mut parent = 0;
        let mut current = PathBuf::new();
        for (depth, component) in relative.components().enumerate() {
            if depth > 0 && depth >= max_depth {
                break;
            }
            current.push(component);
            let node = match index.get(&current) {
                Some(&node) => node,
                None => {
                    let last = depth + 1 == depth_count;
                    let mut name = component.as_os_str().to_string_lossy().into_owned();
                    if last && entry.git_ignored {
                        name.push_str(" (git-ignored)");
                    }
                    nodes.push(TreeNode {
                        name,
                        is_dir: !last || entry.is_dir,
                        truncated: false,
                        children: Vec::new(),
                    });
                    let node = nodes.len() - 1;
                    nodes[parent].children.push(node);
                    index.insert(current.clone(), node);
                    node
                }
            };
            if nodes[node].is_dir && depth + 1 == max_depth {
                nodes[node].truncated = true;
            }
            parent = node;
        }
    }
    for node in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[node].children);
        children.sort_by(|&left, &right| {
            let (left, right) = (&nodes[left], &nodes[right]);
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.cmp(&right.name))
        });
        nodes[node].children = children;
    }

    let mut output = root.to_string_lossy().into_owned();
    render_children(&nodes, 0, &mut String::new(), &mut output);
    if truncated {
        output.push_str("\n... omitted 1");
    }
    output
}

fn render_children(nodes: &[TreeNode], node: usize, prefix: &mut String, output: &mut String) {
    let children = &nodes[node].children;
    for (position, &child) in children.iter().enumerate() {
        let last = position + 1 == children.len();
        let child = &nodes[child];
        output.push('\n');
        output.push_str(prefix);
        output.push_str(if last { "└── " } else { "├── " });
        output.push_str(&child.name);
        if child.is_dir {
            output.push('/');
        }
        if child.truncated {
            output.push_str(" ...");
        }
        let length = prefix.len();
        prefix.push_str(if last { "    " } else { "│   " });
        render_children(nodes, children[position], prefix, output);
        prefix.truncate(length);
    }
}

fn assert_not_git_ignored_kind(path: &Path, is_dir: bool) -> Result<()> {
    let parent = nearest_existing_parent(path.parent().unwrap_or(path));
    anyhow::ensure!(
        !gitignore::is_ignored(parent, path, is_dir)?,
        "Path is ignored by git and cannot be read through Squire tools"
    );
    Ok(())
}

fn nearest_existing_parent(path: &Path) -> &Path {
    path.ancestors()
        .find(|candidate| candidate.exists())
        .unwrap_or(path)
}

fn text_not_found_message(path: &Path, content: &str, find: &str) -> String {
    let base = format!("Text not found in {}", path.display());
    let find_lines: Vec<&str> = find
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let Some(&anchor) = find_lines.first() else {
        return base;
    };
    let content_lines: Vec<&str> = content.lines().collect();
    let mut best: Option<(usize, usize)> = None;
    for (idx, line) in content_lines.iter().enumerate() {
        let trimmed = line.trim();
        let exact = trimmed == anchor;
        let contains = !exact && anchor.len() >= 12 && trimmed.contains(anchor);
        if !exact && !contains {
            continue;
        }
        let mut score = if exact { 2 } else { 1 };
        for (offset, target) in find_lines.iter().skip(1).enumerate() {
            if let Some(candidate) = content_lines.get(idx + 1 + offset) {
                if candidate.trim() == *target {
                    score += 2;
                }
            }
        }
        if best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((idx, score));
        }
    }
    let Some((best_idx, _)) = best else {
        return base;
    };
    let start_idx = best_idx.saturating_sub(1);
    let end_idx = (best_idx + find_lines.len().clamp(1, 4)).min(content_lines.len());
    let mut snippet = String::new();
    for (offset, line) in content_lines[start_idx..end_idx].iter().enumerate() {
        if !snippet.is_empty() {
            snippet.push('\n');
        }
        let line_no = start_idx + offset + 1;
        let entry = format!("{line_no}\t{line}");
        if snippet.len() + entry.len() > 400 {
            snippet.push_str(utf8_read_prefix(
                &entry,
                400usize.saturating_sub(snippet.len()),
            ));
            snippet.push('…');
            break;
        }
        snippet.push_str(&entry);
    }
    format!(
        "{base}. Closest match near line {}:\n{snippet}",
        best_idx + 1
    )
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|byte| *byte == 0)
}

fn max_file_size(state: &AppState) -> usize {
    state.config.settings.limits.max_file_size_bytes.get()
}

fn max_read_file_size(state: &AppState) -> usize {
    state.config.settings.limits.max_read_file_size_bytes.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn edit_files_preserves_crlf_when_matching_with_lf() {
        let (_home, state) = crate::state::test_state();
        let workspace = tempfile::TempDir::new().unwrap();
        let root = dunce::canonicalize(workspace.path()).unwrap();
        let file = root.join("sample.txt");
        fs::write(&file, "line1\r\nline2\r\nline3\r\n").unwrap();
        crate::roots::add(&state, &root.to_string_lossy()).unwrap();

        let result = edit_files(
            &state,
            json!({
                "edits": [{
                    "path": file.to_string_lossy(),
                    "find": "line1\nline2",
                    "replace": "line1\nLINE_TWO"
                }]
            }),
        )
        .unwrap();
        assert_eq!(result["files"], 1);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "line1\r\nLINE_TWO\r\nline3\r\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_removes_symlink_without_touching_target() {
        let (_home, state) = crate::state::test_state();
        let workspace = tempfile::TempDir::new().unwrap();
        let root = dunce::canonicalize(workspace.path()).unwrap();
        let target = root.join("precious.txt");
        let link = root.join("link.txt");
        fs::write(&target, "keep me").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        crate::roots::add(&state, &root.to_string_lossy()).unwrap();

        let result = delete(
            &state,
            json!({
                "paths": [link.to_string_lossy()]
            }),
        )
        .unwrap();
        assert_eq!(result["files"], 1);
        assert!(
            fs::symlink_metadata(&link).is_err(),
            "symlink itself should be removed"
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "keep me",
            "symlink target must remain intact"
        );
    }
}
