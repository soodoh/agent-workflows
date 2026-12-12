use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::ProviderConfig;

pub const DEFAULT_MAX_USAGE_AGE_SECONDS: u64 = 1800;

/// Credential-free `ai-usage` snapshot payload (ADR-0002 / ADR-0003).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiUsageSnapshot {
    /// Snapshot generation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub generated_at: Option<i64>,
    #[serde(default)]
    pub providers: Vec<ProviderUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub id: String,
    #[serde(default)]
    pub auth: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    #[serde(default)]
    pub balance: Option<AccountBalance>,
    #[serde(default)]
    pub accounts: Vec<AccountUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsage {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub sign_in: bool,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    #[serde(default)]
    pub balance: Option<AccountBalance>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub scoped: bool,
    #[serde(default)]
    pub reset_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBalance {
    #[serde(default)]
    pub spent_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderBudgetVerdict {
    Allowed,
    Blocked { reason: String },
}

impl ProviderBudgetVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub fn block_reason(&self) -> Option<&str> {
        match self {
            Self::Allowed => None,
            Self::Blocked { reason } => Some(reason.as_str()),
        }
    }
}

/// Evaluates fail-closed budget & freshness rules for a single Provider (ADR-0002 / ADR-0003).
///
/// Any budgeted Provider (`max_percent` or `max_usd` configured) MUST fail closed whenever:
/// - its `ai-usage` snapshot is missing, unreadable, or missing `generatedAt`
/// - the snapshot age exceeds `max_usage_age_seconds`
/// - the Provider entry is missing, marked `stale: true`, or has `auth != "ok"`
/// - every account is blocked by `signIn`, `problem`, active `usedPercent >= max_percent`,
///   or `balance.spentUsd >= max_usd`.
pub fn evaluate_provider_budget(
    provider_name: &str,
    provider_cfg: &ProviderConfig,
    model_id: &str,
    snapshot: Option<&AiUsageSnapshot>,
    now: DateTime<Utc>,
    default_max_age_seconds: u64,
) -> ProviderBudgetVerdict {
    let budgeted = provider_cfg.is_budgeted();
    let Some(snap) = snapshot else {
        if budgeted {
            return ProviderBudgetVerdict::Blocked {
                reason: format!(
                    "usage status unavailable; failing closed for budgeted provider {provider_name}"
                ),
            };
        }
        return ProviderBudgetVerdict::Allowed;
    };

    if !budgeted {
        return ProviderBudgetVerdict::Allowed;
    }

    let Some(generated_at_ms) = snap.generated_at else {
        return ProviderBudgetVerdict::Blocked {
            reason: "usage snapshot missing generatedAt timestamp".to_string(),
        };
    };

    let now_ms = now.timestamp_millis();
    let max_age_secs = provider_cfg
        .max_usage_age_seconds
        .unwrap_or(default_max_age_seconds);
    let max_age_ms = i64::try_from(max_age_secs.saturating_mul(1000)).unwrap_or(i64::MAX);
    let age_ms = now_ms.saturating_sub(generated_at_ms);
    if age_ms > max_age_ms {
        let age_secs = age_ms / 1000;
        return ProviderBudgetVerdict::Blocked {
            reason: format!("usage snapshot is stale ({age_secs}s old > {max_age_secs}s)"),
        };
    }

    let lookup_id = provider_cfg
        .usage_provider_id
        .as_deref()
        .unwrap_or(provider_name);

    let Some(prov_usage) = snap.providers.iter().find(|p| p.id == lookup_id) else {
        return ProviderBudgetVerdict::Blocked {
            reason: format!("provider {lookup_id} not present in usage snapshot"),
        };
    };

    if prov_usage.stale {
        return ProviderBudgetVerdict::Blocked {
            reason: format!("provider {lookup_id} usage data is stale"),
        };
    }

    let auth = prov_usage.auth.as_deref().unwrap_or("unknown");
    if auth != "ok" {
        return ProviderBudgetVerdict::Blocked {
            reason: format!("provider {lookup_id} auth status is {auth}"),
        };
    }

    let accounts: Vec<AccountUsage> = if !prov_usage.accounts.is_empty() {
        prov_usage.accounts.clone()
    } else {
        let windows = if let Some(pct) = prov_usage.used_percent {
            vec![UsageWindow {
                id: Some("primary".to_string()),
                label: Some("Primary".to_string()),
                used_percent: Some(pct),
                scoped: false,
                reset_at: None,
            }]
        } else {
            prov_usage.windows.clone()
        };
        vec![AccountUsage {
            id: Some("default".to_string()),
            sign_in: false,
            problem: None,
            windows,
            balance: prov_usage.balance.clone(),
        }]
    };

    let model_lower = model_id.to_ascii_lowercase();
    let mut account_reasons = Vec::with_capacity(accounts.len());

    for acct in &accounts {
        let reason = evaluate_account(
            acct,
            &model_lower,
            provider_cfg.max_percent,
            provider_cfg.max_usd,
            now_ms,
        );
        if reason.is_none() {
            // At least one healthy account under cap makes the Provider eligible.
            return ProviderBudgetVerdict::Allowed;
        }
        if let Some(r) = reason {
            account_reasons.push(r);
        }
    }

    ProviderBudgetVerdict::Blocked {
        reason: if account_reasons.is_empty() {
            format!("provider {lookup_id} has no eligible accounts")
        } else {
            account_reasons.join("; ")
        },
    }
}

fn evaluate_account(
    acct: &AccountUsage,
    model_lower: &str,
    pct_cap: Option<f64>,
    usd_cap: Option<f64>,
    now_ms: i64,
) -> Option<String> {
    let acct_id = acct.id.as_deref().unwrap_or("?");
    if acct.sign_in {
        return Some(format!("account {acct_id} requires sign-in"));
    }
    if let Some(problem) = acct.problem.as_deref()
        && !problem.trim().is_empty()
    {
        return Some(format!("account {acct_id} problem: {}", problem.trim()));
    }

    let mut hits = Vec::new();
    for window in &acct.windows {
        if !window_is_active(window, now_ms) || !window_applies_to_model(window, model_lower) {
            continue;
        }
        if let (Some(cap), Some(used)) = (pct_cap, window.used_percent)
            && used >= cap
        {
            let name = window
                .label
                .as_deref()
                .or(window.id.as_deref())
                .unwrap_or("window");
            hits.push(format!("{name} at {used}% >= {cap}%"));
        }
    }

    if let (Some(cap), Some(spent)) = (usd_cap, acct.balance.as_ref().and_then(|b| b.spent_usd))
        && spent >= cap
    {
        hits.push(format!("spend ${spent} >= ${cap}"));
    }

    if hits.is_empty() {
        None
    } else {
        Some(hits.join(", "))
    }
}

fn window_is_active(window: &UsageWindow, now_ms: i64) -> bool {
    match window.reset_at {
        Some(reset_ms) => reset_ms > now_ms,
        None => true,
    }
}

fn window_applies_to_model(window: &UsageWindow, model_lower: &str) -> bool {
    if !window.scoped {
        return true;
    }
    let window_label = window
        .label
        .as_deref()
        .or(window.id.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();

    const MODEL_FAMILIES: &[&str] = &[
        "opus", "sonnet", "haiku", "neon", "carbon", "codex", "gpt", "o3", "o4", "gemini", "pro",
        "flash",
    ];
    MODEL_FAMILIES
        .iter()
        .any(|family| window_label.contains(family) && model_lower.contains(family))
}
