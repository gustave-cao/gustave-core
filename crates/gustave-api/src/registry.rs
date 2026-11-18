use crate::batch::BATCH_OP;
use crate::created::{Created, collect_created};
use crate::session::{AuditEntry, Session};
use gustave_document::{CancelToken, Fault, codes};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use thiserror::Error;

/// Risk level of an operation, ordered for read < write < destructive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Risk {
    /// No persistent change.
    Read,
    /// Reversible change (undoable).
    Write,
    /// Removes data or is hard to reverse.
    Destructive,
    /// Network access.
    Network,
    /// Runs an external process.
    ExternalProcess,
}

/// An example invocation, shown in docs, `--help` and to language models.
#[derive(Debug, Clone, Serialize)]
pub struct Example {
    /// What the example does.
    pub description: String,
    /// Parameters.
    pub params: serde_json::Value,
}

/// Static description of an operation.
#[derive(Debug, Clone, Serialize)]
pub struct OperationSpec {
    /// Stable identifier, e.g. `core.object.create`.
    pub id: String,
    /// One-line summary.
    pub title: String,
    /// Detailed description (for humans and language models).
    pub description: String,
    /// Risk level.
    pub risk: Risk,
    /// JSON Schema of the parameters.
    pub params_schema: serde_json::Value,
    /// JSON Schema of the result.
    pub result_schema: serde_json::Value,
    /// Examples.
    pub examples: Vec<Example>,
}

/// Operation errors.
///
/// Decide on [`OpError::code`] (and the parameters of [`OpError::fault`]), never on the
/// text (ADR-0021): the English message is for logs, the command line and language
/// models, and may be reworded or translated at any time.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum OpError {
    /// Unknown operation id.
    #[error("unknown operation `{0}`")]
    UnknownOperation(String),
    /// Invalid parameters.
    #[error("invalid parameters for `{op}`: {fault}")]
    InvalidParams {
        /// Operation id.
        op: String,
        /// What is wrong: code ([`codes::OP_INVALID_PARAMS`] when nothing more
        /// specific), parameters and English description.
        fault: Fault,
    },
    /// Operation needs confirmation under the current policy.
    #[error("operation `{op}` ({risk:?}) requires confirmation under the current policy")]
    PermissionDenied {
        /// Operation id.
        op: String,
        /// Risk level.
        risk: Risk,
    },
    /// The call names a path or an object outside the session's project
    /// ([`crate::ProjectScope`], ADR-0016).
    #[error("operation `{op}` refused: out of the project scope ({violation}): {detail}")]
    OutOfScope {
        /// Operation id.
        op: String,
        /// Kind of violation.
        violation: crate::ScopeViolation,
        /// Offending value.
        detail: String,
    },
    /// The operation failed: code ([`codes::GENERIC`] when nothing more specific),
    /// parameters and English description.
    #[error("{0}")]
    Failed(Fault),
    /// A cancellable dry run was cancelled before it finished
    /// ([`Registry::preview_cancellable`]): a newer request superseded it. Nothing was
    /// applied.
    #[error("operation `{0}` cancelled")]
    Cancelled(String),
}

impl OpError {
    /// A failure without a specific code (or with the code of a [`Fault`] passed in).
    pub fn failed(e: impl Into<Fault>) -> Self {
        OpError::Failed(e.into())
    }

    /// A failure with a stable code (see [`gustave_document::codes`] and the codes of
    /// each application).
    pub fn coded(code: &str, message: impl Into<String>) -> Self {
        OpError::Failed(Fault::new(code, message))
    }

    /// Invalid parameters of `op`, without a specific code
    /// ([`codes::OP_INVALID_PARAMS`]).
    pub fn invalid(op: impl Into<String>, message: impl Into<String>) -> Self {
        OpError::InvalidParams {
            op: op.into(),
            fault: Fault::new(codes::OP_INVALID_PARAMS, message),
        }
    }

    /// Stable code of the error (ADR-0021): `op.unknown`, `op.permission_denied`,
    /// `op.out_of_scope`, `op.cancelled`, or the code of the carried [`Fault`].
    pub fn code(&self) -> &str {
        match self {
            OpError::UnknownOperation(_) => codes::OP_UNKNOWN,
            OpError::InvalidParams { fault, .. } | OpError::Failed(fault) => &fault.code,
            OpError::PermissionDenied { .. } => codes::OP_PERMISSION_DENIED,
            OpError::OutOfScope { .. } => codes::OP_OUT_OF_SCOPE,
            OpError::Cancelled(_) => codes::OP_CANCELLED,
        }
    }

    /// `true` when the error has this code.
    pub fn is(&self, code: &str) -> bool {
        self.code() == code
    }

    /// Structured view of the error, for an interface to word its own text: the code,
    /// the parameters (with `op` when the error names the operation) and the English
    /// message ([`std::fmt::Display`]).
    pub fn fault(&self) -> Fault {
        let message = self.to_string();
        match self {
            OpError::UnknownOperation(op) | OpError::Cancelled(op) => {
                Fault::new(self.code(), message).with("op", op.as_str())
            }
            OpError::InvalidParams { op, fault } => Fault {
                message,
                ..fault.clone()
            }
            .with("op", op.as_str()),
            OpError::PermissionDenied { op, risk } => Fault::new(self.code(), message)
                .with("op", op.as_str())
                .with("risk", serde_json::to_value(risk).unwrap_or_default()),
            OpError::OutOfScope {
                op,
                violation,
                detail,
            } => Fault::new(self.code(), message)
                .with("op", op.as_str())
                .with(
                    "violation",
                    serde_json::to_value(violation).unwrap_or_default(),
                )
                .with("detail", detail.as_str()),
            OpError::Failed(fault) => fault.clone(),
        }
    }
}

impl From<gustave_document::DocError> for OpError {
    fn from(e: gustave_document::DocError) -> Self {
        OpError::Failed(e.fault())
    }
}

impl From<Fault> for OpError {
    fn from(f: Fault) -> Self {
        OpError::Failed(f)
    }
}

/// An executable operation.
pub trait Operation: Send + Sync {
    /// Static description.
    fn spec(&self) -> &OperationSpec;
    /// Executes on a session with JSON parameters.
    fn run(
        &self,
        session: &mut Session,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError>;

    /// Executes with access to the registry that dispatched the call. The registry always
    /// calls this method; the default delegates to [`Operation::run`]. Operations that
    /// run other operations as one step (plugin operations returning a batch, ADR-0031)
    /// override it and use [`Registry::run_nested_batch`].
    fn run_with(
        &self,
        registry: &Registry,
        session: &mut Session,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError> {
        let _ = registry;
        self.run(session, params)
    }
}

type Handler<P, R> = dyn Fn(&mut Session, P) -> Result<R, OpError> + Send + Sync;

/// An operation defined from typed parameter/result structs and a closure.
pub struct TypedOp<P, R> {
    spec: OperationSpec,
    handler: Box<Handler<P, R>>,
}

impl<P, R> TypedOp<P, R>
where
    P: DeserializeOwned + schemars::JsonSchema + 'static,
    R: Serialize + schemars::JsonSchema + 'static,
{
    /// Creates a typed operation; schemas are derived from `P` and `R`.
    pub fn new(
        id: &str,
        title: &str,
        description: &str,
        risk: Risk,
        examples: Vec<(&str, serde_json::Value)>,
        handler: impl Fn(&mut Session, P) -> Result<R, OpError> + Send + Sync + 'static,
    ) -> Self {
        let schema = |s: schemars::schema::RootSchema| {
            serde_json::to_value(s).unwrap_or(serde_json::Value::Null)
        };
        Self {
            spec: OperationSpec {
                id: id.into(),
                title: title.into(),
                description: description.into(),
                risk,
                params_schema: schema(schemars::schema_for!(P)),
                result_schema: schema(schemars::schema_for!(R)),
                examples: examples
                    .into_iter()
                    .map(|(d, p)| Example {
                        description: d.into(),
                        params: p,
                    })
                    .collect(),
            },
            handler: Box::new(handler),
        }
    }
}

impl<P, R> Operation for TypedOp<P, R>
where
    P: DeserializeOwned + Send + Sync,
    R: Serialize + Send + Sync,
{
    fn spec(&self) -> &OperationSpec {
        &self.spec
    }

    fn run(
        &self,
        session: &mut Session,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError> {
        let params = if params.is_null() {
            serde_json::json!({})
        } else {
            params
        };
        let p: P = serde_json::from_value(params)
            .map_err(|e| OpError::invalid(self.spec.id.clone(), e.to_string()))?;
        let r = (self.handler)(session, p)?;
        serde_json::to_value(r).map_err(|e| OpError::failed(e.to_string()))
    }
}

/// Execution options.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExecOptions {
    /// Compute the result and the changes without keeping them.
    pub dry_run: bool,
    /// The user explicitly confirmed this call (bypasses the policy).
    pub confirmed: bool,
}

/// Result of an execution.
#[derive(Debug, Clone, Serialize)]
pub struct ExecResult {
    /// Operation id.
    pub op: String,
    /// Operation result.
    pub result: serde_json::Value,
    /// Semantic changes made to the document (human-readable).
    pub changes: Vec<String>,
    /// `true` if nothing was kept.
    pub dry_run: bool,
    /// Recompute errors after the operation: `(object, fault)` (code, parameters,
    /// English message; ADR-0021).
    pub errors: Vec<(String, Fault)>,
    /// What the operation created: the `created` field of its result, completed with the
    /// document objects that appeared (see [`Created`]).
    pub created: Vec<Created>,
}

/// The registry of operations.
#[derive(Default, Clone)]
pub struct Registry {
    ops: BTreeMap<String, Arc<dyn Operation>>,
}

impl Registry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an operation (replacing any with the same id).
    pub fn register(&mut self, op: impl Operation + 'static) {
        self.ops.insert(op.spec().id.clone(), Arc::new(op));
    }

    /// Registers an operation unless its id is already taken: an extension never
    /// replaces an operation of the core, of an application or of another plugin
    /// (ADR-0031). The refusal carries [`codes::PLUGIN_ID_CONFLICT`] with the `op`.
    pub fn try_register(&mut self, op: impl Operation + 'static) -> Result<(), OpError> {
        let id = op.spec().id.clone();
        if self.ops.contains_key(&id) {
            return Err(OpError::Failed(
                Fault::new(
                    codes::PLUGIN_ID_CONFLICT,
                    format!("operation `{id}` is already registered"),
                )
                .with("op", id.as_str()),
            ));
        }
        self.ops.insert(id, Arc::new(op));
        Ok(())
    }

    /// Runs `steps` as a `core.batch` **inside** the operation being executed: all or
    /// nothing, one undo step labelled `label`, `$from` references between steps. No
    /// policy check, recompute or audit here: the calling operation was authorized and
    /// the registry recomputes and audits it once. The caller checks the risk of each
    /// step ([`Registry::spec`]) and the project scope ([`Registry::confine`]) first.
    pub fn run_nested_batch(
        &self,
        session: &mut Session,
        label: Option<&str>,
        steps: &[crate::BatchStep],
    ) -> Result<serde_json::Value, OpError> {
        let mut params = serde_json::json!({ "steps": steps });
        if let Some(l) = label {
            params["label"] = serde_json::json!(l);
        }
        crate::batch::run(self, session, params)
    }

    /// Applies the session's project scope to the parameters of a call
    /// ([`crate::ProjectScope`], ADR-0016); unchanged without scope.
    pub fn confine(
        &self,
        session: &Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError> {
        crate::scope::confine_call(session, id, params)
    }

    /// Runs the handler of a **read** operation (risk [`Risk::Read`]) on the session: no
    /// recompute of the registry, no audit (the read is part of the calling operation).
    /// Refuses other risks with [`OpError::PermissionDenied`]. Answers the read callbacks
    /// of a plugin process during one of its operations (ADR-0031).
    pub fn run_read(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError> {
        let risk = self.op(id)?.spec().risk;
        if risk != Risk::Read {
            return Err(OpError::PermissionDenied {
                op: id.to_string(),
                risk,
            });
        }
        let params = crate::scope::confine_call(session, id, params)?;
        self.run_handler(session, id, params)
    }

    /// All operation specs, sorted by id.
    pub fn specs(&self) -> Vec<&OperationSpec> {
        self.ops.values().map(|o| o.spec()).collect()
    }

    /// Spec of one operation.
    pub fn spec(&self, id: &str) -> Option<&OperationSpec> {
        self.ops.get(id).map(|o| o.spec())
    }

    fn op(&self, id: &str) -> Result<&Arc<dyn Operation>, OpError> {
        self.ops
            .get(id)
            .ok_or_else(|| OpError::UnknownOperation(id.to_string()))
    }

    /// Risk levels a call needs: the operation's own risk, or for `core.batch` the risk of
    /// every step. Fails on unknown operations and invalid batches.
    pub fn required_risks(
        &self,
        id: &str,
        params: &serde_json::Value,
    ) -> Result<Vec<(String, Risk)>, OpError> {
        let op = self.op(id)?;
        if id != BATCH_OP {
            return Ok(vec![(id.to_string(), op.spec().risk)]);
        }
        let batch = crate::batch::parse(params)?;
        batch
            .steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                crate::batch::check_step(i, &step.op)?;
                let risk = self.op(&step.op)?.spec().risk;
                Ok((step.op.clone(), risk))
            })
            .collect()
    }

    /// Checks the policy; returns the highest risk of the call (recorded in the audit log).
    fn authorize(
        &self,
        session: &Session,
        id: &str,
        params: &serde_json::Value,
        confirmed: bool,
    ) -> Result<Risk, OpError> {
        let risks = self.required_risks(id, params)?;
        let declared = self.op(id)?.spec().risk;
        let mut max = declared;
        for (step, risk) in risks {
            max = max.max(risk);
            if !confirmed && !session.policy.allows(risk) {
                return Err(OpError::PermissionDenied {
                    op: if step == id {
                        step
                    } else {
                        format!("{id} → {step}")
                    },
                    risk,
                });
            }
        }
        Ok(max)
    }

    /// Runs an operation's handler (no recompute, no audit). `core.batch` is run by the
    /// registry itself.
    pub(crate) fn run_handler(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, OpError> {
        if id == BATCH_OP {
            return crate::batch::run(self, session, params);
        }
        let op = self.op(id)?;
        if session.doc.rollback().is_none()
            || session.features.insert_hooks().is_empty()
            || op.spec().risk == Risk::Read
            || id.starts_with("core.history.")
        {
            return op.run_with(self, session, params);
        }
        // Barre de reprise remontée : les objets créés sont insérés au milieu de l'arbre ;
        // les crochets d'insertion (raccorder une chaîne de fonctions…) s'appliquent dans
        // le même pas d'annulation que l'opération.
        let before: std::collections::HashSet<gustave_document::ObjectId> =
            session.doc.objects().map(|o| o.id).collect();
        let mark = session.doc.begin_group();
        let outcome = op.run_with(self, session, params).and_then(|r| {
            let created: Vec<gustave_document::ObjectId> = session
                .doc
                .objects()
                .filter(|o| !before.contains(&o.id))
                .map(|o| o.id)
                .collect();
            let origin = session.origin.clone();
            session
                .features
                .run_insert_hooks(&mut session.doc, &created, &origin)?;
            Ok(r)
        });
        match outcome {
            Ok(r) => {
                session.doc.commit_group_merged(mark)?;
                Ok(r)
            }
            Err(e) => {
                session.doc.abort_group(mark)?;
                Err(e)
            }
        }
    }

    /// Executes an operation with permission checks, optional dry run, recompute and audit.
    pub fn execute(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        opts: ExecOptions,
    ) -> Result<ExecResult, OpError> {
        let declared = self.op(id)?.spec().risk;
        // Portée du projet d'abord (chemins confinés, identifiants étrangers refusés), puis
        // politique (ADR-0016).
        let checked = crate::scope::confine_call(session, id, params.clone()).and_then(|p| {
            self.authorize(session, id, &p, opts.confirmed)
                .map(|risk| (risk, p))
        });
        let (risk, outcome) = match checked {
            Ok((risk, p)) => {
                let outer = std::mem::replace(&mut session.confirmed, opts.confirmed);
                let out = self.run_inner(session, id, p, opts);
                session.confirmed = outer;
                (risk, out)
            }
            Err(e) => (declared, Err(e)),
        };
        session.record_audit(audit_entry(
            session,
            id,
            risk,
            params,
            opts.dry_run,
            &outcome,
            false,
        ));
        outcome
    }

    /// Runs several operations as **one** undoable transaction (`core.batch`): all or
    /// nothing, a single recompute and a single audit entry listing every step.
    pub fn batch(
        &self,
        session: &mut Session,
        label: Option<&str>,
        steps: &[(&str, serde_json::Value)],
        opts: ExecOptions,
    ) -> Result<ExecResult, OpError> {
        let steps: Vec<serde_json::Value> = steps
            .iter()
            .map(|(op, p)| serde_json::json!({"op": op, "params": p}))
            .collect();
        let mut params = serde_json::json!({ "steps": steps });
        if let Some(l) = label {
            params["label"] = serde_json::json!(l);
        }
        self.execute(session, BATCH_OP, params, opts)
    }

    /// Dry run that also returns the resulting (recomputed) document, e.g. to draw a ghost
    /// preview. Permission checks and audit apply as for [`Registry::execute`]: one audit
    /// entry per call. Use it for previews requested by agents, scripts or an explicit
    /// "Preview" button.
    pub fn preview(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        self.preview_impl(session, id, params, false, &CancelToken::new())
    }

    /// Preview for continuous interaction (ghost while the mouse moves, live drag): same as
    /// [`Registry::preview`], but consecutive interactive previews of the same operation
    /// from a human interface origin (`gui`) are coalesced into **one** audit entry
    /// (`repeat` counts them, the last parameters are kept). Nothing is ever applied by a
    /// preview, and the final commit goes through [`Registry::execute`] with its own entry.
    /// Agents and scripts (any other origin) keep one entry per call.
    pub fn preview_interactive(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        self.preview_impl(session, id, params, true, &CancelToken::new())
    }

    /// [`Registry::preview`] (or [`Registry::preview_interactive`] when `interactive`) that
    /// can be abandoned: `cancel` is checked before the operation runs and between the
    /// objects of the recomputes, and a cancelled preview returns [`OpError::Cancelled`].
    /// Used by interfaces that compute previews in the background and only want the
    /// latest one (pointer drag): stale requests are cancelled instead of computed.
    ///
    /// A cancelled preview applies nothing; it is not recorded in the audit log when the
    /// origin is a human interface ([`crate::origin_allows_coalescing`]), and recorded as
    /// failed otherwise.
    pub fn preview_cancellable(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        interactive: bool,
        cancel: &CancelToken,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        self.preview_impl(session, id, params, interactive, cancel)
    }

    fn preview_impl(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        interactive: bool,
        cancel: &CancelToken,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        let declared = self.op(id)?.spec().risk;
        let checked = crate::scope::confine_call(session, id, params.clone())
            .and_then(|p| self.authorize(session, id, &p, false).map(|risk| (risk, p)));
        let outcome = match checked {
            Ok((risk, p)) => self.dry_run(session, id, p, cancel).map(|r| (risk, r)),
            Err(e) => Err(e),
        };
        if matches!(outcome, Err(OpError::Cancelled(_)))
            && crate::session::origin_allows_coalescing(&session.origin)
        {
            // Aperçu de l'interface abandonné au profit d'un plus récent : rien n'a été
            // montré ni appliqué, l'audit ne garde que les aperçus menés à terme.
            return outcome.map(|(_, r)| r);
        }
        let risk = outcome.as_ref().map_or(declared, |(r, _)| *r);
        let audited = outcome.as_ref().map(|_| ()).map_err(Clone::clone);
        session.record_audit(audit_entry(
            session,
            id,
            risk,
            params,
            true,
            &audited,
            interactive,
        ));
        outcome.map(|(_, r)| r)
    }

    /// Runs the operation on a dry-run copy of the session and recomputes the copy.
    fn dry_run(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        cancel: &CancelToken,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        let cancelled = || OpError::Cancelled(id.to_string());
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        // Recalcul en place d'abord (ce ne sont que des caches) : la copie part d'un document
        // à jour et seul ce que l'opération touche est recalculé — sinon chaque aperçu
        // recalculerait à nouveau les objets sales du document d'origine.
        if session
            .doc
            .recompute_cancellable(&session.features, cancel)
            .cancelled
        {
            return Err(cancelled());
        }
        // Copie bon marché : objets, sorties et historique sont partagés (`Arc`).
        let mut scratch = session.dry_run_copy();
        let (result, journal) = self.run_journaled(&mut scratch, id, params);
        let result = result?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let report = scratch.doc.recompute_cancellable(&scratch.features, cancel);
        if report.cancelled {
            return Err(cancelled());
        }
        let (changes, created) = journal.report(&result, &scratch.doc);
        Ok((
            ExecResult {
                op: id.to_string(),
                created,
                result,
                changes,
                dry_run: true,
                errors: report.errors,
            },
            scratch.doc,
        ))
    }

    /// Runs a handler while journaling the document changes ([`Journaled`]).
    fn run_journaled(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> (Result<serde_json::Value, OpError>, Journaled) {
        let meta = session.doc.meta.clone();
        let mark = session.doc.begin_journal();
        let result = self.run_handler(session, id, params);
        let entries = session.doc.end_journal(mark);
        (result, Journaled { meta, entries })
    }

    fn run_inner(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        opts: ExecOptions,
    ) -> Result<ExecResult, OpError> {
        if opts.dry_run {
            return self
                .dry_run(session, id, params, &CancelToken::new())
                .map(|(r, _)| r);
        }
        // Pas de copie du document : les changements sont déduits du journal des `Change`s
        // appliqués par l'opération (même résultat qu'un diff complet avant/après).
        let depth = session.doc.undo_depth();
        let call_params = (!id.starts_with("core.history.")).then(|| params.clone());
        let (result, journal) = self.run_journaled(session, id, params);
        let result = result?;
        let report = session.doc.recompute(&session.features);
        let (changes, created) = journal.report(&result, &session.doc);
        // Pas d'annulation structuré (R-403) : l'interface rédige son libellé à partir de
        // l'opération et de ses paramètres, pas du libellé anglais.
        let one_step = session.doc.undo_depth() == depth + 1 && !session.doc.in_group();
        if let (Some(params), true) = (call_params, one_step) {
            session.doc.describe_last_step(gustave_document::OpCall {
                op: id.to_string(),
                params,
                created: created.iter().filter_map(|c| c.name.clone()).collect(),
            });
        }
        Ok(ExecResult {
            op: id.to_string(),
            created,
            result,
            changes,
            dry_run: false,
            errors: report.errors,
        })
    }
}

/// What an operation changed, recorded while it ran: the metadata before it and the
/// journal of the applied changes ([`gustave_document::Document::begin_journal`]).
struct Journaled {
    meta: gustave_document::Metadata,
    entries: Option<Vec<gustave_document::JournalEntry>>,
}

impl Journaled {
    /// Human-readable changes (as [`gustave_vcs::diff`] of the documents before and after)
    /// and created objects.
    fn report(
        &self,
        result: &serde_json::Value,
        after: &gustave_document::Document,
    ) -> (Vec<String>, Vec<Created>) {
        let Some(entries) = &self.entries else {
            // Journal perdu : le document a été remplacé pendant l'opération (aucune
            // opération ne le fait aujourd'hui). On le signale plutôt que de se taire.
            return (
                vec!["~ document replaced".to_string()],
                collect_created(result, |_| true, after),
            );
        };
        let changes = gustave_vcs::diff_journal(&self.meta, entries, after)
            .iter()
            .map(ToString::to_string)
            .collect();
        let mut existed: std::collections::HashMap<gustave_document::ObjectId, bool> =
            std::collections::HashMap::new();
        for e in entries {
            if let Some(id) = e.change.touched() {
                existed.entry(id).or_insert(e.before.is_some());
            }
        }
        let created = collect_created(
            result,
            |id| existed.get(&id).copied().unwrap_or(true),
            after,
        );
        (changes, created)
    }
}

fn audit_entry<T>(
    session: &Session,
    id: &str,
    risk: Risk,
    params: serde_json::Value,
    dry_run: bool,
    outcome: &Result<T, OpError>,
    interactive: bool,
) -> AuditEntry {
    AuditEntry {
        op: id.to_string(),
        risk,
        origin: session.origin.clone(),
        params,
        dry_run,
        outcome: match outcome {
            Ok(_) => "ok".into(),
            Err(e) => e.to_string(),
        },
        interactive,
        repeat: 0,
    }
}
