//! Index of names and references of a document, maintained by [`crate::Document::apply`].
//!
//! Choix de conception :
//! - Toute modification du document passe par `Document::apply` (transactions, annuler,
//!   refaire, fusions) : c'est le seul endroit qui met à jour l'index, qui reste donc exact
//!   sans reconstruction. `Document::from_parts` le construit une fois au chargement.
//! - Pour chaque objet on garde ses références brutes : identifiants (entrées explicites,
//!   valeurs `Ref`) et noms de tête utilisés dans ses expressions (`d1`, `Sketch1` pour
//!   `Sketch1.width`), **résolus ou non**. Les dépendants d'un objet sont alors les objets
//!   qui citent son identifiant ou son nom actuel : renommer un objet ou créer un objet dont
//!   le nom était déjà cité met les dépendances à jour sans rien recalculer.
//! - L'index est partagé (`Arc`) entre les copies d'un document (aperçus, instantanés de
//!   l'interface) et copié à la première écriture (`Arc::make_mut`).
//! - Les expressions analysées (AST et références) sont mémoïsées dans un cache global,
//!   partagé par l'évaluation et le calcul des dépendances.

use crate::{Object, ObjectId, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};

/// An expression parsed once: its syntax tree (or the parse error, reported at recompute)
/// and the paths it references.
#[derive(Debug)]
pub(crate) struct ParsedExpr {
    /// Syntax tree, or the parse error message.
    pub expr: Result<gustave_expr::Expr, String>,
    /// Referenced paths (`d1`, `Sketch1.width`); empty when the expression does not parse.
    pub refs: Vec<String>,
}

/// Parsed form of an expression source, memoized: documents evaluate and analyse the same
/// sources many times (recompute, dependency analysis, previews).
pub(crate) fn parsed_expr(src: &str) -> Arc<ParsedExpr> {
    static CACHE: OnceLock<RwLock<HashMap<String, Arc<ParsedExpr>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache.read().ok().and_then(|c| c.get(src).cloned()) {
        return hit;
    }
    let parsed = Arc::new(match gustave_expr::parse(src) {
        Ok(e) => ParsedExpr {
            refs: e.references().into_iter().collect(),
            expr: Ok(e),
        },
        Err(e) => ParsedExpr {
            expr: Err(e.to_string()),
            refs: Vec::new(),
        },
    });
    if let Ok(mut c) = cache.write() {
        // Borne grossière : les sources distinctes d'une session restent bien en deçà.
        if c.len() > 100_000 {
            c.clear();
        }
        c.insert(src.to_string(), parsed.clone());
    }
    parsed
}

/// Head name of an expression path (`Sketch1` for `Sketch1.width`).
pub(crate) fn path_head(path: &str) -> &str {
    path.split('.').next().unwrap_or(path)
}

/// Raw references of one object.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ObjRefs {
    /// Explicit inputs and `Ref`/`Refs` values (sorted, unique; possibly dangling).
    pub ids: Vec<ObjectId>,
    /// Head names used in expressions (sorted, unique; possibly unresolved).
    pub names: Vec<String>,
}

impl ObjRefs {
    /// References of an object.
    pub fn of(o: &Object) -> Self {
        let mut ids = o.inputs.clone();
        let mut names = Vec::new();
        for v in o.props.values() {
            ids.extend(v.referenced_ids());
            if let Value::Expr(src) = v {
                names.extend(
                    parsed_expr(src)
                        .refs
                        .iter()
                        .map(|p| path_head(p).to_string()),
                );
            }
        }
        ids.sort();
        ids.dedup();
        names.sort();
        names.dedup();
        Self { ids, names }
    }
}

/// Names and reverse references of a document.
#[derive(Debug, Clone, Default)]
pub(crate) struct DocIndex {
    /// Object by name.
    pub names: HashMap<String, ObjectId>,
    /// References of every object.
    refs: HashMap<ObjectId, ObjRefs>,
    /// Objects using a head name in an expression.
    name_users: HashMap<String, HashSet<ObjectId>>,
    /// Objects citing an id (inputs, `Ref` values).
    id_users: HashMap<ObjectId, HashSet<ObjectId>>,
}

impl DocIndex {
    /// Index of a list of objects.
    pub fn build<'a>(objects: impl IntoIterator<Item = &'a Object>) -> Self {
        let mut ix = Self::default();
        for o in objects {
            ix.names.insert(o.name.clone(), o.id);
            ix.set_refs(o);
        }
        ix
    }

    /// Records (or refreshes) the references of an object.
    pub fn set_refs(&mut self, o: &Object) {
        let new = ObjRefs::of(o);
        if self.refs.get(&o.id) == Some(&new) {
            return;
        }
        self.drop_refs(o.id);
        for n in &new.names {
            self.name_users.entry(n.clone()).or_default().insert(o.id);
        }
        for i in &new.ids {
            self.id_users.entry(*i).or_default().insert(o.id);
        }
        self.refs.insert(o.id, new);
    }

    /// Forgets the references of an object.
    pub fn drop_refs(&mut self, id: ObjectId) {
        let Some(old) = self.refs.remove(&id) else {
            return;
        };
        for n in &old.names {
            if let Some(users) = self.name_users.get_mut(n) {
                users.remove(&id);
                if users.is_empty() {
                    self.name_users.remove(n);
                }
            }
        }
        for i in &old.ids {
            if let Some(users) = self.id_users.get_mut(i) {
                users.remove(&id);
                if users.is_empty() {
                    self.id_users.remove(i);
                }
            }
        }
    }

    /// References of an object.
    pub fn refs(&self, id: ObjectId) -> Option<&ObjRefs> {
        self.refs.get(&id)
    }

    /// Objects using the head name `name` in an expression (no particular order).
    pub fn name_users(&self, name: &str) -> impl Iterator<Item = ObjectId> + '_ {
        self.name_users.get(name).into_iter().flatten().copied()
    }

    /// Objects referencing `id` (whose current name is `name`), in no particular order; may
    /// contain `id` itself.
    pub fn users(&self, id: ObjectId, name: &str) -> impl Iterator<Item = ObjectId> + '_ {
        let by_id = self.id_users.get(&id).into_iter().flatten();
        let by_name = self
            .name_users
            .get(name)
            .into_iter()
            .flatten()
            .filter(move |u| !self.id_users.get(&id).is_some_and(|s| s.contains(u)));
        by_id.chain(by_name).copied()
    }
}
