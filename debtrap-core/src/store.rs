use directories::ProjectDirs;
use std::io;
use std::path::{Path, PathBuf};

/// XDG Base Directory layout for debtrap.
#[derive(Debug, Clone)]
pub struct Store {
    cache: PathBuf,
    data: PathBuf,
    config: PathBuf,
    state: PathBuf,
}

impl Store {
    /// Standard XDG resolution via ProjectDirs (honours $XDG_*_HOME).
    pub fn new() -> Option<Store> {
        ProjectDirs::from("", "", "debtrap").map(|d| Store {
            cache: d.cache_dir().to_path_buf(),
            data: d.data_dir().to_path_buf(),
            config: d.config_dir().to_path_buf(),
            state: d
                .state_dir()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| d.data_dir().join("state")),
        })
    }

    /// Explicit root (tests): cache/data/config/state subdirectories.
    pub fn from_dir(root: &Path) -> Store {
        Store {
            cache: root.join("cache"),
            data: root.join("data"),
            config: root.join("config"),
            state: root.join("state"),
        }
    }

    /// $XDG_CACHE_HOME/debtrap - raw downloads, safe to delete
    pub fn cache_dir(&self) -> PathBuf {
        self.cache.clone()
    }

    /// $XDG_DATA_HOME/debtrap - parsed indexes, persistent
    pub fn data_dir(&self) -> PathBuf {
        self.data.clone()
    }

    /// $XDG_CONFIG_HOME/debtrap - user configuration
    pub fn config_dir(&self) -> PathBuf {
        self.config.clone()
    }

    /// $XDG_STATE_HOME/debtrap - timestamps, logs (falls back under data dir
    /// when the platform/state dir is unavailable)
    pub fn state_dir(&self) -> PathBuf {
        self.state.clone()
    }

    pub fn ensure(&self) -> io::Result<()> {
        for d in [&self.cache, &self.data, &self.state] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}
