use crate::util;
use anyhow::Result;
use std::{
    env,
    path::{Path, PathBuf},
};

macro_rules! path_methods {
    ($($name:ident => $path:literal),* $(,)?) => {
        $(pub fn $name(&self) -> PathBuf {
            self.squire_home.join($path)
        })*
    };
}

#[derive(Clone)]
pub struct StoragePaths {
    pub squire_home: PathBuf,
}

impl StoragePaths {
    pub fn resolve() -> Result<Self> {
        let squire_home = match env::var_os("SQUIRE_HOME") {
            Some(path) => PathBuf::from(path),
            None => util::home_dir()?.join(".squire"),
        };
        Ok(Self { squire_home })
    }

    pub fn from_home(squire_home: PathBuf) -> Self {
        Self { squire_home }
    }

    path_methods! {
        settings => "settings.json",
        db => "squire.db",
        blobs_dir => "blobs",
        attachments_dir => "attachments",
        plugins_dir => "plugins",
        log_dir => "logs",
    }

    pub fn plugin_dir(&self, plugin_id: impl AsRef<Path>) -> PathBuf {
        self.plugins_dir().join(plugin_id)
    }

    pub fn plugin_data_dir(&self, plugin_id: impl AsRef<Path>) -> PathBuf {
        self.squire_home.join("plugin-data").join(plugin_id)
    }
}

/// Points `XDG_CACHE_HOME` inside the Squire home when the person's home cannot be written,
/// as in Codex Cloud, where only the workspace is writable. Tools Squire runs (uv, Chromium,
/// fontconfig) keep their caches there and otherwise fail before doing any work. Must run
/// before any other thread starts, since it changes this process's environment.
#[cfg(unix)]
pub fn use_writable_cache_home(paths: &StoragePaths) {
    if env::var_os("XDG_CACHE_HOME").is_some() {
        return;
    }
    let Ok(home) = util::home_dir() else {
        return;
    };
    if writable(&home.join(".cache")) {
        return;
    }
    let cache = paths.squire_home.join("cache").join("xdg");
    if writable(&cache) {
        env::set_var("XDG_CACHE_HOME", &cache);
    }
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    std::fs::create_dir_all(dir).is_ok() && tempfile::tempfile_in(dir).is_ok()
}
