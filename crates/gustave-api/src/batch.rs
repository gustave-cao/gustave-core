//! `core.batch`: several operations as one undoable, all-or-nothing transaction.
//!
//! Choix de conception (voir `docs/adr/0012-operations-composees.md`) :
//! - les étapes s'exécutent dans une **transaction groupée** du document
//!   ([`gustave_document::Document::begin_group`]) : un seul pas d'annulation, et tout est
//!   annulé si une étape échoue ;
//! - le registre ne recalcule, ne compare et n'audite qu'**une fois**, à la fin (les
//!   opérations qui ont besoin de valeurs à jour recalculent elles-mêmes, de façon
//!   incrémentale) ;
//! - le lot est audité comme **une** entrée dont les paramètres contiennent toutes les
//!   étapes, avec le risque le plus élevé des étapes ; la politique est vérifiée pour
//!   chaque étape (un lot ne contourne jamais une confirmation) ;
//! - une étape peut reprendre un résultat précédent : `{"$from": "0/points/1"}` est
//!   remplacé par la valeur au pointeur JSON `/points/1` du résultat de l'étape 0 ;
//! - interdits dans un lot : `core.batch` lui-même et `core.history.*` (l'historique ne
//!   peut pas être parcouru au milieu d'une transaction groupée).

use crate::created::Created;
use crate::{OpError, Registry, Session};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Id of the batch operation.
pub const BATCH_OP: &str = "core.batch";

/// Largest number of steps in one batch.
pub const MAX_BATCH_STEPS: usize = 10_000;

/// One step of a batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BatchStep {
    /// Operation id, e.g. `sketch.add_line`.
    pub op: String,
    /// Its parameters. `{"$from": "<step>/<json pointer>"}` anywhere inside is replaced by
    /// a value of an earlier step's result, e.g. `{"$from": "0/points/1"}`.
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Parameters of `core.batch`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct BatchParams {
    /// Label of the undo step (default: the list of operations).
    #[serde(default)]
    pub label: Option<String>,
    /// Steps, run in order.
    pub steps: Vec<BatchStep>,
}

/// Result of `core.batch`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct BatchResult {
    /// Result of every step, in order.
    pub steps: Vec<serde_json::Value>,
    /// Everything the steps created.
    pub created: Vec<Created>,
}

fn invalid(message: String) -> OpError {
    OpError::invalid(BATCH_OP, message)
}

pub(crate) fn parse(params: &serde_json::Value) -> Result<BatchParams, OpError> {
    let p: BatchParams =
        serde_json::from_value(params.clone()).map_err(|e| invalid(e.to_string()))?;
    if p.steps.is_empty() {
        return Err(invalid("a batch needs at least one step".into()));
    }
    if p.steps.len() > MAX_BATCH_STEPS {
        return Err(invalid(format!(
            "too many steps ({} > {MAX_BATCH_STEPS})",
            p.steps.len()
        )));
    }
    Ok(p)
}

pub(crate) fn check_step(i: usize, op: &str) -> Result<(), OpError> {
    if op == BATCH_OP {
        return Err(invalid(format!("step {i}: batches cannot be nested")));
    }
    if op.starts_with("core.history.") {
        return Err(invalid(format!(
            "step {i}: `{op}` cannot run inside a batch"
        )));
    }
    Ok(())
}

/// Replaces `{"$from": "N/pointer"}` by values of earlier results.
fn substitute(
    v: &mut serde_json::Value,
    results: &[serde_json::Value],
    step: usize,
) -> Result<(), OpError> {
    match v {
        serde_json::Value::Object(m) => {
            if m.len() == 1 {
                if let Some(serde_json::Value::String(r)) = m.get("$from") {
                    let (n, pointer) = match r.split_once('/') {
                        Some((n, p)) => (n, format!("/{p}")),
                        None => (r.as_str(), String::new()),
                    };
                    let bad = || invalid(format!("step {step}: cannot resolve `$from: {r}`"));
                    let n: usize = n.trim().parse().map_err(|_| bad())?;
                    if n >= step {
                        return Err(invalid(format!(
                            "step {step}: `$from` must refer to an earlier step"
                        )));
                    }
                    *v = results
                        .get(n)
                        .and_then(|res| res.pointer(&pointer))
                        .cloned()
                        .ok_or_else(bad)?;
                    return Ok(());
                }
            }
            for x in m.values_mut() {
                substitute(x, results, step)?;
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                substitute(x, results, step)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn step_error(i: usize, op: &str, e: OpError) -> OpError {
    match e {
        // Le code de l'étape est gardé (ADR-0021) ; le message dit quelle étape.
        OpError::InvalidParams { fault, .. } => OpError::InvalidParams {
            op: BATCH_OP.into(),
            fault: fault
                .prefixed(&format!("step {i} (`{op}`): "))
                .with("step", i)
                .with("step_op", op),
        },
        OpError::PermissionDenied { .. } | OpError::UnknownOperation(_) => e,
        other => OpError::Failed(
            other
                .fault()
                .prefixed(&format!("step {i} (`{op}`) failed, nothing applied: "))
                .with("step", i)
                .with("step_op", op),
        ),
    }
}

/// Runs a batch (permissions were checked by the registry).
pub(crate) fn run(
    registry: &Registry,
    session: &mut Session,
    params: serde_json::Value,
) -> Result<serde_json::Value, OpError> {
    let p = parse(&params)?;
    for (i, step) in p.steps.iter().enumerate() {
        check_step(i, &step.op)?;
    }
    let label = p.label.clone().unwrap_or_else(|| {
        let mut ops: Vec<&str> = p.steps.iter().map(|s| s.op.as_str()).collect();
        ops.dedup();
        let more = ops.len() > 4;
        ops.truncate(4);
        format!("Batch: {}{}", ops.join(", "), if more { ", …" } else { "" })
    });
    let existing: HashSet<gustave_document::ObjectId> =
        session.doc.objects().map(|o| o.id).collect();
    let mark = session.doc.begin_group();
    let mut results: Vec<serde_json::Value> = Vec::with_capacity(p.steps.len());
    let mut created: Vec<Created> = Vec::new();
    for (i, step) in p.steps.into_iter().enumerate() {
        let mut params = step.params;
        let outcome = substitute(&mut params, &results, i)
            .and_then(|()| registry.run_handler(session, &step.op, params))
            .map_err(|e| step_error(i, &step.op, e));
        match outcome {
            Ok(r) => {
                if let Some(c) = r
                    .get("created")
                    .and_then(|c| serde_json::from_value::<Vec<Created>>(c.clone()).ok())
                {
                    created.extend(c);
                }
                results.push(r);
            }
            Err(e) => {
                session.doc.abort_group(mark)?;
                return Err(e);
            }
        }
    }
    session
        .doc
        .commit_group(mark, label, session.origin.clone())?;
    let listed: HashSet<String> = created.iter().map(|c| c.id.clone()).collect();
    for o in session.doc.objects() {
        if !existing.contains(&o.id) && !listed.contains(&o.id.to_string()) {
            created.push(Created::object(o));
        }
    }
    serde_json::to_value(BatchResult {
        steps: results,
        created,
    })
    .map_err(|e| OpError::failed(e.to_string()))
}
