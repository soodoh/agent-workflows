use thiserror::Error;

use crate::tracker::{ActorKind, Comment, Issue, WorkflowRole};

/// Multi-Operator trust policy generalizing legacy single-owner checks (`owner-comments.sh`,
/// `gate.sh` labeler provenance) uniformly across Local, GitHub, and Linear Trackers (ADR-0010).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustPolicy {
    pub trusted_operators: Vec<String>,
    pub agent_handles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrustViolation {
    #[error("issue does not have the 'ready-for-agent' workflow role")]
    NotReadyForAgent,
    #[error("missing role provenance for 'ready-for-agent' on issue '{issue_key}'")]
    MissingRoleProvenance { issue_key: String },
    #[error("'ready-for-agent' on '{issue_key}' was applied by untrusted actor '{actor}'")]
    UntrustedRoleActor { issue_key: String, actor: String },
    #[error(
        "issue '{issue_key}' was authored by untrusted actor '{author}', so only a trusted Operator may apply 'ready-for-agent' (was '{actor}')"
    )]
    UntrustedAuthorRequiresOperator {
        issue_key: String,
        author: String,
        actor: String,
    },
}

impl TrustPolicy {
    pub fn new(trusted_operators: Vec<String>, agent_handles: Vec<String>) -> Self {
        Self {
            trusted_operators,
            agent_handles,
        }
    }

    pub fn is_trusted_operator(&self, handle: &str) -> bool {
        self.trusted_operators
            .iter()
            .any(|op| same_handle(op, handle))
    }

    pub fn is_trusted_agent(&self, handle: &str) -> bool {
        self.agent_handles.iter().any(|a| same_handle(a, handle))
    }

    pub fn is_trusted_actor(&self, kind: ActorKind, handle: &str) -> bool {
        match kind {
            ActorKind::Human => self.is_trusted_operator(handle),
            ActorKind::Agent => self.is_trusted_agent(handle),
            ActorKind::System => false,
        }
    }

    /// Returns `true` strictly when the comment was authored by a human in `trusted_operators`
    /// and has NOT been edited by any other actor (`!comment.edited_by_other`).
    pub fn is_verified_operator_comment(&self, comment: &Comment) -> bool {
        comment.author_kind == ActorKind::Human
            && !comment.edited_by_other
            && self.is_trusted_operator(&comment.author_handle)
    }

    /// Verifies that `ready-for-agent` was applied by a trusted actor, and requires a human
    /// trusted Operator (not an agent) whenever the issue author is untrusted.
    pub fn can_trigger_ready_for_agent(&self, issue: &Issue) -> Result<(), TrustViolation> {
        if !issue.has_role(WorkflowRole::ReadyForAgent) {
            return Err(TrustViolation::NotReadyForAgent);
        }
        let Some(prov) = issue.role_provenance.get(&WorkflowRole::ReadyForAgent) else {
            return Err(TrustViolation::MissingRoleProvenance {
                issue_key: issue.key.to_string(),
            });
        };

        if !self.is_trusted_actor(prov.set_by_kind, &prov.set_by_handle) {
            return Err(TrustViolation::UntrustedRoleActor {
                issue_key: issue.key.to_string(),
                actor: prov.set_by_handle.clone(),
            });
        }

        let author_trusted = self.is_trusted_actor(issue.author_kind, &issue.author_handle);
        if !author_trusted
            && !(prov.set_by_kind == ActorKind::Human
                && self.is_trusted_operator(&prov.set_by_handle))
        {
            return Err(TrustViolation::UntrustedAuthorRequiresOperator {
                issue_key: issue.key.to_string(),
                author: issue.author_handle.clone(),
                actor: prov.set_by_handle.clone(),
            });
        }

        Ok(())
    }
}

pub fn same_handle(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}
