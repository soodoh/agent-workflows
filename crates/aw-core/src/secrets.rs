use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

pub const KEYRING_SERVICE_NAME: &str = "agent-workflows";

#[derive(Debug, Error)]
pub enum SecretError {
    #[error(
        "inline plaintext secrets are forbidden; use a SecretRef with prefix keychain:, env:, file:, or cmd:"
    )]
    PlaintextForbidden,
    #[error("invalid SecretRef '{value}': {reason}")]
    InvalidRef { value: String, reason: String },
    #[error("secret '{0}' not found")]
    NotFound(String),
    #[error("invalid secret name '{0}'")]
    InvalidName(String),
    #[error("failed reading secret file {path}: {source}")]
    FileRead {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("insecure permissions on secrets file {path} (mode {mode:o}; expected 0600)")]
    InsecureFilePermissions { path: String, mode: u32 },
    #[error("secret command failed with exit status {status:?}: {stderr}")]
    CommandFailed { status: Option<i32>, stderr: String },
    #[error("failed executing secret command: {0}")]
    CommandExec(#[source] std::io::Error),
    #[error("secret store I/O error: {0}")]
    StoreIo(#[from] std::io::Error),
    #[error("secret store format error: {0}")]
    StoreFormat(String),
}

/// Validates a managed secret name used with `keychain:<name>` and `/api/v1/secrets/<name>`.
pub fn validate_secret_name(name: &str) -> Result<(), SecretError> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || name.starts_with('.')
        || name.contains("..")
    {
        return Err(SecretError::InvalidName(name.to_string()));
    }
    Ok(())
}

/// Typed zero-plaintext secret reference (ADR-0008).
///
/// Only explicit reference schemes (`keychain:`, `env:`, `file:`, `cmd:`) are accepted;
/// raw inline secrets fail deserialization immediately.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SecretRef {
    Keychain(String),
    Env(String),
    File(PathBuf),
    Cmd(String),
}

impl SecretRef {
    /// Returns `true` for schemes (`cmd:` and `file:`) that must never be created
    /// or mutated over remote HTTP/WS Daemon API requests (ADR-0008).
    pub fn is_host_only_scheme(&self) -> bool {
        matches!(self, Self::File(_) | Self::Cmd(_))
    }

    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Keychain(_) => "keychain",
            Self::Env(_) => "env",
            Self::File(_) => "file",
            Self::Cmd(_) => "cmd",
        }
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keychain(name) => write!(f, "keychain:{name}"),
            Self::Env(var) => write!(f, "env:{var}"),
            Self::File(path) => write!(f, "file:{}", path.display()),
            Self::Cmd(cmd) => write!(f, "cmd:{cmd}"),
        }
    }
}

impl fmt::Debug for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretRef(\"{self}\")")
    }
}

impl FromStr for SecretRef {
    type Err = SecretError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let Some((scheme, rest)) = raw.split_once(':') else {
            return Err(SecretError::PlaintextForbidden);
        };
        let target = rest.trim();
        if target.is_empty() {
            return Err(SecretError::InvalidRef {
                value: raw.to_string(),
                reason: "target after scheme prefix must not be empty".to_string(),
            });
        }
        match scheme {
            "keychain" => {
                validate_secret_name(target)?;
                Ok(Self::Keychain(target.to_string()))
            }
            "env" => {
                if !target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                    || target.starts_with(|c: char| c.is_ascii_digit())
                {
                    return Err(SecretError::InvalidRef {
                        value: raw.to_string(),
                        reason: "env variable name must match [A-Za-z_][A-Za-z0-9_]*".to_string(),
                    });
                }
                Ok(Self::Env(target.to_string()))
            }
            "file" => Ok(Self::File(PathBuf::from(target))),
            "cmd" => Ok(Self::Cmd(target.to_string())),
            _ => Err(SecretError::PlaintextForbidden),
        }
    }
}

impl Serialize for SecretRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        SecretRef::from_str(&raw).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for SecretRef {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("SecretRef")
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^(keychain|env|file|cmd):.+",
            "description": "Zero-plaintext secret reference using scheme keychain:, env:, file:, or cmd:"
        })
    }
}

/// Wrapper around a resolved secret value that never leaks its contents in
/// `Debug` or `Display` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([REDACTED])")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Write/read backend for Daemon-managed `keychain:<name>` secrets.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<SecretValue>, SecretError>;
    fn set(&self, name: &str, value: &str) -> Result<(), SecretError>;
    fn delete(&self, name: &str) -> Result<bool, SecretError>;
    fn list_names(&self) -> Result<Vec<String>, SecretError>;
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsFileDoc {
    schema: u32,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

/// Headless `0600` TOML secrets-file fallback store (ADR-0008).
pub struct FileSecretStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSecretStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load_unlocked(&self) -> Result<SecretsFileDoc, SecretError> {
        if !self.path.exists() {
            return Ok(SecretsFileDoc {
                schema: 1,
                secrets: BTreeMap::new(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&self.path)?.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(SecretError::InsecureFilePermissions {
                    path: self.path.display().to_string(),
                    mode,
                });
            }
        }
        let raw = fs::read_to_string(&self.path)?;
        let doc: SecretsFileDoc =
            toml::from_str(&raw).map_err(|e| SecretError::StoreFormat(e.to_string()))?;
        if doc.schema != 1 {
            return Err(SecretError::StoreFormat(format!(
                "unsupported secrets file schema version {}",
                doc.schema
            )));
        }
        Ok(doc)
    }

    fn save_unlocked(&self, doc: &SecretsFileDoc) -> Result<(), SecretError> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let rendered =
            toml::to_string_pretty(doc).map_err(|e| SecretError::StoreFormat(e.to_string()))?;

        let tmp_name = format!(
            ".{}.tmp.{}",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("secrets.toml"),
            uuid::Uuid::new_v4()
        );
        let tmp_path = self.path.with_file_name(tmp_name);

        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp_path)?;
            file.write_all(rendered.as_bytes())?;
            file.sync_all()?;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(not(unix))]
        {
            fs::write(&tmp_path, rendered.as_bytes())?;
        }
        fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }
}

impl SecretStore for FileSecretStore {
    fn get(&self, name: &str) -> Result<Option<SecretValue>, SecretError> {
        validate_secret_name(name)?;
        let _guard = self.lock.lock().expect("secret store lock");
        let doc = self.load_unlocked()?;
        Ok(doc.secrets.get(name).cloned().map(SecretValue::new))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        validate_secret_name(name)?;
        let _guard = self.lock.lock().expect("secret store lock");
        let mut doc = self.load_unlocked()?;
        doc.schema = 1;
        doc.secrets.insert(name.to_string(), value.to_string());
        self.save_unlocked(&doc)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        validate_secret_name(name)?;
        let _guard = self.lock.lock().expect("secret store lock");
        let mut doc = self.load_unlocked()?;
        let removed = doc.secrets.remove(name).is_some();
        if removed {
            self.save_unlocked(&doc)?;
        }
        Ok(removed)
    }

    fn list_names(&self) -> Result<Vec<String>, SecretError> {
        let _guard = self.lock.lock().expect("secret store lock");
        let doc = self.load_unlocked()?;
        Ok(doc.secrets.keys().cloned().collect())
    }
}

/// OS keychain store (`keyring` crate) with automatic fallback to a `0600`
/// headless [`FileSecretStore`] when no OS keychain is available.
pub struct KeychainWithFallbackStore {
    service: String,
    use_os_keychain: bool,
    fallback: FileSecretStore,
}

impl KeychainWithFallbackStore {
    pub fn new(fallback: FileSecretStore) -> Self {
        Self {
            service: KEYRING_SERVICE_NAME.to_string(),
            use_os_keychain: true,
            fallback,
        }
    }

    /// Uses only the `0600` headless secrets file (for headless Docker or tests).
    pub fn headless_only(fallback: FileSecretStore) -> Self {
        Self {
            service: KEYRING_SERVICE_NAME.to_string(),
            use_os_keychain: false,
            fallback,
        }
    }

    pub fn fallback_path(&self) -> &Path {
        self.fallback.path()
    }
}

impl SecretStore for KeychainWithFallbackStore {
    fn get(&self, name: &str) -> Result<Option<SecretValue>, SecretError> {
        validate_secret_name(name)?;
        if self.use_os_keychain
            && let Ok(entry) = keyring::Entry::new(&self.service, name)
        {
            match entry.get_password() {
                Ok(val) => return Ok(Some(SecretValue::new(val))),
                Err(keyring::Error::NoEntry) => {}
                Err(err) => {
                    tracing::debug!(
                        secret_name = name,
                        error = %err,
                        "OS keychain unavailable; falling back to 0600 secrets file"
                    );
                }
            }
        }
        self.fallback.get(name)
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        validate_secret_name(name)?;
        if self.use_os_keychain
            && let Ok(entry) = keyring::Entry::new(&self.service, name)
        {
            match entry.set_password(value) {
                Ok(()) => {
                    // Track the managed name in the index or keep fallback clear.
                    return Ok(());
                }
                Err(err) => {
                    tracing::debug!(
                        secret_name = name,
                        error = %err,
                        "OS keychain write failed; storing secret in 0600 fallback file"
                    );
                }
            }
        }
        self.fallback.set(name, value)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        validate_secret_name(name)?;
        let mut deleted = false;
        if self.use_os_keychain
            && let Ok(entry) = keyring::Entry::new(&self.service, name)
            && entry.delete_credential().is_ok()
        {
            deleted = true;
        }
        if self.fallback.delete(name)? {
            deleted = true;
        }
        Ok(deleted)
    }

    fn list_names(&self) -> Result<Vec<String>, SecretError> {
        self.fallback.list_names()
    }
}

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Resolves typed [`SecretRef`] values across `keychain:`, `env:`, `file:`, and `cmd:`.
pub struct SecretResolver {
    store: Arc<dyn SecretStore>,
    env_lookup: EnvLookup,
}

impl SecretResolver {
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            env_lookup: Arc::new(|var| std::env::var(var).ok()),
        }
    }

    pub fn with_env<F>(store: Arc<dyn SecretStore>, env_lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String> + Send + Sync + 'static,
    {
        Self {
            store,
            env_lookup: Arc::new(env_lookup),
        }
    }

    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    pub fn resolve(&self, secret_ref: &SecretRef) -> Result<SecretValue, SecretError> {
        match secret_ref {
            SecretRef::Keychain(name) => self
                .store
                .get(name)?
                .ok_or_else(|| SecretError::NotFound(secret_ref.to_string())),
            SecretRef::Env(var) => (self.env_lookup)(var)
                .map(SecretValue::new)
                .ok_or_else(|| SecretError::NotFound(secret_ref.to_string())),
            SecretRef::File(path) => {
                let raw = fs::read_to_string(path).map_err(|source| SecretError::FileRead {
                    path: path.display().to_string(),
                    source,
                })?;
                Ok(SecretValue::new(
                    raw.trim_end_matches(['\r', '\n']).to_string(),
                ))
            }
            SecretRef::Cmd(cmd) => {
                let output = if cfg!(windows) {
                    Command::new("cmd").args(["/C", cmd]).output()
                } else {
                    Command::new("sh").args(["-c", cmd]).output()
                }
                .map_err(SecretError::CommandExec)?;

                if !output.status.success() {
                    return Err(SecretError::CommandFailed {
                        status: output.status.code(),
                        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
                    });
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                Ok(SecretValue::new(
                    stdout.trim_end_matches(['\r', '\n']).to_string(),
                ))
            }
        }
    }
}
