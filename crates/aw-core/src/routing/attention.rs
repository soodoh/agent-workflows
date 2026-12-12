use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    BudgetCap,
    ConfigError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionStatus {
    Open,
    Resolved,
}

/// Actionable Attention Item emitted for Operator visibility (GLOSSARY.md / ADR-0008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: String,
    pub dedup_key: String,
    pub kind: AttentionKind,
    pub provider: Option<String>,
    pub reason: String,
    pub status: AttentionStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolution_reason: Option<String>,
}

/// Lifecycle signal emitted when a budgeted Provider pauses or auto-resumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum BudgetEvent {
    Paused {
        provider: String,
        reason: String,
    },
    Resumed {
        provider: String,
        resolution: String,
    },
}

/// Tracks deduplicated `budget_cap` Attention Items per budgeted Provider and emits
/// `Paused` / `Resumed` transitions when quota is exhausted, resets, or config updates.
#[derive(Debug, Default, Clone)]
pub struct BudgetAttentionTracker {
    items_by_dedup_key: BTreeMap<String, AttentionItem>,
}

impl BudgetAttentionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dedup_key_for(provider: &str) -> String {
        format!("budget_cap:{provider}")
    }

    /// Records that a budgeted Provider is currently blocked (missing/unreadable/stale/over cap).
    ///
    /// Emits `Some(BudgetEvent::Paused)` ONLY when transitioning from healthy -> paused;
    /// subsequent blocked polls update the existing open Attention Item in place without
    /// creating duplicates.
    pub fn record_provider_blocked(
        &mut self,
        provider: &str,
        reason: impl Into<String>,
        now: DateTime<Utc>,
    ) -> Option<BudgetEvent> {
        let reason = reason.into();
        let dedup_key = Self::dedup_key_for(provider);

        if let Some(existing) = self.items_by_dedup_key.get_mut(&dedup_key)
            && existing.status == AttentionStatus::Open
        {
            existing.reason = reason;
            existing.updated_at = now;
            return None;
        }

        let item = AttentionItem {
            id: uuid::Uuid::now_v7().to_string(),
            dedup_key: dedup_key.clone(),
            kind: AttentionKind::BudgetCap,
            provider: Some(provider.to_string()),
            reason: reason.clone(),
            status: AttentionStatus::Open,
            created_at: now,
            updated_at: now,
            resolved_at: None,
            resolution_reason: None,
        };
        self.items_by_dedup_key.insert(dedup_key, item);

        Some(BudgetEvent::Paused {
            provider: provider.to_string(),
            reason,
        })
    }

    /// Records that a previously blocked Provider is now healthy (quota reset or config updated).
    ///
    /// Automatically resolves any open `budget_cap` Attention Item for that Provider and emits
    /// `Some(BudgetEvent::Resumed)` so paused queued Stage Runs can resume immediately.
    pub fn record_provider_healthy(
        &mut self,
        provider: &str,
        resolution_reason: impl Into<String>,
        now: DateTime<Utc>,
    ) -> Option<BudgetEvent> {
        let dedup_key = Self::dedup_key_for(provider);
        let existing = self.items_by_dedup_key.get_mut(&dedup_key)?;
        if existing.status != AttentionStatus::Open {
            return None;
        }

        let resolution = resolution_reason.into();
        existing.status = AttentionStatus::Resolved;
        existing.updated_at = now;
        existing.resolved_at = Some(now);
        existing.resolution_reason = Some(resolution.clone());

        Some(BudgetEvent::Resumed {
            provider: provider.to_string(),
            resolution,
        })
    }

    /// Resolves any open `budget_cap` Attention Items for providers that are no longer
    /// budgeted (or were removed) after a Daemon configuration reload/patch.
    pub fn resolve_unbudgeted_providers<'a, I>(
        &mut self,
        currently_budgeted: I,
        now: DateTime<Utc>,
    ) -> Vec<BudgetEvent>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let budgeted_set: std::collections::BTreeSet<&str> =
            currently_budgeted.into_iter().collect();
        let to_resolve: Vec<String> = self
            .items_by_dedup_key
            .values()
            .filter(|item| item.status == AttentionStatus::Open)
            .filter_map(|item| item.provider.as_deref())
            .filter(|prov| !budgeted_set.contains(*prov))
            .map(str::to_string)
            .collect();

        let mut events = Vec::new();
        for prov in to_resolve {
            if let Some(ev) = self.record_provider_healthy(&prov, "config_updated", now) {
                events.push(ev);
            }
        }
        events
    }

    pub fn is_provider_paused(&self, provider: &str) -> bool {
        let key = Self::dedup_key_for(provider);
        self.items_by_dedup_key
            .get(&key)
            .is_some_and(|item| item.status == AttentionStatus::Open)
    }

    pub fn paused_providers(&self) -> Vec<String> {
        self.items_by_dedup_key
            .values()
            .filter(|item| item.status == AttentionStatus::Open)
            .filter_map(|item| item.provider.clone())
            .collect()
    }

    pub fn open_items(&self) -> Vec<AttentionItem> {
        self.items_by_dedup_key
            .values()
            .filter(|item| item.status == AttentionStatus::Open)
            .cloned()
            .collect()
    }

    pub fn all_items(&self) -> Vec<AttentionItem> {
        self.items_by_dedup_key.values().cloned().collect()
    }
}
