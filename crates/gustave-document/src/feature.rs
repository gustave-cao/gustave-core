use crate::{DocError, Document, Object, ObjectId, Value};
use gustave_units::Quantity;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::Arc;

/// Evaluated outputs of an object, by key (e.g. `value`, `width`, `dof`).
pub type Outputs = IndexMap<String, Value>;

/// Read-only view given to features during evaluation.
pub struct EvalContext<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) outputs: &'a HashMap<ObjectId, Arc<Outputs>>,
}

impl EvalContext<'_> {
    /// Evaluates an expression against a recomputed document (outside of a recompute pass).
    pub fn evaluate_in(doc: &Document, src: &str) -> Result<Quantity, String> {
        EvalContext {
            doc,
            outputs: &doc.outputs,
        }
        .eval_expr(src)
    }

    /// Same as [`EvalContext::evaluate_in`] with the structured error (kind, span), for
    /// diagnostics in plain language ([`crate::explain_expression`]).
    pub fn evaluate_detailed(
        doc: &Document,
        src: &str,
    ) -> Result<Quantity, gustave_expr::ExprError> {
        let ctx = EvalContext {
            doc,
            outputs: &doc.outputs,
        };
        let expr = gustave_expr::parse(src)?;
        Ok(expr.evaluate(&CtxResolver(&ctx))?)
    }

    /// [`EvalContext::evaluate_detailed`] with `local` names resolved first (the named
    /// dimensions of a sketch inside that sketch, revue doc 19 lot I1, ADR-0024).
    pub fn evaluate_detailed_with(
        doc: &Document,
        src: &str,
        local: &dyn Fn(&str) -> Option<Quantity>,
    ) -> Result<Quantity, gustave_expr::ExprError> {
        let ctx = EvalContext {
            doc,
            outputs: &doc.outputs,
        };
        let expr = gustave_expr::parse(src)?;
        Ok(expr.evaluate(&LocalResolver(&ctx, local))?)
    }

    /// [`EvalContext::evaluate_in`] with `local` names resolved first (ADR-0024).
    pub fn evaluate_in_with(
        doc: &Document,
        src: &str,
        local: &dyn Fn(&str) -> Option<Quantity>,
    ) -> Result<Quantity, String> {
        EvalContext {
            doc,
            outputs: &doc.outputs,
        }
        .eval_expr_with(src, local)
    }
}

impl<'a> EvalContext<'a> {
    /// The document being recomputed.
    pub fn doc(&self) -> &'a Document {
        self.doc
    }

    /// Output of an already-evaluated object.
    pub fn output(&self, id: ObjectId, key: &str) -> Option<&'a Value> {
        self.outputs.get(&id).and_then(|o| o.get(key))
    }

    /// Resolves an expression path: `Name` → output `value` of the object `Name`;
    /// `Name.key` → output `key` (or property `key` if it is a plain quantity).
    pub fn resolve_path(&self, path: &str) -> Option<Quantity> {
        let (head, key) = match path.split_once('.') {
            Some((h, k)) => (h, k),
            None => (path, "value"),
        };
        let obj = self.doc.by_name(head)?;
        self.output(obj.id, key)
            .and_then(Value::as_quantity)
            .or_else(|| obj.props.get(key).and_then(Value::as_quantity))
    }

    /// Evaluates expression source text against the document (the parsed expression is
    /// memoized: sources are parsed once per process).
    pub fn eval_expr(&self, src: &str) -> Result<Quantity, String> {
        let parsed = crate::index::parsed_expr(src);
        let expr = parsed.expr.as_ref().map_err(Clone::clone)?;
        let resolver = CtxResolver(self);
        expr.evaluate(&resolver).map_err(|e| e.to_string())
    }

    /// [`EvalContext::eval_expr`] with a structured error (codes `expr.*` of ADR-0021),
    /// so that an interface words its own sentence (review doc 19, R-1127).
    pub fn eval_expr_fault(&self, src: &str) -> Result<Quantity, crate::Fault> {
        let parsed = crate::index::parsed_expr(src);
        let expr = match parsed.expr.as_ref() {
            Ok(e) => e,
            // Erreur de syntaxe (chemin rare) : relue pour en avoir la forme structurée.
            Err(m) => {
                return Err(match gustave_expr::parse(src) {
                    Err(e) => crate::expr_fault(&gustave_expr::ExprError::Parse(e)),
                    Ok(_) => crate::Fault::new(crate::codes::EXPR_SYNTAX, m.clone()),
                }
                .with("source", src));
            }
        };
        expr.evaluate(&CtxResolver(self))
            .map_err(|e| crate::expr_fault(&gustave_expr::ExprError::Eval(e)))
    }

    /// [`EvalContext::eval_value`] with a structured error ([`EvalContext::eval_expr_fault`]).
    pub fn eval_value_fault(&self, v: &Value) -> Result<Value, crate::Fault> {
        match v {
            Value::Expr(src) => self.eval_expr_fault(src).map(|q| {
                if q.dimension().is_none() {
                    Value::Real(q.base_value())
                } else {
                    Value::Quantity(q)
                }
            }),
            other => Ok(other.clone()),
        }
    }

    /// [`EvalContext::eval_expr`] with `local` names resolved before the document's
    /// (ADR-0024: the named dimensions of a sketch, inside that sketch).
    pub fn eval_expr_with(
        &self,
        src: &str,
        local: &dyn Fn(&str) -> Option<Quantity>,
    ) -> Result<Quantity, String> {
        let parsed = crate::index::parsed_expr(src);
        let expr = parsed.expr.as_ref().map_err(Clone::clone)?;
        expr.evaluate(&LocalResolver(self, local))
            .map_err(|e| e.to_string())
    }

    /// [`EvalContext::eval_value`] with `local` names resolved first (ADR-0024).
    pub fn eval_value_with(
        &self,
        v: &Value,
        local: &dyn Fn(&str) -> Option<Quantity>,
    ) -> Result<Value, String> {
        match v {
            Value::Expr(src) => self.eval_expr_with(src, local).map(|q| {
                if q.dimension().is_none() {
                    Value::Real(q.base_value())
                } else {
                    Value::Quantity(q)
                }
            }),
            other => Ok(other.clone()),
        }
    }

    /// Evaluates a property value: expressions are evaluated, other values are cloned.
    pub fn eval_value(&self, v: &Value) -> Result<Value, String> {
        match v {
            Value::Expr(src) => self.eval_expr(src).map(|q| {
                if q.dimension().is_none() {
                    Value::Real(q.base_value())
                } else {
                    Value::Quantity(q)
                }
            }),
            other => Ok(other.clone()),
        }
    }
}

/// Resolver trying `local` names first, then the document (ADR-0024).
struct LocalResolver<'c, 'a, 'l>(&'c EvalContext<'a>, &'l dyn Fn(&str) -> Option<Quantity>);

impl gustave_expr::Resolver for LocalResolver<'_, '_, '_> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        (self.1)(path).or_else(|| self.0.resolve_path(path))
    }
}

struct CtxResolver<'c, 'a>(&'c EvalContext<'a>);

impl gustave_expr::Resolver for CtxResolver<'_, '_> {
    fn resolve(&self, path: &str) -> Option<Quantity> {
        self.0.resolve_path(path)
    }
}

/// Evaluation logic of an object kind.
pub trait Feature: Send + Sync {
    /// Object kind handled (e.g. `core.parameter`).
    fn kind(&self) -> &'static str;

    /// Evaluates the object. Errors must be human-readable: they are shown to the user.
    fn evaluate(&self, ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, crate::Fault>;

    /// Whether `object` is still evaluated although its input `input` is in error or
    /// blocked (default: `false`, the object is then `Blocked`). A feature returning
    /// `true` reads no outputs from `input` (it has none) and must fall back on
    /// something valid itself — e.g. the previous version of a body, the failed feature
    /// being transparent like a suppressed one.
    ///
    /// Conception (français) : une fonction en erreur ne bloque que ce qui en dépend
    /// réellement (revue R-801) ; c'est la fonction aval qui sait si elle peut s'en
    /// passer, le recalcul générique ne le devine pas.
    fn passes_failed_input(&self, doc: &Document, object: &Object, input: ObjectId) -> bool {
        let _ = (doc, object, input);
        false
    }

    /// Called before an object of this kind is deleted through a deletion plan
    /// ([`FeatureRegistry::plan_delete`], used by `core.object.delete`): the feature may
    /// veto the deletion or extend it. Default: nothing.
    fn before_delete(&self, doc: &Document, object: &Object, plan: &mut crate::DeletePlan) {
        let _ = (doc, object, plan);
    }
}

/// Default evaluation for kinds without a dedicated feature: every property is evaluated
/// (expressions computed, other values copied) into an output of the same key.
pub(crate) fn evaluate_generic(
    ctx: &EvalContext<'_>,
    object: &Object,
) -> Result<Outputs, crate::Fault> {
    object
        .props
        .iter()
        .map(|(k, v)| {
            ctx.eval_value(v)
                .map(|v| (k.clone(), v))
                .map_err(|e| crate::Fault::generic(format!("{k}: {e}")))
        })
        .collect()
}

/// A named parameter: property `value` (expression or quantity), optional `unit` used to
/// check the expected dimension (e.g. `"mm"`). Output: `value`.
pub struct ParameterFeature;

impl Feature for ParameterFeature {
    fn kind(&self) -> &'static str {
        "core.parameter"
    }

    fn evaluate(&self, ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, crate::Fault> {
        let raw = object.props.get("value").ok_or_else(|| {
            crate::Fault::new(
                crate::codes::OBJECT_MISSING_PROPERTY,
                "missing property `value`",
            )
            .with("key", "value")
        })?;
        let value = ctx.eval_value_fault(raw)?;
        if let Some(Value::Text(unit)) = object.props.get("unit") {
            let expected = gustave_units::parse_unit_expr(unit)
                .map_err(|e| e.to_string())?
                .dimension;
            let got = value.as_quantity().map(|q| q.dimension());
            if got != Some(expected) {
                let got = got.map_or_else(|| value.type_name().to_string(), |d| d.to_string());
                return Err(crate::Fault::new(
                    crate::codes::PARAM_UNIT_MISMATCH,
                    format!("expected a value in {unit} (dimension {expected}), got {got}"),
                )
                .with("unit", unit.as_str())
                .with("expected", expected.to_string())
                .with("got", got));
            }
        }
        let mut out = Outputs::new();
        out.insert("value".into(), value);
        Ok(out)
    }
}

/// Registry of features by kind.
#[derive(Clone)]
pub struct FeatureRegistry {
    features: HashMap<&'static str, Arc<dyn Feature>>,
    pub(crate) delete_hooks: Vec<(&'static str, Arc<crate::DeleteHook>)>,
    pub(crate) insert_hooks: Vec<(&'static str, Arc<InsertHook>)>,
}

/// Signature of an insertion hook ([`FeatureRegistry::add_insert_hook`]): given the
/// document and an object just created above the rollback bar, returns property edits
/// `(object, key, value)` to apply in the same undo step (`None` removes the property).
pub type InsertHook =
    dyn Fn(&Document, &Object) -> Vec<(ObjectId, String, Option<Value>)> + Send + Sync;

impl Default for FeatureRegistry {
    /// Registry with the core features (`core.parameter`).
    fn default() -> Self {
        let mut r = Self {
            features: HashMap::new(),
            delete_hooks: Vec::new(),
            insert_hooks: Vec::new(),
        };
        r.register(ParameterFeature);
        r
    }
}

impl FeatureRegistry {
    /// Registers (or replaces) a feature.
    pub fn register(&mut self, f: impl Feature + 'static) {
        self.features.insert(f.kind(), Arc::new(f));
    }

    /// Feature for a kind, if registered.
    pub fn get(&self, kind: &str) -> Option<&Arc<dyn Feature>> {
        self.features.get(kind)
    }

    /// Registers an insertion hook, called for every object created while the document is
    /// rolled back (inserted in the middle of the tree), e.g. to splice a new feature into
    /// a chain of features whose later members must now build on it. `name` identifies the
    /// hook (replacing one of the same name). Run by the operation registry after each
    /// operation ([`FeatureRegistry::run_insert_hooks`]).
    pub fn add_insert_hook(
        &mut self,
        name: &'static str,
        hook: impl Fn(&Document, &Object) -> Vec<(ObjectId, String, Option<Value>)>
        + Send
        + Sync
        + 'static,
    ) {
        self.insert_hooks.retain(|(n, _)| *n != name);
        self.insert_hooks.push((name, Arc::new(hook)));
    }

    /// Names of the registered insertion hooks.
    pub fn insert_hooks(&self) -> Vec<&'static str> {
        self.insert_hooks.iter().map(|(n, _)| *n).collect()
    }

    /// Runs the insertion hooks on objects just created (`created`, in creation order) and
    /// applies their edits in one transaction. Objects that are not followed by older
    /// objects (appended at the end) are skipped. Returns the number of edits.
    pub fn run_insert_hooks(
        &self,
        doc: &mut Document,
        created: &[ObjectId],
        origin: &str,
    ) -> Result<usize, DocError> {
        if self.insert_hooks.is_empty() || created.is_empty() {
            return Ok(0);
        }
        let mut edits = Vec::new();
        for id in created {
            let Some(o) = doc.get(*id) else { continue };
            let pos = doc.position(*id).unwrap_or(usize::MAX);
            let mid_tree = doc
                .objects()
                .skip(pos.saturating_add(1))
                .any(|later| !created.contains(&later.id));
            if !mid_tree {
                continue;
            }
            for (_, hook) in &self.insert_hooks {
                edits.extend(hook(doc, o));
            }
        }
        let n = edits.len();
        if n > 0 {
            doc.transact("Insert in the tree", origin, |t| {
                for (id, key, value) in edits {
                    t.set(id, &key, value)?;
                }
                Ok::<_, DocError>(())
            })?;
        }
        Ok(n)
    }

    /// Registered kinds, sorted.
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut k: Vec<_> = self.features.keys().copied().collect();
        k.sort_unstable();
        k
    }
}
