use std::path::{Path, PathBuf};

use directories::ProjectDirs;

pub const REPO_CONFIG_REL_PATH: &str = ".agent-workflows/config.toml";

/// Resolves standard XDG / platform config, data, and runtime socket paths for `agent-workflows`.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Self {
        if let Some(dirs) = ProjectDirs::from("io", "soodoh", "agent-workflows") {
            let config_dir = dirs.config_dir().to_path_buf();
            let data_dir = dirs.data_local_dir().to_path_buf();
            let runtime_dir = dirs
                .runtime_dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| data_dir.clone());
            Self {
                config_dir,
                data_dir,
                runtime_dir,
            }
        } else {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let base = home.join(".agent-workflows");
            Self {
                config_dir: base.join("config"),
                data_dir: base.join("data"),
                runtime_dir: base.join("run"),
            }
        }
    }

    pub fn daemon_config_path(&self) -> PathBuf {
        self.config_dir.join("daemon.toml")
    }

    pub fn client_config_path(&self) -> PathBuf {
        self.config_dir.join("client.toml")
    }

    pub fn default_socket_path(&self) -> PathBuf {
        self.runtime_dir.join("daemon.sock")
    }

    pub fn default_secrets_file(&self) -> PathBuf {
        self.data_dir.join("secrets.toml")
    }

    pub fn default_sqlite_path(&self) -> PathBuf {
        self.data_dir.join("daemon.sqlite")
    }
}
