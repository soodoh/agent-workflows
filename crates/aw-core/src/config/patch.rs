use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};

use crate::config::types::{ConfigError, DaemonConfig};
use crate::secrets::SecretRef;

#[derive(Debug, Error)]
pub enum PatchError {
    #[error("failed to parse TOML document for patching: {0}")]
    TomlEdit(#[from] toml_edit::TomlError),
    #[error("invalid patch path '{0}': {1}")]
    InvalidPath(String, String),
    #[error("unsupported JSON value at '{path}': {reason}")]
    UnsupportedValue { path: String, reason: String },
    #[error("remote mutation forbidden: {0}")]
    RemoteMutationForbidden(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("failed to write config file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigMutationScope {
    /// Local host CLI or local `0600` UDS request.
    HostLocal,
    /// Remote HTTP/WS request: cannot create or mutate `cmd:`/`file:` SecretRefs
    /// or Harness binary paths (ADR-0008).
    RemoteApi,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigPatch {
    #[serde(default)]
    pub set: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub unset: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AppliedDaemonPatch {
    pub rendered_toml: String,
    pub etag: String,
    pub config: DaemonConfig,
}

/// Computes a strong HTTP ETag (`"sha256-<hex>"`) from raw TOML bytes.
pub fn compute_etag(raw: &[u8]) -> String {
    let digest = Sha256::digest(raw);
    format!("\"sha256-{}\"", hex::encode(digest))
}

/// Applies a lossless `toml_edit` patch to `daemon.toml`, validates the resulting
/// strict `DaemonConfig`, and enforces remote API security boundaries.
pub fn apply_daemon_config_patch(
    raw_toml: &str,
    patch: &ConfigPatch,
    scope: ConfigMutationScope,
) -> Result<AppliedDaemonPatch, PatchError> {
    let before = DaemonConfig::from_toml_str(raw_toml)?;
    let mut doc: DocumentMut = raw_toml.parse()?;

    for path in &patch.unset {
        let segments = parse_path_segments(path)?;
        unset_in_table(doc.as_table_mut(), &segments);
    }

    for (path, json_val) in &patch.set {
        let segments = parse_path_segments(path)?;
        apply_json_value(doc.as_table_mut(), &segments, json_val, path)?;
    }

    let rendered = doc.to_string();
    let after = DaemonConfig::from_toml_str(&rendered)?;

    if scope == ConfigMutationScope::RemoteApi {
        enforce_remote_mutation_policy(&before, &after)?;
    }

    let etag = compute_etag(rendered.as_bytes());
    Ok(AppliedDaemonPatch {
        rendered_toml: rendered,
        etag,
        config: after,
    })
}

/// Atomically writes `contents` to `path` via sibling temp file + fsync + rename,
/// preserving existing file permissions when `path` already exists.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), PatchError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| PatchError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }

    let existing_perms = fs::metadata(path).ok().map(|m| m.permissions());

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp_path).map_err(|source| PatchError::Io {
            path: tmp_path.display().to_string(),
            source,
        })?;
        f.write_all(contents).map_err(|source| PatchError::Io {
            path: tmp_path.display().to_string(),
            source,
        })?;
        f.sync_all().map_err(|source| PatchError::Io {
            path: tmp_path.display().to_string(),
            source,
        })?;
    }

    if let Some(perms) = existing_perms {
        let _ = fs::set_permissions(&tmp_path, perms);
    }

    fs::rename(&tmp_path, path).map_err(|source| PatchError::Io {
        path: path.display().to_string(),
        source,
    })?;

    Ok(())
}

fn parse_path_segments(path: &str) -> Result<Vec<String>, PatchError> {
    if path.is_empty() {
        return Err(PatchError::InvalidPath(
            path.to_string(),
            "path must not be empty".to_string(),
        ));
    }
    let segments: Vec<String> = path.split('.').map(str::to_string).collect();
    if segments.iter().any(|s| s.trim().is_empty()) {
        return Err(PatchError::InvalidPath(
            path.to_string(),
            "path contains empty segment".to_string(),
        ));
    }
    Ok(segments)
}

fn unset_in_table(table: &mut Table, segments: &[String]) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        table.remove(first);
        return;
    }
    if let Some(Item::Table(sub)) = table.get_mut(first) {
        unset_in_table(sub, rest);
    }
}

fn apply_json_value(
    table: &mut Table,
    segments: &[String],
    val: &serde_json::Value,
    full_path: &str,
) -> Result<(), PatchError> {
    let Some((first, rest)) = segments.split_first() else {
        return Err(PatchError::InvalidPath(
            full_path.to_string(),
            "empty path".to_string(),
        ));
    };

    if !rest.is_empty() {
        let sub = ensure_subtable(table, first, full_path)?;
        return apply_json_value(sub, rest, val, full_path);
    }

    match val {
        serde_json::Value::Null => {
            table.remove(first);
            Ok(())
        }
        serde_json::Value::Object(map) => {
            // Merge object keys field-by-field into the target TOML table to preserve comments.
            let sub = ensure_subtable(table, first, full_path)?;
            for (k, v) in map {
                let child_path = format!("{full_path}.{k}");
                apply_json_value(sub, std::slice::from_ref(k), v, &child_path)?;
            }
            Ok(())
        }
        _ => {
            let mut toml_val = json_scalar_or_array_to_toml(val, full_path)?;
            if let Some(existing_item) = table.get_mut(first) {
                if let Item::Value(existing_val) = existing_item {
                    *toml_val.decor_mut() = existing_val.decor().clone();
                }
                *existing_item = Item::Value(toml_val);
            } else {
                table.insert(first, Item::Value(toml_val));
            }
            Ok(())
        }
    }
}

fn ensure_subtable<'a>(
    table: &'a mut Table,
    key: &str,
    full_path: &str,
) -> Result<&'a mut Table, PatchError> {
    if !table.contains_key(key) {
        let mut new_tbl = Table::new();
        new_tbl.set_implicit(true);
        table.insert(key, Item::Table(new_tbl));
    }
    match table.get_mut(key) {
        Some(Item::Table(sub)) => Ok(sub),
        _ => Err(PatchError::InvalidPath(
            full_path.to_string(),
            format!("'{key}' already exists as a non-table value"),
        )),
    }
}

fn json_scalar_or_array_to_toml(
    val: &serde_json::Value,
    full_path: &str,
) -> Result<Value, PatchError> {
    match val {
        serde_json::Value::Bool(b) => Ok(Value::from(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::from(i))
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u)
                    .map(Value::from)
                    .map_err(|_| PatchError::UnsupportedValue {
                        path: full_path.to_string(),
                        reason: "integer exceeds TOML i64 range".to_string(),
                    })
            } else if let Some(f) = n.as_f64() {
                Ok(Value::from(f))
            } else {
                Err(PatchError::UnsupportedValue {
                    path: full_path.to_string(),
                    reason: "unsupported numeric value".to_string(),
                })
            }
        }
        serde_json::Value::String(s) => Ok(Value::from(s.as_str())),
        serde_json::Value::Array(items) => {
            let mut arr = Array::new();
            for item in items {
                arr.push(json_value_for_array(item, full_path)?);
            }
            Ok(Value::Array(arr))
        }
        serde_json::Value::Object(map) => {
            let mut inline = InlineTable::new();
            for (k, v) in map {
                inline.insert(k, json_value_for_array(v, full_path)?);
            }
            Ok(Value::InlineTable(inline))
        }
        serde_json::Value::Null => Err(PatchError::UnsupportedValue {
            path: full_path.to_string(),
            reason: "null cannot appear inside a TOML value".to_string(),
        }),
    }
}

fn json_value_for_array(val: &serde_json::Value, full_path: &str) -> Result<Value, PatchError> {
    json_scalar_or_array_to_toml(val, full_path)
}

fn collect_secret_refs(cfg: &DaemonConfig) -> BTreeMap<String, SecretRef> {
    let mut out = BTreeMap::new();
    for (gw_name, gw) in &cfg.gateways {
        if let Some(r) = &gw.api_key {
            out.insert(format!("gateways.{gw_name}.api_key"), r.clone());
        }
        if let Some(r) = &gw.status_api_key {
            out.insert(format!("gateways.{gw_name}.status_api_key"), r.clone());
        }
    }
    for (prov_name, prov) in &cfg.providers {
        if let Some(r) = &prov.status_api_key {
            out.insert(format!("providers.{prov_name}.status_api_key"), r.clone());
        }
    }
    for (proj_name, proj) in &cfg.projects {
        if let Some(tracker) = &proj.tracker
            && let Some(r) = &tracker.token
        {
            out.insert(format!("projects.{proj_name}.tracker.token"), r.clone());
        }
        if let Some(forge) = &proj.forge {
            if let Some(r) = &forge.token {
                out.insert(format!("projects.{proj_name}.forge.token"), r.clone());
            }
            if let Some(r) = &forge.app_private_key {
                out.insert(
                    format!("projects.{proj_name}.forge.app_private_key"),
                    r.clone(),
                );
            }
        }
    }
    out
}

fn enforce_remote_mutation_policy(
    before: &DaemonConfig,
    after: &DaemonConfig,
) -> Result<(), PatchError> {
    // 1. Block creating, modifying, or deleting any Harness binary path remotely.
    for (name, after_h) in &after.harnesses {
        match before.harnesses.get(name) {
            Some(before_h) if before_h.binary == after_h.binary => {}
            _ => {
                return Err(PatchError::RemoteMutationForbidden(format!(
                    "remote API cannot create or mutate Harness binary path at harnesses.{name}.binary"
                )));
            }
        }
    }
    for name in before.harnesses.keys() {
        if !after.harnesses.contains_key(name) {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot remove Harness entry harnesses.{name}"
            )));
        }
    }

    // 2. Block creating or mutating any `cmd:` or `file:` SecretRef remotely.
    let before_refs = collect_secret_refs(before);
    let after_refs = collect_secret_refs(after);

    for (path, after_ref) in &after_refs {
        let before_ref = before_refs.get(path);
        if before_ref != Some(after_ref) {
            if after_ref.is_host_only_scheme() {
                return Err(PatchError::RemoteMutationForbidden(format!(
                    "remote API cannot set host-only '{}:' SecretRef at {path}",
                    after_ref.scheme()
                )));
            }
            if let Some(prev) = before_ref
                && prev.is_host_only_scheme()
            {
                return Err(PatchError::RemoteMutationForbidden(format!(
                    "remote API cannot mutate host-only '{}:' SecretRef at {path}",
                    prev.scheme()
                )));
            }
        }
    }
    for (path, before_ref) in &before_refs {
        if !after_refs.contains_key(path) && before_ref.is_host_only_scheme() {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot remove host-only '{}:' SecretRef at {path}",
                before_ref.scheme()
            )));
        }
    }

    // 3. Block creating, mutating, or removing host-only file/command paths on Gateways & Providers.
    for (name, after_gw) in &after.gateways {
        let before_gw = before.gateways.get(name);
        if before_gw.and_then(|g| g.status_command.as_ref()) != after_gw.status_command.as_ref() {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot mutate host-only gateways.{name}.status_command"
            )));
        }
        if before_gw.and_then(|g| g.status_file.as_ref()) != after_gw.status_file.as_ref() {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot mutate host-only gateways.{name}.status_file"
            )));
        }
        if before_gw.and_then(|g| g.auth_file.as_ref()) != after_gw.auth_file.as_ref() {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot mutate host-only gateways.{name}.auth_file"
            )));
        }
    }
    for (name, before_gw) in &before.gateways {
        if !after.gateways.contains_key(name)
            && (before_gw.status_command.is_some()
                || before_gw.status_file.is_some()
                || before_gw.auth_file.is_some())
        {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot remove gateway '{name}' with host-only file/command settings"
            )));
        }
    }
    for (name, after_prov) in &after.providers {
        let before_prov = before.providers.get(name);
        if before_prov.and_then(|p| p.status_command.as_ref()) != after_prov.status_command.as_ref()
        {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot mutate host-only providers.{name}.status_command"
            )));
        }
        if before_prov.and_then(|p| p.status_file.as_ref()) != after_prov.status_file.as_ref() {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot mutate host-only providers.{name}.status_file"
            )));
        }
    }
    for (name, before_prov) in &before.providers {
        if !after.providers.contains_key(name)
            && (before_prov.status_command.is_some() || before_prov.status_file.is_some())
        {
            return Err(PatchError::RemoteMutationForbidden(format!(
                "remote API cannot remove provider '{name}' with host-only file/command settings"
            )));
        }
    }

    Ok(())
}
