use crate::feature::evaluate_generic;
use crate::{Document, EvalContext, FeatureRegistry, ObjectId, ObjectState};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

/// Result of a recompute pass.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RecomputeReport {
    /// Number of objects evaluated.
    pub evaluated: usize,
    /// Objects in error or blocked: `(name, message)`.
    pub errors: Vec<(String, String)>,
    /// Per-object evaluation time in microseconds: `(name, µs)` (rebuild profiler).
    pub timings_us: Vec<(String, u128)>,
    /// Total time in microseconds.
    pub total_us: u128,
}

impl Document {
    /// Recomputes every dirty object in dependency order.
    ///
    /// Objects caught in a dependency cycle are put in error with the cycle described;
    /// objects whose inputs failed are `Blocked`. Errors never abort the whole pass.
    pub fn recompute(&mut self, registry: &FeatureRegistry) -> RecomputeReport {
        let start = Instant::now();
        let deps = self.dependency_map();
        let dirty: HashSet<ObjectId> = self
            .objects
            .keys()
            .filter(|id| !matches!(self.states.get(id), Some(ObjectState::Ok)))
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
        // Stable order: follow document order for ready objects.
        let mut queue: VecDeque<ObjectId> = self
            .objects
            .keys()
            .filter(|id| indeg.get(id) == Some(&0))
            .copied()
            .collect();
        let mut order = Vec::with_capacity(indeg.len());
        while let Some(id) = queue.pop_front() {
            order.push(id);
            for u in users.get(&id).cloned().unwrap_or_default() {
                if let Some(n) = indeg.get_mut(&u) {
                    *n -= 1;
                    if *n == 0 {
                        queue.push_back(u);
                    }
                }
            }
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
            let msg = format!("dependency cycle between {}", names.join(", "));
            for id in &cyclic {
                self.states.insert(*id, ObjectState::Error(msg.clone()));
                self.outputs.remove(id);
            }
        }

        let mut outputs = std::mem::take(&mut self.outputs);
        for id in order {
            let Some(obj) = self.objects.get(&id) else {
                continue;
            };
            let t0 = Instant::now();
            let failed_input = deps[&id].iter().find_map(|d| match self.states.get(d) {
                Some(ObjectState::Error(_) | ObjectState::Blocked(_)) => {
                    self.get(*d).map(|o| o.name.clone())
                }
                _ => None,
            });
            let state = if obj.suppressed {
                outputs.remove(&id);
                ObjectState::Ok
            } else if let Some(name) = failed_input {
                outputs.remove(&id);
                ObjectState::Blocked(format!("input `{name}` is in error"))
            } else {
                let ctx = EvalContext {
                    doc: self,
                    outputs: &outputs,
                };
                let result = match registry.get(&obj.kind) {
                    Some(f) => f.evaluate(&ctx, obj),
                    None => evaluate_generic(&ctx, obj),
                };
                match result {
                    Ok(out) => {
                        outputs.insert(id, out);
                        ObjectState::Ok
                    }
                    Err(e) => {
                        outputs.remove(&id);
                        ObjectState::Error(e)
                    }
                }
            };
            report.evaluated += 1;
            report
                .timings_us
                .push((obj.name.clone(), t0.elapsed().as_micros()));
            self.states.insert(id, state);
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
