use crate::Risk;
use gustave_document::{Document, FeatureRegistry};
use serde::Serialize;

/// Which operations may run without explicit confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy {
    /// Highest risk level allowed without confirmation among read/write/destructive.
    pub max_risk: Risk,
    /// Network operations allowed without confirmation.
    pub allow_network: bool,
    /// External processes allowed without confirmation.
    pub allow_external_process: bool,
}

impl Policy {
    /// Read-only profile.
    pub const READ_ONLY: Policy = Policy {
        max_risk: Risk::Read,
        allow_network: false,
        allow_external_process: false,
    };
    /// Default interactive profile: reads and writes, destructive operations need confirmation.
    pub const WRITE: Policy = Policy {
        max_risk: Risk::Write,
        allow_network: false,
        allow_external_process: false,
    };
    /// Everything allowed (scripts the user trusts).
    pub const TRUSTED: Policy = Policy {
        max_risk: Risk::Destructive,
        allow_network: true,
        allow_external_process: true,
    };

    /// Returns `true` if an operation of this risk may run without confirmation.
    pub fn allows(&self, risk: Risk) -> bool {
        match risk {
            Risk::Network => self.allow_network,
            Risk::ExternalProcess => self.allow_external_process,
            r => r <= self.max_risk,
        }
    }
}

impl Default for Policy {
    fn default() -> Self {
        Policy::WRITE
    }
}

/// One audit log entry.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    /// Operation id.
    pub op: String,
    /// Risk level.
    pub risk: Risk,
    /// Who called (`cli`, `mcp`, `gui`, `ai:<provider>`…).
    pub origin: String,
    /// Parameters as received.
    pub params: serde_json::Value,
    /// Dry run?
    pub dry_run: bool,
    /// Outcome (`ok` or the error message).
    pub outcome: String,
    /// Interactive preview from a human-driven interface
    /// ([`crate::Registry::preview_interactive`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive: bool,
    /// Number of further identical-kind interactive previews coalesced into this entry
    /// (same operation, same origin, consecutive); `params` and `outcome` are those of the
    /// last one.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub repeat: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Origins whose interactive previews may be coalesced in the audit log: only a human
/// driving the graphical interface (`gui`, `gui:<detail>`). Every other origin — language
/// models and agents (`ai:<provider>`, `mcp`), scripts (`cli`, `python`) — is audited call
/// by call, even for previews (liste blanche : une origine inconnue reste auditée).
pub fn origin_allows_coalescing(origin: &str) -> bool {
    origin == "gui" || origin.starts_with("gui:")
}

/// State an operation works on: a document, the feature registry, a policy and the audit log.
pub struct Session {
    /// The document.
    pub doc: Document,
    /// Feature evaluators used by recompute.
    pub features: FeatureRegistry,
    /// Permission policy.
    pub policy: Policy,
    /// Caller identity, recorded in transactions and the audit log.
    pub origin: String,
    /// Audit log of this session.
    pub audit: Vec<AuditEntry>,
    /// `true` while an operation runs as a dry run (preview): operations with side effects
    /// outside the document (writing files, network) must not perform them.
    pub dry_run: bool,
    /// Project the session is confined to (paths, object ids), checked by the registry
    /// before every call; `None`: unconfined (the user's own CLI or GUI). See
    /// [`crate::ProjectScope`] (ADR-0016).
    pub scope: Option<std::sync::Arc<crate::ProjectScope>>,
    /// `true` while the registry runs a call the user explicitly confirmed
    /// ([`crate::ExecOptions::confirmed`]); reset after the call. Operations that run
    /// steps decided at run time (plugin batches, ADR-0031) use it: the confirmation
    /// covers those steps.
    pub confirmed: bool,
}

impl Session {
    /// Creates a session on a document.
    pub fn new(doc: Document, origin: impl Into<String>) -> Self {
        Self {
            doc,
            features: FeatureRegistry::default(),
            policy: Policy::default(),
            origin: origin.into(),
            audit: Vec::new(),
            dry_run: false,
            scope: None,
            confirmed: false,
        }
    }

    /// A copy of this session for a dry run: same document (history shared cheaply), features,
    /// policy and origin, empty audit log, `dry_run` set.
    pub fn dry_run_copy(&self) -> Session {
        Session {
            doc: self.doc.clone(),
            features: self.features.clone(),
            policy: self.policy,
            origin: self.origin.clone(),
            audit: Vec::new(),
            dry_run: true,
            scope: self.scope.clone(),
            confirmed: self.confirmed,
        }
    }

    /// Appends an audit entry. An interactive preview (`entry.interactive`) following an
    /// interactive preview of the same operation from the same origin is coalesced into it
    /// (`repeat` incremented, last parameters and outcome kept) when both succeeded or both
    /// failed, only for human interface origins ([`origin_allows_coalescing`]).
    pub fn record_audit(&mut self, entry: AuditEntry) {
        if entry.interactive && entry.dry_run && origin_allows_coalescing(&entry.origin) {
            if let Some(last) = self.audit.last_mut() {
                // Succès et échecs ne sont pas mélangés : une série d'aperçus refusés reste
                // distincte d'une série acceptée.
                if last.interactive
                    && last.dry_run
                    && last.op == entry.op
                    && last.origin == entry.origin
                    && (last.outcome == "ok") == (entry.outcome == "ok")
                {
                    last.repeat = last.repeat.saturating_add(1);
                    last.params = entry.params;
                    last.outcome = entry.outcome;
                    last.risk = last.risk.max(entry.risk);
                    return;
                }
            }
        }
        self.audit.push(entry);
    }

    /// Sets the policy (builder).
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }
}
