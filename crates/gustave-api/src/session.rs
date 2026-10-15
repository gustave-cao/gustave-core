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
        }
    }

    /// Sets the policy (builder).
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }
}
