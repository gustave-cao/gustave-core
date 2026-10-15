//! Parameter tables: dependency graph, cycle detection and ordered evaluation.
//!
//! ```
//! use gustave_expr::graph::DependencyGraph;
//! use gustave_units::Quantity;
//!
//! let g = DependencyGraph::parse([
//!     ("width", "2 * height"),
//!     ("height", "10 mm + margin"),
//!     ("margin", "1 mm"),
//! ]).unwrap();
//! assert_eq!(g.evaluation_order().unwrap(), ["margin", "height", "width"]);
//! let values = g.evaluate_all(&()).unwrap();
//! assert_eq!(values["width"], Quantity::mm(22.0));
//! ```

use crate::ast::{Expr, Path};
use crate::error::{EvalError, ParseError};
use crate::eval::Resolver;
use crate::parser::parse;
use gustave_units::Quantity;
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

/// Errors raised while building or evaluating a parameter table.
///
/// Every variant names the offending parameter(s).
#[derive(Debug, Clone, PartialEq, Error)]
pub enum GraphError {
    /// The parameter name is not a valid (dotted) identifier.
    #[error("invalid parameter name `{name}`: {source}")]
    InvalidName {
        /// The name as given.
        name: String,
        /// Why it is invalid.
        source: ParseError,
    },
    /// Two entries normalise to the same parameter name.
    #[error("duplicate parameter `{name}`")]
    DuplicateName {
        /// The duplicated name.
        name: String,
    },
    /// The parameter's expression does not parse.
    #[error("parameter `{name}`: {source}")]
    Parse {
        /// Parameter name.
        name: String,
        /// Parse error (span relative to the parameter's own expression).
        source: ParseError,
    },
    /// Parameters depend on each other in a loop.
    #[error("dependency cycle: {}", .cycle.join(" -> "))]
    Cycle {
        /// The loop, starting and ending with the same parameter (e.g. `[a, b, a]`).
        cycle: Vec<String>,
    },
    /// The parameter's expression failed to evaluate.
    #[error("parameter `{name}`: {source}")]
    Eval {
        /// Parameter name.
        name: String,
        /// Evaluation error (span relative to the parameter's own expression).
        source: EvalError,
    },
}

impl GraphError {
    /// The parameter at fault (for a cycle, its first member).
    pub fn parameter(&self) -> &str {
        match self {
            GraphError::InvalidName { name, .. }
            | GraphError::DuplicateName { name }
            | GraphError::Parse { name, .. }
            | GraphError::Eval { name, .. } => name,
            GraphError::Cycle { cycle } => cycle.first().map_or("", String::as_str),
        }
    }
}

/// A set of named parameters defined by expressions, with their dependencies.
///
/// A reference whose path equals a parameter name is an internal dependency; any other
/// reference is *external* and resolved by the fallback resolver given to
/// [`DependencyGraph::evaluate_all`]. Internal names shadow external ones.
#[derive(Debug, Clone, Default)]
pub struct DependencyGraph {
    exprs: BTreeMap<String, Expr>,
    deps: BTreeMap<String, BTreeSet<String>>,
}

fn canonical_name(name: &str) -> Result<String, GraphError> {
    Path::parse(name)
        .map(|p| p.to_string())
        .map_err(|source| GraphError::InvalidName {
            name: name.to_string(),
            source,
        })
}

impl DependencyGraph {
    /// Parses every `(name, source)` pair and builds the graph.
    pub fn parse<I, K, V>(sources: I) -> Result<Self, GraphError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut exprs = Vec::new();
        for (name, src) in sources {
            let name = canonical_name(name.as_ref())?;
            let expr = parse(src.as_ref()).map_err(|source| GraphError::Parse {
                name: name.clone(),
                source,
            })?;
            exprs.push((name, expr));
        }
        Self::from_exprs(exprs)
    }

    /// Builds the graph from already-parsed expressions.
    pub fn from_exprs<I, K>(exprs: I) -> Result<Self, GraphError>
    where
        I: IntoIterator<Item = (K, Expr)>,
        K: AsRef<str>,
    {
        let mut map = BTreeMap::new();
        for (name, expr) in exprs {
            let name = canonical_name(name.as_ref())?;
            if map.contains_key(&name) {
                return Err(GraphError::DuplicateName { name });
            }
            map.insert(name, expr);
        }
        let deps = map
            .iter()
            .map(|(name, e)| {
                let internal = e
                    .references()
                    .into_iter()
                    .filter(|r| map.contains_key(r))
                    .collect();
                (name.clone(), internal)
            })
            .collect();
        Ok(DependencyGraph { exprs: map, deps })
    }

    /// Number of parameters.
    pub fn len(&self) -> usize {
        self.exprs.len()
    }

    /// Returns `true` if there are no parameters.
    pub fn is_empty(&self) -> bool {
        self.exprs.is_empty()
    }

    /// Parameter names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.exprs.keys().map(String::as_str)
    }

    /// The expression of a parameter.
    pub fn expr(&self, name: &str) -> Option<&Expr> {
        self.exprs.get(name)
    }

    /// Parameters directly referenced by `name` (internal dependencies only).
    pub fn dependencies(&self, name: &str) -> Option<&BTreeSet<String>> {
        self.deps.get(name)
    }

    /// Parameters that directly reference `name`.
    pub fn dependents(&self, name: &str) -> BTreeSet<String> {
        self.deps
            .iter()
            .filter(|(_, d)| d.contains(name))
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// Every parameter that must be recomputed when `name` changes (transitively),
    /// excluding `name` itself unless it is part of a cycle.
    pub fn affected_by(&self, name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo = vec![name.to_string()];
        while let Some(n) = todo.pop() {
            for d in self.dependents(&n) {
                if out.insert(d.clone()) {
                    todo.push(d);
                }
            }
        }
        out
    }

    /// References that are not parameters of this graph (to be resolved externally).
    pub fn external_references(&self) -> BTreeSet<String> {
        self.exprs
            .values()
            .flat_map(Expr::references)
            .filter(|r| !self.exprs.contains_key(r))
            .collect()
    }

    /// Returns a dependency cycle, if any, as a path starting and ending with the same
    /// parameter (e.g. `["a", "b", "a"]`; a self-reference gives `["a", "a"]`).
    pub fn find_cycle(&self) -> Option<Vec<String>> {
        self.toposort().err()
    }

    /// Order in which parameters can be evaluated (dependencies first).
    ///
    /// Deterministic: ties are broken by name.
    pub fn evaluation_order(&self) -> Result<Vec<String>, GraphError> {
        self.toposort().map_err(|cycle| GraphError::Cycle { cycle })
    }

    /// Iterative depth-first post-order; returns the first cycle found as error.
    fn toposort(&self) -> Result<Vec<String>, Vec<String>> {
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            InProgress,
            Done,
        }
        let mut marks: BTreeMap<&str, Mark> = BTreeMap::new();
        let mut order = Vec::with_capacity(self.exprs.len());
        for root in self.exprs.keys() {
            if marks.contains_key(root.as_str()) {
                continue;
            }
            // Stack of (node, its dependencies, index of the next dependency to visit).
            let mut stack: Vec<(&str, Vec<&str>, usize)> = Vec::new();
            marks.insert(root, Mark::InProgress);
            stack.push((root, self.deps_of(root), 0));
            while let Some((node, deps, idx)) = stack.last_mut() {
                if let Some(&dep) = deps.get(*idx) {
                    *idx += 1;
                    match marks.get(dep) {
                        Some(Mark::Done) => {}
                        Some(Mark::InProgress) => {
                            let start = stack.iter().position(|(n, _, _)| *n == dep).unwrap_or(0);
                            let mut cycle: Vec<String> = stack[start..]
                                .iter()
                                .map(|(n, _, _)| n.to_string())
                                .collect();
                            cycle.push(dep.to_string());
                            return Err(cycle);
                        }
                        None => {
                            marks.insert(dep, Mark::InProgress);
                            let d = self.deps_of(dep);
                            stack.push((dep, d, 0));
                        }
                    }
                } else {
                    let node = *node;
                    marks.insert(node, Mark::Done);
                    order.push(node.to_string());
                    stack.pop();
                }
            }
        }
        Ok(order)
    }

    fn deps_of(&self, name: &str) -> Vec<&str> {
        self.deps
            .get(name)
            .map(|d| d.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Evaluates every parameter in dependency order.
    ///
    /// References that are not parameters are looked up in `external`.
    /// Stops at the first failing parameter and names it in the error.
    pub fn evaluate_all<R: Resolver + ?Sized>(
        &self,
        external: &R,
    ) -> Result<BTreeMap<String, Quantity>, GraphError> {
        let order = self.evaluation_order()?;
        let mut values = BTreeMap::new();
        for name in order {
            let Some(expr) = self.exprs.get(&name) else {
                continue;
            };
            let q = expr
                .evaluate(&(&values, external))
                .map_err(|source| GraphError::Eval {
                    name: name.clone(),
                    source,
                })?;
            values.insert(name, q);
        }
        Ok(values)
    }
}

/// Parses and evaluates a parameter table in one call.
///
/// ```
/// use gustave_expr::graph::evaluate_parameters;
/// let v = evaluate_parameters([("a", "1 mm"), ("b", "a * 3")], &()).unwrap();
/// assert_eq!(v["b"].value_in("mm").unwrap(), 3.0);
/// ```
pub fn evaluate_parameters<I, K, V, R>(
    sources: I,
    external: &R,
) -> Result<BTreeMap<String, Quantity>, GraphError>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
    R: Resolver + ?Sized,
{
    DependencyGraph::parse(sources)?.evaluate_all(external)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn order_and_values() {
        let g = DependencyGraph::parse([
            ("d3", "d1 + d2"),
            ("d1", "10 mm"),
            ("d2", "d1 * 2 + 5 mm"),
            ("Sketch1.width", "d3 / 5"),
        ])
        .expect("graph");
        assert_eq!(g.len(), 4);
        assert!(!g.is_empty());
        let order = g.evaluation_order().expect("acyclic");
        let pos = |n: &str| order.iter().position(|x| x == n).expect("present");
        assert!(pos("d1") < pos("d2") && pos("d2") < pos("d3") && pos("d3") < pos("Sketch1.width"));
        let v = g.evaluate_all(&()).expect("eval");
        assert_eq!(v["Sketch1.width"], Quantity::mm(7.0));
        assert_eq!(g.dependencies("d3").expect("known").len(), 2);
        assert_eq!(
            g.dependents("d1"),
            BTreeSet::from(["d2".to_string(), "d3".to_string()])
        );
        assert_eq!(
            g.affected_by("d1"),
            BTreeSet::from(["d2".into(), "d3".into(), "Sketch1.width".into()])
        );
        assert!(g.find_cycle().is_none());
        assert_eq!(g.names().count(), 4);
        assert!(g.expr("d1").is_some());
    }

    #[test]
    fn cycles_are_reported_with_path() {
        let g =
            DependencyGraph::parse([("a", "b + 1"), ("b", "c * 2"), ("c", "a - 1"), ("d", "1")])
                .expect("graph");
        let cycle = g.find_cycle().expect("cycle");
        assert_eq!(cycle, ["a", "b", "c", "a"]);
        let err = g.evaluation_order().expect_err("cycle");
        assert_eq!(err.to_string(), "dependency cycle: a -> b -> c -> a");
        assert_eq!(err.parameter(), "a");
        assert!(g.evaluate_all(&()).is_err());

        let g = DependencyGraph::parse([("x", "x + 1")]).expect("graph");
        assert_eq!(g.find_cycle().expect("self cycle"), ["x", "x"]);
    }

    #[test]
    fn external_references_and_fallback() {
        let g =
            DependencyGraph::parse([("a", "Bolt.length + 1 mm"), ("b", "a * k")]).expect("graph");
        assert_eq!(
            g.external_references(),
            BTreeSet::from(["Bolt.length".to_string(), "k".to_string()])
        );
        let mut ext = HashMap::new();
        ext.insert("Bolt.length".to_string(), Quantity::mm(20.0));
        ext.insert("k".to_string(), Quantity::scalar(2.0));
        ext.insert("a".to_string(), Quantity::mm(1000.0)); // shadowed by the parameter
        let v = g.evaluate_all(&ext).expect("eval");
        assert_eq!(v["b"], Quantity::mm(42.0));
    }

    #[test]
    fn errors_name_the_parameter() {
        let err = DependencyGraph::parse([("ok", "1"), ("bad", "1 +")]).expect_err("parse");
        assert!(matches!(&err, GraphError::Parse { name, .. } if name == "bad"));
        assert!(err.to_string().contains("`bad`"));

        let err = evaluate_parameters([("len", "10 mm"), ("ang", "len + 45 deg")], &())
            .expect_err("dimension");
        assert_eq!(err.parameter(), "ang");
        assert!(err.to_string().contains("parameter `ang`"), "{err}");

        let err = evaluate_parameters([("p", "missing * 2")], &()).expect_err("unresolved");
        assert!(
            matches!(&err, GraphError::Eval { name, source: EvalError::UnresolvedReference { .. } } if name == "p")
        );

        let err = DependencyGraph::parse([("not", "1")]).expect_err("reserved");
        assert!(matches!(err, GraphError::InvalidName { .. }));
        let err = DependencyGraph::parse([("a", "1"), (" a", "2")]).expect_err("duplicate");
        assert!(matches!(err, GraphError::DuplicateName { .. }));
    }

    #[test]
    fn long_chain_does_not_overflow_the_stack() {
        let mut sources = vec![("p0".to_string(), "1 mm".to_string())];
        for i in 1..5000 {
            sources.push((format!("p{i}"), format!("p{} + 1 mm", i - 1)));
        }
        let v = evaluate_parameters(sources, &()).expect("eval");
        assert_eq!(v["p4999"], Quantity::mm(5000.0));
    }
}
