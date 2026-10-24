use crate::feature::evaluate_generic;
use crate::{Document, EvalContext, Fault, FeatureRegistry, ObjectId, ObjectState, codes};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Cooperative cancellation of a recompute ([`Document::recompute_cancellable`]): cheap to
/// clone (shared flag), set from any thread with [`CancelToken::cancel`].
///
/// Le recalcul vérifie le jeton avant chaque objet : un objet en cours d'évaluation va au
/// bout, ceux qui restent sont laissés `Dirty` (aucun état partiel : un objet est soit
/// évalué, soit à recalculer).
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A fresh, non-cancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation (idempotent).
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// `true` once [`CancelToken::cancel`] was called on this token or a clone of it.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Result of a recompute pass.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RecomputeReport {
    /// Number of objects evaluated.
    pub evaluated: usize,
    /// Objects in error or blocked: `(name, fault)` (decide on the fault's code, never
    /// on its message).
    pub errors: Vec<(String, Fault)>,
    /// Per-object evaluation time in microseconds: `(name, µs)` (rebuild profiler).
    pub timings_us: Vec<(String, u128)>,
    /// Total time in microseconds.
    pub total_us: u128,
    /// The pass was cancelled ([`CancelToken`]): some dirty objects were not evaluated and
    /// stay `Dirty`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
}

impl Document {
    /// Recomputes every dirty object in dependency order. Independent objects of the same
    /// dependency level are evaluated in parallel. Objects below the rollback bar
    /// ([`Document::is_rolled_back`]) are not evaluated: their outputs are dropped and
    /// their state stays `Dirty`; an evaluated object using one is `Blocked`. Objects
    /// downstream of [`Document::deferred_root`] are not evaluated either: they stay
    /// `Dirty` with their previous outputs.
    ///
    /// Objects caught in a dependency cycle are put in error with the cycle described;
    /// objects whose inputs failed are `Blocked`, unless their feature passes the failed
    /// input ([`crate::Feature::passes_failed_input`]). Errors never abort the whole pass.
    pub fn recompute(&mut self, registry: &FeatureRegistry) -> RecomputeReport {
        self.recompute_cancellable(registry, &CancelToken::new())
    }

    /// [`Document::recompute`] that stops early when `cancel` is set: objects not yet
    /// evaluated stay `Dirty` and the report says `cancelled`. The document is always
    /// consistent (each object is either evaluated or dirty), and a later pass finishes
    /// the work. Results do not depend on cancellation: a completed pass gives exactly
    /// what [`Document::recompute`] gives.
    pub fn recompute_cancellable(
        &mut self,
        registry: &FeatureRegistry,
        cancel: &CancelToken,
    ) -> RecomputeReport {
        let start = Instant::now();
        let deps = self.dep_map();
        // Objets sous la barre de reprise : ni évalués ni affichés, à recalculer quand la
        // barre redescendra.
        let rolled: HashSet<ObjectId> = self.rolled_back().into_iter().collect();
        for id in &rolled {
            self.states.insert(*id, ObjectState::Dirty);
            self.outputs.remove(id);
        }
        // Aval différé (édition d'esquisse, R-115) : reste `Dirty`, sorties conservées.
        let deferred = self.deferred_objects();
        let dirty: HashSet<ObjectId> = self
            .objects
            .keys()
            .filter(|id| {
                !rolled.contains(id)
                    && !deferred.contains(id)
                    && !matches!(self.states.get(id), Some(ObjectState::Ok))
            })
            .copied()
            .collect();

        // Kahn's algorithm restricted to dirty objects (clean deps are already evaluated).
        let mut indeg: HashMap<ObjectId, usize> = HashMap::new();
        let mut users: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
        for id in self.objects.keys().filter(|id| dirty.contains(id)) {
            let ds: Vec<_> = deps[id]
                .iter()
                .filter(|d| dirty.contains(d))
                .copied()
                .collect();
            indeg.insert(*id, ds.len());
            for d in ds {
                users.entry(d).or_default().push(*id);
            }
        }
        // Waves of independent objects (all inputs evaluated), in document order.
        let mut wave: Vec<ObjectId> = self
            .objects
            .keys()
            .filter(|id| indeg.get(id) == Some(&0))
            .copied()
            .collect();
        let mut waves: Vec<Vec<ObjectId>> = Vec::new();
        while !wave.is_empty() {
            let mut next = Vec::new();
            for id in &wave {
                for u in users.get(id).cloned().unwrap_or_default() {
                    if let Some(n) = indeg.get_mut(&u) {
                        *n -= 1;
                        if *n == 0 {
                            next.push(u);
                        }
                    }
                }
            }
            let pos = |id: &ObjectId| self.objects.get_index_of(id).unwrap_or(usize::MAX);
            next.sort_by_key(pos);
            waves.push(std::mem::replace(&mut wave, next));
        }

        let mut report = RecomputeReport::default();
        // Anything left has a cycle.
        let cyclic: Vec<ObjectId> = indeg
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(id, _)| *id)
            .collect();
        if !cyclic.is_empty() {
            let mut names: Vec<String> = cyclic
                .iter()
                .filter_map(|id| self.get(*id).map(|o| o.name.clone()))
                .collect();
            names.sort();
            let fault = Fault::new(
                codes::OBJECT_CYCLE,
                format!("dependency cycle between {}", names.join(", ")),
            )
            .with("names", names);
            for id in &cyclic {
                self.states.insert(*id, ObjectState::Error(fault.clone()));
                self.outputs.remove(id);
            }
        }

        let mut outputs = std::mem::take(&mut self.outputs);
        for wave in waves {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            let doc: &Document = self;
            let eval = |id: &ObjectId| {
                // Annulé : l'objet reste `Dirty` (il n'est pas compté comme évalué).
                if cancel.is_cancelled() {
                    return None;
                }
                let obj = doc.objects.get(id)?;
                let t0 = Instant::now();
                let feature = registry.get(&obj.kind);
                let failed_input = deps[id].iter().find_map(|d| match doc.states.get(d) {
                    Some(ObjectState::Error(_) | ObjectState::Blocked(_))
                        if !feature.is_some_and(|f| f.passes_failed_input(doc, obj, *d)) =>
                    {
                        doc.get(*d).map(|o| o.name.clone())
                    }
                    _ => None,
                });
                let rolled_input = deps[id]
                    .iter()
                    .find(|d| rolled.contains(d))
                    .and_then(|d| doc.get(*d).map(|o| o.name.clone()));
                let (state, out) = if obj.suppressed {
                    (ObjectState::Ok, None)
                } else if let Some(name) = rolled_input {
                    (
                        ObjectState::Blocked(
                            Fault::new(
                                codes::OBJECT_BLOCKED_ROLLBACK,
                                format!("input `{name}` is below the rollback bar"),
                            )
                            .with("input", name),
                        ),
                        None,
                    )
                } else if let Some(name) = failed_input {
                    (
                        ObjectState::Blocked(
                            Fault::new(
                                codes::OBJECT_BLOCKED_INPUT,
                                format!("input `{name}` is in error"),
                            )
                            .with("input", name),
                        ),
                        None,
                    )
                } else {
                    let ctx = EvalContext {
                        doc,
                        outputs: &outputs,
                    };
                    let result = match feature {
                        Some(f) => f.evaluate(&ctx, obj),
                        None => evaluate_generic(&ctx, obj),
                    };
                    match result {
                        Ok(out) => (ObjectState::Ok, Some(out)),
                        Err(e) => (ObjectState::Error(e), None),
                    }
                };
                Some((*id, state, out, t0.elapsed().as_micros()))
            };
            // Vague d'un seul objet (chaîne de fonctions d'un corps) : pas de détour par le
            // pool rayon. Le résultat est le même, dans le même ordre.
            let results: Vec<(ObjectId, ObjectState, Option<crate::Outputs>, u128)> =
                if wave.len() == 1 {
                    wave.iter().filter_map(eval).collect()
                } else {
                    wave.par_iter().filter_map(eval).collect()
                };
            if results.len() < wave.len() {
                report.cancelled = true;
            }
            for (id, state, out, us) in results {
                match out {
                    Some(o) => {
                        outputs.insert(id, Arc::new(o));
                    }
                    None => {
                        outputs.remove(&id);
                    }
                }
                report.evaluated += 1;
                if let Some(o) = self.objects.get(&id) {
                    report.timings_us.push((o.name.clone(), us));
                }
                self.states.insert(id, state);
            }
        }
        self.outputs = outputs;

        for o in self.objects.values() {
            if let Some(ObjectState::Error(m) | ObjectState::Blocked(m)) = self.states.get(&o.id) {
                report.errors.push((o.name.clone(), m.clone()));
            }
        }
        report.total_us = start.elapsed().as_micros();
        report
    }
}
