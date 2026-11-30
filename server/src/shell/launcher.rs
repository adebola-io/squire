//! Writes the single `squire` launcher inside `SQUIRE_HOME/shell-bin/` once at
//! server startup so `squire action …` inside `shell` always resolves to the
//! running Squire binary.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Require `SQUIRE_EXE` so clearing the environment fails fast instead of
/// self-execing in a loop. On Unix, include `#!/bin/sh` so direct `execve`
/// callers (Python `subprocess`, Go `os/exec`, etc.) can execute it; on
/// Windows, omit the shebang so `busybox-w32` and Git Bash run the script via
/// `ENOEXEC` fallback without needing `/bin/sh` on disk.
#[cfg(unix)]
const SH_LAUNCHER: &str =
    "#!/bin/sh\nexec \"${SQUIRE_EXE:?squire action only works inside a Squire shell}\" \"$@\"\n";

#[cfg(windows)]
const SH_LAUNCHER: &str =
    "exec \"${SQUIRE_EXE:?squire action only works inside a Squire shell}\" \"$@\"\n";

/// Windows `.cmd` fallback for native Windows child processes spawning `squire`
/// through `PATHEXT`.
#[cfg(windows)]
const WINDOWS_CMD_LAUNCHER: &str =
    "@if \"%SQUIRE_EXE%\"==\"\" (echo squire action only works inside a Squire shell >&2 & exit /b 2) else \"%SQUIRE_EXE%\" %*\r\n";

pub(crate) fn ensure_launcher(squire_home: &Path) -> Result<PathBuf> {
    let dir = squire_home.join("shell-bin");
    write_launcher_files(&dir)?;
    Ok(dir)
}

fn write_launcher_files(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("failed to create shell-bin directory {}", dir.display()))?;

    let sh_path = dir.join("squire");
    write_if_changed(&sh_path, SH_LAUNCHER.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sh_path, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to chmod {}", sh_path.display()))?;
    }

    #[cfg(windows)]
    write_if_changed(&dir.join("squire.cmd"), WINDOWS_CMD_LAUNCHER.as_bytes())?;

    Ok(())
}

fn write_if_changed(path: &Path, expected: &[u8]) -> Result<()> {
    if std::fs::read(path).is_ok_and(|existing| existing == expected) {
        return Ok(());
    }
    std::fs::write(path, expected)
        .with_context(|| format!("failed to write shell launcher {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn writes_platform_launcher_with_fail_fast_squire_exe_guard() {
        let dir = TempDir::new().unwrap();
        let bin = ensure_launcher(dir.path()).unwrap();
        let sh = std::fs::read_to_string(bin.join("squire")).unwrap();
        assert!(sh.contains("${SQUIRE_EXE:?"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(sh.starts_with("#!/bin/sh\n"));
            assert!(!bin.join("squire.cmd").exists());
            let mode = std::fs::metadata(bin.join("squire"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755);
        }

        #[cfg(windows)]
        {
            assert!(!sh.starts_with("#!"));
            let cmd = std::fs::read_to_string(bin.join("squire.cmd")).unwrap();
            assert!(cmd.contains("%SQUIRE_EXE%"));
        }
    }
}
