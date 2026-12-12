use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use aw_core::config::{
    AppliedDaemonPatch, ConfigMutationScope, ConfigPatch, DaemonConfig, OperatorTokenConfig,
    PatchError, REPO_CONFIG_REL_PATH, RepoConfig, TrackerKind, apply_daemon_config_patch,
    compute_etag, write_atomic,
};
use aw_core::secrets::{SecretResolver, SecretStore};
use aw_core::tracker::{LocalSqliteTracker, LocalTrackerStore, TrackerError};
use aw_core::{Clock, open_and_migrate_daemon_db};
use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::forwarder::{ForwarderError, LoopbackGatewayForwarder};
use crate::routing::RouteResolverService;

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("failed reading daemon config {path}: {source}")]
    ReadConfig {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid initial daemon config: {0}")]
    InvalidConfig(#[from] aw_core::config::ConfigError),
    #[error("failed opening daemon SQLite WAL database: {0}")]
    Sqlite(#[from] aw_core::SqliteError),
    #[error("failed binding daemon listener at {addr}: {source}")]
    Bind {
        addr: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed setting permissions on {path}: {source}")]
    Permissions {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed starting loopback gateway forwarder: {0}")]
    Forwarder(#[from] ForwarderError),
}

#[derive(Debug, Error)]
pub enum DaemonApiError {
    #[error("If-Match header is required for config updates")]
    MissingIfMatch,
    #[error("ETag mismatch: expected {expected}, got {provided}")]
    PreconditionFailed { expected: String, provided: String },
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Internal(String),
}

#[derive(Debug, Clone)]
pub struct ConfigSnapshot {
    pub raw_toml: String,
    pub etag: String,
    pub config: DaemonConfig,
    pub last_reload_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub reloaded: bool,
    pub etag: String,
    pub error: Option<String>,
}

pub struct DaemonState {
    config_path: PathBuf,
    socket_path: PathBuf,
    data_dir: PathBuf,
    sqlite_path: PathBuf,
    clock: Arc<dyn Clock>,
    started_at: DateTime<Utc>,
    secrets: Arc<dyn SecretStore>,
    local_tracker: LocalTrackerStore,
    route_resolver: Arc<RouteResolverService>,
    forwarder: RwLock<Option<Arc<LoopbackGatewayForwarder>>>,
    snapshot: RwLock<ConfigSnapshot>,
}

impl DaemonState {
    pub fn initialize(
        config_path: PathBuf,
        socket_path: PathBuf,
        data_dir: PathBuf,
        clock: Arc<dyn Clock>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, DaemonError> {
        let raw_toml =
            fs::read_to_string(&config_path).map_err(|source| DaemonError::ReadConfig {
                path: config_path.display().to_string(),
                source,
            })?;
        let config = DaemonConfig::from_toml_str(&raw_toml)?;
        let etag = compute_etag(raw_toml.as_bytes());

        fs::create_dir_all(&data_dir).map_err(|source| DaemonError::Permissions {
            path: data_dir.display().to_string(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));
        }

        let sqlite_path = data_dir.join("daemon.sqlite");
        let backup_dir = data_dir.join("backups");
        // Run forward-only transactional migrations with VACUUM INTO pre-migration backup
        // (retaining last 5) and fail closed if DB schema is newer than this binary (ADR-0013).
        let conn = open_and_migrate_daemon_db(&sqlite_path, &backup_dir, clock.as_ref())?;
        let local_tracker = LocalTrackerStore::from_connection(conn, clock.clone());

        let started_at = clock.now();
        let secret_resolver = Arc::new(SecretResolver::new(secrets.clone()));
        let route_resolver = Arc::new(RouteResolverService::new(clock.clone(), secret_resolver));
        Ok(Self {
            config_path,
            socket_path,
            data_dir,
            sqlite_path,
            clock,
            started_at,
            secrets,
            local_tracker,
            route_resolver,
            forwarder: RwLock::new(None),
            snapshot: RwLock::new(ConfigSnapshot {
                raw_toml,
                etag,
                config,
                last_reload_error: None,
            }),
        })
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn sqlite_path(&self) -> &Path {
        &self.sqlite_path
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn secret_store(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    pub fn local_tracker_store(&self) -> &LocalTrackerStore {
        &self.local_tracker
    }

    /// Resolves a built-in [`LocalSqliteTracker`] for a registered Project.
    pub fn local_tracker_for_project(
        &self,
        project_id: &str,
    ) -> Result<LocalSqliteTracker, DaemonApiError> {
        let snap = self.snapshot();
        let Some(project) = snap.config.projects.get(project_id) else {
            return Err(DaemonApiError::NotFound(format!(
                "project '{project_id}' is not registered"
            )));
        };

        let preferred_prefix = match &project.tracker {
            Some(cfg) if cfg.kind != TrackerKind::Local => {
                return Err(DaemonApiError::Validation(format!(
                    "project '{project_id}' is configured with tracker '{:?}', not local SQLite tracker",
                    cfg.kind
                )));
            }
            Some(cfg) => cfg.prefix.as_deref(),
            None => None,
        };

        self.local_tracker
            .project_tracker(project_id, preferred_prefix)
            .map_err(|err| match err {
                TrackerError::Validation(m) => DaemonApiError::Validation(m),
                TrackerError::NotFound(m) => DaemonApiError::NotFound(m),
                other => DaemonApiError::Internal(other.to_string()),
            })
    }

    pub fn route_resolver(&self) -> &Arc<RouteResolverService> {
        &self.route_resolver
    }

    pub fn set_forwarder(&self, forwarder: Arc<LoopbackGatewayForwarder>) {
        *self.forwarder.write().expect("forwarder write lock") = Some(forwarder);
    }

    pub fn forwarder(&self) -> Option<Arc<LoopbackGatewayForwarder>> {
        self.forwarder.read().expect("forwarder read lock").clone()
    }

    pub fn snapshot(&self) -> ConfigSnapshot {
        self.snapshot.read().expect("config snapshot lock").clone()
    }

    pub fn current_operators(&self) -> Vec<OperatorTokenConfig> {
        self.snapshot
            .read()
            .expect("config snapshot lock")
            .config
            .daemon
            .operators
            .clone()
    }

    /// Reads and validates repo-local `.agent-workflows/config.toml` if present on disk.
    pub fn load_project_repo_config(&self, project_path: &Path) -> Option<RepoConfig> {
        let candidate = project_path.join(REPO_CONFIG_REL_PATH);
        if !candidate.exists() {
            return None;
        }
        match RepoConfig::from_file(&candidate) {
            Ok(cfg) => Some(cfg),
            Err(err) => {
                tracing::warn!(
                    path = %candidate.display(),
                    error = %err,
                    "ignoring invalid repo config during explain"
                );
                None
            }
        }
    }

    /// Re-reads `daemon.toml` from disk, keeping the last-known-good configuration
    /// intact if the file is unreadable or fails strict validation (ADR-0008).
    pub fn reload_from_disk(&self) -> ReloadOutcome {
        let attempt = (|| -> Result<(String, String, DaemonConfig), String> {
            let raw = fs::read_to_string(&self.config_path)
                .map_err(|e| format!("failed reading {}: {e}", self.config_path.display()))?;
            let cfg = DaemonConfig::from_toml_str(&raw).map_err(|e| e.to_string())?;
            let etag = compute_etag(raw.as_bytes());
            Ok((raw, etag, cfg))
        })();

        let reloaded_cfg = {
            let mut guard = self.snapshot.write().expect("config snapshot write lock");
            match attempt {
                Ok((raw_toml, etag, config)) => {
                    guard.raw_toml = raw_toml;
                    guard.etag = etag.clone();
                    guard.config = config.clone();
                    guard.last_reload_error = None;
                    tracing::info!(etag = %etag, "reloaded daemon configuration from disk");
                    Ok((
                        ReloadOutcome {
                            reloaded: true,
                            etag,
                            error: None,
                        },
                        config,
                    ))
                }
                Err(err_msg) => {
                    guard.last_reload_error = Some(err_msg.clone());
                    tracing::warn!(
                        error = %err_msg,
                        "daemon config reload failed; keeping last-known-good configuration"
                    );
                    Err(ReloadOutcome {
                        reloaded: false,
                        etag: guard.etag.clone(),
                        error: Some(err_msg),
                    })
                }
            }
        };

        match reloaded_cfg {
            Ok((outcome, cfg)) => {
                self.route_resolver.on_config_updated(&cfg);
                outcome
            }
            Err(outcome) => outcome,
        }
    }

    /// Applies an ETag-guarded lossless `toml_edit` patch to `daemon.toml` and writes
    /// it atomically to disk.
    pub fn patch_config(
        &self,
        if_match: Option<&str>,
        patch: &ConfigPatch,
        scope: ConfigMutationScope,
    ) -> Result<AppliedDaemonPatch, DaemonApiError> {
        let provided_raw = if_match.ok_or(DaemonApiError::MissingIfMatch)?;
        let provided = provided_raw.trim();

        let mut guard = self.snapshot.write().expect("config snapshot write lock");
        if provided != guard.etag {
            return Err(DaemonApiError::PreconditionFailed {
                expected: guard.etag.clone(),
                provided: provided.to_string(),
            });
        }

        let applied =
            apply_daemon_config_patch(&guard.raw_toml, patch, scope).map_err(|err| match err {
                PatchError::RemoteMutationForbidden(msg) => DaemonApiError::Forbidden(msg),
                PatchError::Config(e) => DaemonApiError::Validation(e.to_string()),
                PatchError::InvalidPath(p, r) => {
                    DaemonApiError::Validation(format!("invalid path '{p}': {r}"))
                }
                PatchError::UnsupportedValue { path, reason } => {
                    DaemonApiError::Validation(format!("unsupported value at '{path}': {reason}"))
                }
                PatchError::TomlEdit(e) => DaemonApiError::Validation(e.to_string()),
                PatchError::Io { path, source } => {
                    DaemonApiError::Internal(format!("I/O error writing {path}: {source}"))
                }
            })?;

        write_atomic(&self.config_path, applied.rendered_toml.as_bytes())
            .map_err(|e| DaemonApiError::Internal(e.to_string()))?;

        guard.raw_toml = applied.rendered_toml.clone();
        guard.etag = applied.etag.clone();
        guard.config = applied.config.clone();
        guard.last_reload_error = None;
        drop(guard);

        self.route_resolver.on_config_updated(&applied.config);

        Ok(applied)
    }
}
