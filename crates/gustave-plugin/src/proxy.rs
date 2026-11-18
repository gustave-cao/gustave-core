//! Proxy operations: registry operations whose handler asks a plugin process and runs
//! the batch it returns (ADR-0031 §2, « le plugin propose, l'hôte écrit »).
//!
//! Conception (français) :
//! - l'hôte envoie `plugin.op.run {op, params, dry_run, origin}` ; pendant l'appel, le
//!   plugin lit le document par rappels (`document.summary`, `object.get`, `object.list`,
//!   `parameter.list`, `op.read`), qui n'exécutent que des opérations de risque `read` ;
//! - le plugin rend `{steps, result, label}` ; l'hôte vérifie chaque étape (opération
//!   connue, pas de lot imbriqué ni d'historique, portée du projet, risque **couvert** par
//!   celui que l'opération du plugin a déclaré, et qui a été autorisé ou confirmé), puis
//!   exécute les étapes comme un `core.batch` imbriqué : **une** étape d'annulation, tout
//!   ou rien, origine de la transaction `plugin:<id>@<version>` ; le registre recalcule et
//!   audite l'appel une seule fois ;
//! - à blanc (`Session::dry_run`), le plugin est appelé de la même façon (avec
//!   `dry_run: true`, il ne doit avoir aucun effet hors du document) et le lot est exécuté
//!   sur la copie du registre : l'aperçu montre exactement ce que l'exécution fera ;
//! - un plugin ne peut jamais lever une étape au-dessus du risque déclaré : une opération
//!   `write` ne peut pas rendre une suppression (`destructive`) sans que l'appel ait été
//!   confirmé (`op.permission_denied` ; `Session::confirmed`, `--yes` de la CLI), sauf si
//!   la politique l'autorise déjà.

use crate::manifest::DocumentAccess;
use crate::process::{CallError, PluginProcess};
use crate::rpc::{self, RpcError};
use gustave_api::{
    BATCH_OP, BatchStep, Example, MAX_BATCH_STEPS, OpError, Operation, OperationSpec, Registry,
    Risk, Session,
};
use gustave_document::{Fault, codes};
use serde_json::{Value, json};
use std::sync::Arc;

/// An operation provided by a plugin process.
pub struct ProxyOperation {
    spec: OperationSpec,
    plugin: Arc<PluginProcess>,
}

impl ProxyOperation {
    /// The process that runs it.
    pub fn plugin(&self) -> &Arc<PluginProcess> {
        &self.plugin
    }
}

fn invalid_describe(p: &PluginProcess, detail: String) -> Fault {
    Fault::new(
        codes::PLUGIN_INVALID_RESULT,
        format!(
            "plugin `{}`: invalid `plugin.describe` answer: {detail}",
            p.id()
        ),
    )
    .with("plugin", p.id())
    .with("op", rpc::DESCRIBE)
    .with("detail", detail.as_str())
}

fn parse_risk(s: &str) -> Option<Risk> {
    serde_json::from_value(json!(s)).ok()
}

/// Builds the proxy operations from the answer of `plugin.describe`. The operations
/// must be exactly those listed in the manifest; with `document = "read"`, all of them
/// must be `read`.
pub(crate) fn from_describe(
    plugin: &Arc<PluginProcess>,
    answer: &Value,
) -> Result<Vec<ProxyOperation>, Fault> {
    crate::process::check_protocol(plugin, answer)?;
    let m = plugin.manifest();
    let Some(list) = answer.get("operations").and_then(Value::as_array) else {
        return Err(invalid_describe(plugin, "no `operations` list".into()));
    };
    let mut out = Vec::new();
    for o in list {
        let field = |k: &str| o.get(k).and_then(Value::as_str);
        let Some(id) = field("id") else {
            return Err(invalid_describe(plugin, "an operation has no `id`".into()));
        };
        if !m.provides.operations.iter().any(|x| x == id) {
            return Err(invalid_describe(
                plugin,
                format!("operation `{id}` is not listed in `provides.operations`"),
            ));
        }
        if out.iter().any(|p: &ProxyOperation| p.spec.id == id) {
            return Err(invalid_describe(plugin, format!("operation `{id}` twice")));
        }
        let risk = match field("risk").map(parse_risk) {
            None => Risk::Read,
            Some(Some(r)) => r,
            Some(None) => {
                return Err(invalid_describe(plugin, format!("`{id}`: unknown risk")));
            }
        };
        if m.permissions.document == DocumentAccess::Read && risk != Risk::Read {
            return Err(invalid_describe(
                plugin,
                format!("`{id}` is not `read` but the manifest grants `document = \"read\"`"),
            ));
        }
        let schema = |k: &str| match o.get(k) {
            Some(v @ Value::Object(_)) => Ok(v.clone()),
            None | Some(Value::Null) => Ok(json!({"type": "object"})),
            Some(_) => Err(invalid_describe(
                plugin,
                format!("`{id}`: `{k}` is not a schema"),
            )),
        };
        let title = field("title").unwrap_or(id).to_string();
        let description = format!(
            "{}\n\n(Provided by plugin `{}` {}: third-party text.)",
            field("description").unwrap_or(&title),
            m.plugin.id,
            m.plugin.version
        );
        let examples = o
            .get("examples")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|e| Example {
                        description: e
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        params: e.get("params").cloned().unwrap_or(json!({})),
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(ProxyOperation {
            spec: OperationSpec {
                id: id.to_string(),
                title,
                description,
                risk,
                params_schema: schema("params_schema")?,
                result_schema: schema("result_schema")?,
                examples,
            },
            plugin: Arc::clone(plugin),
        });
    }
    for id in &m.provides.operations {
        if !out.iter().any(|p| &p.spec.id == id) {
            return Err(invalid_describe(
                plugin,
                format!("operation `{id}` of the manifest is not described"),
            ));
        }
    }
    Ok(out)
}

/// `true` when a call authorized at risk `declared` also covers a step of risk `step`.
fn covers(declared: Risk, step: Risk) -> bool {
    let ordered = |r: Risk| matches!(r, Risk::Read | Risk::Write | Risk::Destructive);
    if step == declared {
        return true;
    }
    if ordered(declared) {
        ordered(step) && step <= declared
    } else {
        // Une opération réseau ou processus externe peut écrire le document (réversible).
        step <= Risk::Write
    }
}

/// Answers a read callback of the plugin.
fn callback(
    registry: &Registry,
    session: &mut Session,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let params = if params.is_null() { json!({}) } else { params };
    let (op, params) = if method == rpc::OP_READ {
        let Some(op) = params.get("op").and_then(Value::as_str) else {
            return Err(RpcError {
                code: rpc::error_codes::INVALID_PARAMS,
                message: "`op.read` needs `op`".into(),
                data: None,
            });
        };
        (
            op.to_string(),
            params.get("params").cloned().unwrap_or(json!({})),
        )
    } else if let Some((_, op)) = rpc::READ_METHODS.iter().find(|(m, _)| *m == method) {
        (op.to_string(), params)
    } else {
        return Err(RpcError {
            code: rpc::error_codes::METHOD_NOT_FOUND,
            message: format!("unknown host method `{method}`"),
            data: None,
        });
    };
    registry
        .run_read(session, &op, params)
        .map_err(|e| RpcError::from_fault(&e.fault()))
}

impl ProxyOperation {
    fn invalid_result(&self, detail: String) -> OpError {
        OpError::Failed(
            Fault::new(
                codes::PLUGIN_INVALID_RESULT,
                format!(
                    "plugin `{}`: `{}` returned an unusable result: {detail}",
                    self.plugin.id(),
                    self.spec.id
                ),
            )
            .with("plugin", self.plugin.id())
            .with("op", self.spec.id.as_str())
            .with("detail", detail.as_str()),
        )
    }

    /// Maps an error answered by the plugin: a code of its own namespace
    /// (`ext.<id>.…`) or `op.invalid_params` is kept, anything else becomes
    /// `plugin.failed`.
    fn plugin_error(&self, e: RpcError) -> OpError {
        let data = e.data.unwrap_or(Value::Null);
        let code = data.get("code").and_then(Value::as_str).unwrap_or("");
        let params = data
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let own = format!("ext.{}.", self.plugin.id());
        let message = if e.message.is_empty() {
            format!("plugin operation `{}` failed", self.spec.id)
        } else {
            e.message
        };
        if code == codes::OP_INVALID_PARAMS {
            return OpError::invalid(self.spec.id.clone(), message);
        }
        let mut fault = if code.starts_with(&own) && code.len() > own.len() {
            Fault::new(code, message)
        } else {
            let f = Fault::new(codes::PLUGIN_FAILED, message);
            if code.is_empty() {
                f
            } else {
                f.with("plugin_code", code)
            }
        };
        for (k, v) in params {
            fault.params.entry(k).or_insert(v);
        }
        OpError::Failed(
            fault
                .with("plugin", self.plugin.id())
                .with("op", self.spec.id.as_str()),
        )
    }
}

impl Operation for ProxyOperation {
    fn spec(&self) -> &OperationSpec {
        &self.spec
    }

    fn run(&self, _session: &mut Session, _params: Value) -> Result<Value, OpError> {
        Err(OpError::coded(
            codes::GENERIC,
            format!("`{}` must be run through the registry", self.spec.id),
        ))
    }

    fn run_with(
        &self,
        registry: &Registry,
        session: &mut Session,
        params: Value,
    ) -> Result<Value, OpError> {
        let params = if params.is_null() { json!({}) } else { params };
        let request = json!({
            "op": self.spec.id,
            "params": params,
            "dry_run": session.dry_run,
            "origin": session.origin,
        });
        let answer = self
            .plugin
            .call(rpc::OP_RUN, request, &mut |m, p| {
                callback(registry, session, m, p)
            })
            .map_err(|e| match e {
                CallError::Fault(f) => OpError::Failed(f.with("op", self.spec.id.as_str())),
                CallError::Plugin(e) => self.plugin_error(e),
            })?;
        let Some(obj) = answer.as_object() else {
            return Err(self.invalid_result("the answer is not an object".into()));
        };
        let result = obj.get("result").cloned().unwrap_or(json!({}));
        let steps: Vec<BatchStep> = match obj.get("steps") {
            None | Some(Value::Null) => Vec::new(),
            Some(s) => serde_json::from_value(s.clone())
                .map_err(|e| self.invalid_result(format!("`steps`: {e}")))?,
        };
        if steps.is_empty() {
            return Ok(result);
        }
        if self.plugin.manifest().permissions.document == DocumentAccess::Read {
            return Err(self.invalid_result(
                "steps returned but the manifest grants `document = \"read\"`".into(),
            ));
        }
        if steps.len() > MAX_BATCH_STEPS {
            return Err(self.invalid_result(format!(
                "too many steps ({} > {MAX_BATCH_STEPS})",
                steps.len()
            )));
        }
        let mut checked = Vec::with_capacity(steps.len());
        for (i, step) in steps.into_iter().enumerate() {
            if step.op == BATCH_OP || step.op.starts_with("core.history.") {
                return Err(
                    self.invalid_result(format!("step {i}: `{}` cannot be a step", step.op))
                );
            }
            if step.op == self.spec.id {
                return Err(self.invalid_result(format!("step {i}: the operation calls itself")));
            }
            let Some(spec) = registry.spec(&step.op) else {
                return Err(OpError::UnknownOperation(step.op));
            };
            if !covers(self.spec.risk, spec.risk)
                && !session.confirmed
                && !session.policy.allows(spec.risk)
            {
                return Err(OpError::PermissionDenied {
                    op: format!("{} → {}", self.spec.id, step.op),
                    risk: spec.risk,
                });
            }
            let params = registry.confine(session, &step.op, step.params)?;
            checked.push(BatchStep {
                op: step.op,
                params,
            });
        }
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| self.spec.title.clone());
        // La transaction porte l'origine du plugin ; l'audit garde l'appelant.
        let caller = std::mem::replace(&mut session.origin, self.plugin.manifest().origin());
        let outcome = registry.run_nested_batch(session, Some(&label), &checked);
        session.origin = caller;
        outcome?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_risk_covers_lower_steps_only() {
        assert!(covers(Risk::Write, Risk::Read));
        assert!(covers(Risk::Write, Risk::Write));
        assert!(!covers(Risk::Write, Risk::Destructive));
        assert!(covers(Risk::Destructive, Risk::Write));
        assert!(!covers(Risk::Read, Risk::Write));
        assert!(!covers(Risk::Write, Risk::Network));
        assert!(covers(Risk::Network, Risk::Write));
        assert!(!covers(Risk::Network, Risk::Destructive));
    }
}
