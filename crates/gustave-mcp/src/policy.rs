//! Permissions of language models connected through MCP (ADR-0043).
//!
//! Conception (français) :
//! - la politique est **réglée par l'utilisateur seul** : dans l'interface (Poncelet,
//!   Ctrl+K « Autorisations de l'IA »), ou par `--profile` en mode sans interface. Aucun
//!   outil MCP ne la modifie ; `permissions_get` la lit seulement ;
//! - cinq réglages, un par niveau de risque du registre : la lecture est toujours permise,
//!   l'écriture, les destructions, le réseau et les processus externes se règlent un par
//!   un ; plus une liste d'opérations **toujours autorisées** et une liste d'opérations
//!   **interdites** (identifiants exacts ou préfixes `design.*`). L'interdiction l'emporte ;
//! - ce qui dépasse la politique n'est pas refusé d'office : l'interface demande à
//!   l'utilisateur (une fois, toujours pour cette session, refuser). Les accords « pour
//!   cette session » vivent en mémoire ([`SharedPolicy`]) et disparaissent à la fermeture ;
//! - aucune donnée venue du modèle n'intervient dans la décision : seuls l'identifiant de
//!   l'opération, les risques que le registre lui attribue (étapes d'un lot comprises) et
//!   les réglages de l'utilisateur comptent.

use gustave_api::{Policy, Risk};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

/// What a language model may do without asking (ADR-0043). Reads are always allowed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiPolicy {
    /// Undoable writes in a document.
    pub write: bool,
    /// Destructive operations (deleting objects, discarding unsaved changes…).
    pub destructive: bool,
    /// Network access.
    pub network: bool,
    /// Starting external processes.
    pub external_process: bool,
    /// Operations always allowed without asking (ids, or prefixes ending with `*`).
    pub allow: Vec<String>,
    /// Operations always refused (ids, or prefixes ending with `*`); wins over
    /// everything else.
    pub deny: Vec<String>,
}

impl Default for AiPolicy {
    fn default() -> Self {
        Self::interactive()
    }
}

/// A named starting point of the permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Reads only.
    ReadOnly,
    /// Reads and undoable writes; the rest asks (default).
    Interactive,
    /// Everything allowed.
    Trusted,
}

impl AiPolicy {
    /// Reads only: every write asks.
    pub fn read_only() -> Self {
        Self {
            write: false,
            destructive: false,
            network: false,
            external_process: false,
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    /// Reads and undoable writes; destructive, network and external operations ask.
    pub fn interactive() -> Self {
        Self {
            write: true,
            ..Self::read_only()
        }
    }

    /// Everything allowed without asking.
    pub fn trusted() -> Self {
        Self {
            write: true,
            destructive: true,
            network: true,
            external_process: true,
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    /// The policy of a profile.
    pub fn from_profile(p: Profile) -> Self {
        match p {
            Profile::ReadOnly => Self::read_only(),
            Profile::Interactive => Self::interactive(),
            Profile::Trusted => Self::trusted(),
        }
    }

    /// The profile this policy matches, if any (lists ignored).
    pub fn profile(&self) -> Option<Profile> {
        [Profile::ReadOnly, Profile::Interactive, Profile::Trusted]
            .into_iter()
            .find(|p| {
                let q = Self::from_profile(*p);
                (q.write, q.destructive, q.network, q.external_process)
                    == (
                        self.write,
                        self.destructive,
                        self.network,
                        self.external_process,
                    )
            })
    }

    /// Is this risk level allowed without asking?
    pub fn allows_risk(&self, risk: Risk) -> bool {
        match risk {
            Risk::Read => true,
            Risk::Write => self.write,
            // Une destruction suppose l'écriture.
            Risk::Destructive => self.write && self.destructive,
            Risk::Network => self.network,
            Risk::ExternalProcess => self.external_process,
        }
    }

    /// The registry policy matching these settings (checked again by the registry).
    pub fn session_policy(&self) -> Policy {
        Policy {
            max_risk: if !self.write {
                Risk::Read
            } else if self.destructive {
                Risk::Destructive
            } else {
                Risk::Write
            },
            allow_network: self.network,
            allow_external_process: self.external_process,
        }
    }

    /// Is `op` in the deny list?
    pub fn denies(&self, op: &str) -> bool {
        self.deny.iter().any(|p| matches_pattern(p, op))
    }

    /// Is `op` in the allow list?
    pub fn allows_op(&self, op: &str) -> bool {
        self.allow.iter().any(|p| matches_pattern(p, op))
    }

    /// Removes blank entries and surrounding spaces from the lists.
    pub fn normalized(mut self) -> Self {
        let clean = |v: &mut Vec<String>| {
            for s in v.iter_mut() {
                *s = s.trim().to_string();
            }
            v.retain(|s| !s.is_empty());
            v.dedup();
        };
        clean(&mut self.allow);
        clean(&mut self.deny);
        self
    }
}

/// `design.extrude` matches `design.extrude`, `design.*` and `*`.
pub fn matches_pattern(pattern: &str, op: &str) -> bool {
    let pattern = pattern.trim();
    match pattern.strip_suffix('*') {
        Some(prefix) => op.starts_with(prefix),
        None => pattern == op,
    }
}

/// Outcome of the policy for one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Runs without asking.
    Allow,
    /// The user must confirm: the first step beyond the policy and its risk.
    Ask {
        /// Operation (or step of a batch) that needs the confirmation.
        op: String,
        /// Its risk.
        risk: Risk,
    },
    /// Refused by the deny list.
    Deny {
        /// The denied operation (or step).
        op: String,
    },
}

/// Answer of the user to a confirmation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Confirmation {
    /// Allowed for this call only.
    Once,
    /// Allowed for this operation until the application closes.
    Session,
    /// Refused.
    Deny,
    /// Nobody can answer (no interface, the application is closing, no answer in time).
    Unavailable,
}

/// A confirmation asked to the user.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfirmRequest {
    /// Client that asks (`claude-code`…), as it named itself.
    pub client: String,
    /// Operation called.
    pub op: String,
    /// Step of the call that exceeds the policy (`op` itself, or a step of a batch).
    pub step: String,
    /// Risk of that step.
    pub risk: Risk,
    /// Name of the target document.
    pub document: String,
    /// Parameters of the call (shown to the user, truncated by the interface).
    pub params: serde_json::Value,
}

/// State of the permissions shared by the interface and the server threads.
#[derive(Debug, Default)]
pub struct PolicyState {
    /// Settings of the user.
    pub policy: AiPolicy,
    /// Operations allowed « always for this session ».
    pub grants: BTreeSet<String>,
}

/// Permissions shared between the interface (which changes them) and the MCP server
/// (which only reads them and adds session grants after a confirmation).
#[derive(Debug, Clone, Default)]
pub struct SharedPolicy(Arc<Mutex<PolicyState>>);

impl SharedPolicy {
    /// Shared state starting with `policy`.
    pub fn new(policy: AiPolicy) -> Self {
        Self(Arc::new(Mutex::new(PolicyState {
            policy: policy.normalized(),
            grants: BTreeSet::new(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, PolicyState> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The current settings.
    pub fn policy(&self) -> AiPolicy {
        self.lock().policy.clone()
    }

    /// The session grants.
    pub fn grants(&self) -> Vec<String> {
        self.lock().grants.iter().cloned().collect()
    }

    /// Replaces the settings. **Interface only**: no MCP tool calls it.
    pub fn set_policy(&self, policy: AiPolicy) {
        self.lock().policy = policy.normalized();
    }

    /// Withdraws a session grant (interface).
    pub fn revoke(&self, op: &str) {
        self.lock().grants.remove(op);
    }

    /// Withdraws every session grant (interface).
    pub fn revoke_all(&self) {
        self.lock().grants.clear();
    }

    pub(crate) fn grant(&self, op: &str) {
        self.lock().grants.insert(op.to_string());
    }

    /// Decides a call made of `steps` (operation id and risk of each step; one step for
    /// a plain operation) for operation `op`. `dry_run`: previews of reads, writes and
    /// destructive operations run without asking (nothing is applied, ADR-0014).
    pub fn decide(&self, op: &str, steps: &[(String, Risk)], dry_run: bool) -> Decision {
        let st = self.lock();
        let p = &st.policy;
        if p.denies(op) {
            return Decision::Deny { op: op.to_string() };
        }
        if let Some((s, _)) = steps.iter().find(|(s, _)| p.denies(s)) {
            return Decision::Deny { op: s.clone() };
        }
        for (step, risk) in steps {
            let previewable = dry_run && *risk <= Risk::Destructive;
            let ok = previewable
                || p.allows_risk(*risk)
                || p.allows_op(step)
                || st.grants.contains(step)
                // Accord donné au lot entier (« toujours pour cette session »).
                || (step != op && (p.allows_op(op) || st.grants.contains(op)) && *risk <= Risk::Destructive);
            if !ok {
                return Decision::Ask {
                    op: step.clone(),
                    risk: *risk,
                };
            }
        }
        Decision::Allow
    }

    /// Records the answer of the user: a session grant for [`Confirmation::Session`].
    /// Returns `true` when the call may run.
    pub fn apply_confirmation(&self, step: &str, answer: Confirmation) -> bool {
        match answer {
            Confirmation::Once => true,
            Confirmation::Session => {
                self.grant(step);
                true
            }
            Confirmation::Deny | Confirmation::Unavailable => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(v: &[(&str, Risk)]) -> Vec<(String, Risk)> {
        v.iter().map(|(s, r)| (s.to_string(), *r)).collect()
    }

    #[test]
    fn profiles_and_risks() {
        let p = AiPolicy::read_only();
        assert!(p.allows_risk(Risk::Read) && !p.allows_risk(Risk::Write));
        assert_eq!(p.profile(), Some(Profile::ReadOnly));
        assert_eq!(AiPolicy::default().profile(), Some(Profile::Interactive));
        let t = AiPolicy::trusted();
        assert!(t.allows_risk(Risk::Network) && t.allows_risk(Risk::ExternalProcess));
        assert_eq!(t.session_policy(), Policy::TRUSTED);
        assert_eq!(AiPolicy::interactive().session_policy(), Policy::WRITE);
        assert_eq!(AiPolicy::read_only().session_policy(), Policy::READ_ONLY);
        // Destruction sans écriture : non permise.
        let odd = AiPolicy {
            destructive: true,
            ..AiPolicy::read_only()
        };
        assert!(!odd.allows_risk(Risk::Destructive));
        assert_eq!(odd.profile(), None);
    }

    #[test]
    fn decisions_follow_the_settings_and_lists() {
        let s = SharedPolicy::new(AiPolicy::interactive());
        let write = steps(&[("core.parameter.set", Risk::Write)]);
        let del = steps(&[("core.object.delete", Risk::Destructive)]);
        assert_eq!(
            s.decide("core.parameter.set", &write, false),
            Decision::Allow
        );
        assert_eq!(
            s.decide("core.object.delete", &del, false),
            Decision::Ask {
                op: "core.object.delete".into(),
                risk: Risk::Destructive
            }
        );
        assert_eq!(s.decide("core.object.delete", &del, true), Decision::Allow);
        // Accord pour la session.
        assert!(s.apply_confirmation("core.object.delete", Confirmation::Session));
        assert_eq!(s.decide("core.object.delete", &del, false), Decision::Allow);
        assert_eq!(s.grants(), vec!["core.object.delete".to_string()]);
        s.revoke_all();
        assert!(!s.apply_confirmation("core.object.delete", Confirmation::Deny));
        assert!(!s.apply_confirmation("x", Confirmation::Unavailable));
        assert!(s.grants().is_empty());
        // Listes : l'interdiction l'emporte, préfixes acceptés.
        s.set_policy(AiPolicy {
            allow: vec![" core.object.* ".into(), "".into()],
            deny: vec!["core.parameter.set".into()],
            ..AiPolicy::interactive()
        });
        assert_eq!(s.policy().allow, vec!["core.object.*".to_string()]);
        assert_eq!(s.decide("core.object.delete", &del, false), Decision::Allow);
        assert_eq!(
            s.decide("core.parameter.set", &write, false),
            Decision::Deny {
                op: "core.parameter.set".into()
            }
        );
        // Étape interdite dans un lot.
        let batch = steps(&[
            ("core.object.rename", Risk::Write),
            ("core.parameter.set", Risk::Write),
        ]);
        assert!(matches!(
            s.decide("core.batch", &batch, false),
            Decision::Deny { op } if op == "core.parameter.set"
        ));
        // Le réseau n'est jamais permis par un aperçu.
        let net = steps(&[("ext.fetch", Risk::Network)]);
        assert!(matches!(
            s.decide("ext.fetch", &net, true),
            Decision::Ask { .. }
        ));
        assert!(matches_pattern("*", "anything"));
    }
}
