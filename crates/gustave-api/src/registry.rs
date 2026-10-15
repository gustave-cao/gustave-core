use crate::session::{AuditEntry, Session};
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
#[derive(Debug, Clone, PartialEq, Error)]
pub enum OpError {
    /// Unknown operation id.
    #[error("unknown operation `{0}`")]
    UnknownOperation(String),
    /// Invalid parameters.
    #[error("invalid parameters for `{op}`: {message}")]
    InvalidParams {
        /// Operation id.
        op: String,
        /// Description.
        message: String,
    },
    /// Operation needs confirmation under the current policy.
    #[error("operation `{op}` ({risk:?}) requires confirmation under the current policy")]
    PermissionDenied {
        /// Operation id.
        op: String,
        /// Risk level.
        risk: Risk,
    },
    /// The operation failed.
    #[error("{0}")]
    Failed(String),
}

impl From<gustave_document::DocError> for OpError {
    fn from(e: gustave_document::DocError) -> Self {
        OpError::Failed(e.to_string())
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
        let p: P = serde_json::from_value(params).map_err(|e| OpError::InvalidParams {
            op: self.spec.id.clone(),
            message: e.to_string(),
        })?;
        let r = (self.handler)(session, p)?;
        serde_json::to_value(r).map_err(|e| OpError::Failed(e.to_string()))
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
    /// Recompute errors after the operation: `(object, message)`.
    pub errors: Vec<(String, String)>,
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

    /// All operation specs, sorted by id.
    pub fn specs(&self) -> Vec<&OperationSpec> {
        self.ops.values().map(|o| o.spec()).collect()
    }

    /// Spec of one operation.
    pub fn spec(&self, id: &str) -> Option<&OperationSpec> {
        self.ops.get(id).map(|o| o.spec())
    }

    /// Executes an operation with permission checks, optional dry run, recompute and audit.
    pub fn execute(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
        opts: ExecOptions,
    ) -> Result<ExecResult, OpError> {
        let op = self
            .ops
            .get(id)
            .ok_or_else(|| OpError::UnknownOperation(id.to_string()))?;
        let risk = op.spec().risk;
        let outcome = if !opts.confirmed && !session.policy.allows(risk) {
            Err(OpError::PermissionDenied {
                op: id.to_string(),
                risk,
            })
        } else {
            self.run_inner(session, op.as_ref(), params.clone(), opts)
        };
        session.audit.push(AuditEntry {
            op: id.to_string(),
            risk,
            origin: session.origin.clone(),
            params,
            dry_run: opts.dry_run,
            outcome: match &outcome {
                Ok(_) => "ok".into(),
                Err(e) => e.to_string(),
            },
        });
        outcome
    }

    /// Dry run that also returns the resulting (recomputed) document, e.g. to draw a ghost
    /// preview. Permission checks and audit apply as for [`Registry::execute`].
    pub fn preview(
        &self,
        session: &mut Session,
        id: &str,
        params: serde_json::Value,
    ) -> Result<(ExecResult, gustave_document::Document), OpError> {
        let op = self
            .ops
            .get(id)
            .ok_or_else(|| OpError::UnknownOperation(id.to_string()))?;
        let risk = op.spec().risk;
        if !session.policy.allows(risk) {
            return Err(OpError::PermissionDenied {
                op: id.to_string(),
                risk,
            });
        }
        let mut scratch = Session {
            doc: session.doc.clone(),
            features: session.features.clone(),
            policy: session.policy,
            origin: session.origin.clone(),
            audit: Vec::new(),
            dry_run: true,
        };
        let before = session.doc.clone();
        let outcome = op.run(&mut scratch, params.clone());
        session.audit.push(AuditEntry {
            op: id.to_string(),
            risk,
            origin: session.origin.clone(),
            params,
            dry_run: true,
            outcome: match &outcome {
                Ok(_) => "ok".into(),
                Err(e) => e.to_string(),
            },
        });
        let result = outcome?;
        let report = scratch.doc.recompute(&scratch.features);
        Ok((
            ExecResult {
                op: id.to_string(),
                result,
                changes: changes(&before, &scratch.doc),
                dry_run: true,
                errors: report.errors,
            },
            scratch.doc,
        ))
    }

    fn run_inner(
        &self,
        session: &mut Session,
        op: &dyn Operation,
        params: serde_json::Value,
        opts: ExecOptions,
    ) -> Result<ExecResult, OpError> {
        let before = session.doc.clone();
        if opts.dry_run {
            let mut scratch = Session {
                doc: session.doc.clone(),
                features: session.features.clone(),
                policy: session.policy,
                origin: session.origin.clone(),
                audit: Vec::new(),
                dry_run: true,
            };
            let result = op.run(&mut scratch, params)?;
            let report = scratch.doc.recompute(&scratch.features);
            return Ok(ExecResult {
                op: op.spec().id.clone(),
                result,
                changes: changes(&before, &scratch.doc),
                dry_run: true,
                errors: report.errors,
            });
        }
        let result = op.run(session, params)?;
        let report = session.doc.recompute(&session.features);
        Ok(ExecResult {
            op: op.spec().id.clone(),
            result,
            changes: changes(&before, &session.doc),
            dry_run: false,
            errors: report.errors,
        })
    }
}

fn changes(a: &gustave_document::Document, b: &gustave_document::Document) -> Vec<String> {
    gustave_vcs::diff(a, b)
        .iter()
        .map(ToString::to_string)
        .collect()
}
