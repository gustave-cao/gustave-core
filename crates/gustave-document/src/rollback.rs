//! Rollback bar and object order.
//!
//! Choix de conception (voir `docs/adr/0015-barre-de-reprise.md`) :
//! - L'ordre des objets du document **est** l'arbre de construction. La barre de reprise
//!   est une position dans cet ordre, enregistrée avec le document
//!   ([`crate::Metadata::rollback`]) sous la forme du **premier objet sous la barre**
//!   (`None` : barre en fin de document). Un identifiant plutôt qu'un indice : stable
//!   pour Git et pour les fusions.
//! - Les objets sous la barre sont « mis de côté » (*rolled back*) : ils ne sont pas
//!   recalculés, n'ont pas de sorties, et leur état reste `Dirty` (ils sont à recalculer
//!   quand la barre redescend) ; [`Document::is_rolled_back`] les distingue des objets
//!   désactivés ou en erreur. Exception : les types **globaux** ([`GLOBAL_KINDS`], les
//!   paramètres) ne sont jamais mis de côté, où qu'ils soient.
//! - Point d'insertion : un objet créé pendant que la barre est remontée est placé juste
//!   au-dessus de la barre ([`Document::insertion_index`]) ; créer plusieurs objets de
//!   suite les place dans l'ordre de création. Toutes les opérations qui créent passent
//!   par [`Transaction::add`], donc toutes respectent le point d'insertion.
//! - Règle de dépendance : au-dessus de la barre, un objet ne peut pas utiliser un objet
//!   mis de côté ([`DocError::DependencyOrder`]) ; un déplacement
//!   ([`Transaction::move_before`], [`Transaction::move_after`]) doit garder chaque objet
//!   après tout ce qu'il utilise (les types globaux sont exemptés). Remonter la barre
//!   au-dessus d'un objet dont dépendent des objets plus bas est permis (ils sont mis de
//!   côté avec lui).
//! - Déplacer la barre, insérer et réordonner sont des [`Change`]s ordinaires : un pas
//!   d'annulation, refaire possible.

use crate::{Change, DocError, Document, ObjectId, Transaction, Value};
use std::collections::HashMap;

/// Kinds of objects that are global: never rolled back wherever they are in the order,
/// and exempt from the order rule (parameters).
pub const GLOBAL_KINDS: &[&str] = &["core.parameter"];

/// `true` for kinds that are never rolled back ([`GLOBAL_KINDS`]).
pub fn is_global_kind(kind: &str) -> bool {
    GLOBAL_KINDS.contains(&kind)
}

impl Document {
    /// First object below the rollback bar, or `None` when the bar is at the end.
    pub fn rollback(&self) -> Option<ObjectId> {
        self.meta
            .rollback
            .filter(|id| self.objects.contains_key(id))
    }

    /// Position of the bar for a given anchor: index of the anchor, or the number of
    /// objects when the bar is at the end (or the anchor is unknown).
    pub(crate) fn bar_index(&self, anchor: Option<ObjectId>) -> usize {
        anchor
            .and_then(|id| self.objects.get_index_of(&id))
            .unwrap_or(self.objects.len())
    }

    /// Number of objects above the rollback bar.
    pub fn rollback_index(&self) -> usize {
        self.bar_index(self.meta.rollback)
    }

    /// Where new objects go: right above the rollback bar (the end of the document when
    /// the bar is at the end).
    pub fn insertion_index(&self) -> usize {
        self.rollback_index()
    }

    /// Position of an object in the document order.
    pub fn position(&self, id: ObjectId) -> Option<usize> {
        self.objects.get_index_of(&id)
    }

    /// `true` when the object is below the rollback bar and not of a global kind: it is
    /// not evaluated and has no outputs (a state distinct from suppressed or in error).
    pub fn is_rolled_back(&self, id: ObjectId) -> bool {
        let Some(bar) = self.rollback().and_then(|r| self.position(r)) else {
            return false;
        };
        match self.objects.get_full(&id) {
            Some((i, _, o)) => i >= bar && !is_global_kind(&o.kind),
            None => false,
        }
    }

    /// Ids of the rolled-back objects, in document order.
    pub fn rolled_back(&self) -> Vec<ObjectId> {
        let bar = self.rollback_index();
        self.objects
            .values()
            .skip(bar)
            .filter(|o| !is_global_kind(&o.kind))
            .map(|o| o.id)
            .collect()
    }

    /// Direct dependencies of one object (see [`Document::dependency_map`]).
    pub fn object_dependencies(&self, id: ObjectId) -> Vec<ObjectId> {
        match self.objects.get(&id) {
            Some(o) => self.deps_of(o, &self.names()),
            None => Vec::new(),
        }
    }

    /// Objects a single value refers to (references and names used in expressions).
    pub(crate) fn value_dependencies(&self, v: &Value) -> Vec<ObjectId> {
        let names = self.names();
        let mut deps = v.referenced_ids();
        if let Value::Expr(src) = v {
            for path in crate::document::expr_references(src).iter() {
                let head = path.split('.').next().unwrap_or(path);
                if let Some(id) = names.get(head) {
                    deps.push(*id);
                }
            }
        }
        deps
    }

    pub(crate) fn names(&self) -> HashMap<&str, ObjectId> {
        self.objects
            .values()
            .map(|o| (o.name.as_str(), o.id))
            .collect()
    }

    fn name_of(&self, id: ObjectId) -> String {
        self.get(id)
            .map_or_else(|| id.to_string(), |o| o.name.clone())
    }

    /// Checks that moving `id` to position `to` (as `IndexMap::move_index`) keeps every
    /// object after the objects it uses. Global kinds are exempt. The error names the
    /// violated dependency.
    pub fn check_move(&self, id: ObjectId, to: usize) -> Result<(), DocError> {
        let from = self.position(id).ok_or(DocError::NotFound(id))?;
        if to >= self.objects.len() {
            return Err(DocError::Reorder(format!(
                "position {to} is out of range (the document has {} objects)",
                self.objects.len()
            )));
        }
        let new_pos = |k: usize| -> usize {
            if k == from {
                to
            } else if from < to && k > from && k <= to {
                k - 1
            } else if to < from && k >= to && k < from {
                k + 1
            } else {
                k
            }
        };
        let moved = &self.objects[from];
        if is_global_kind(&moved.kind) {
            return Ok(());
        }
        let deps = self.dependency_map();
        let global = |d: &ObjectId| self.get(*d).is_some_and(|o| is_global_kind(&o.kind));
        for d in deps.get(&id).into_iter().flatten() {
            let Some(pd) = self.position(*d) else {
                continue;
            };
            if !global(d) && new_pos(pd) > to {
                return Err(DocError::DependencyOrder {
                    dependant: moved.name.clone(),
                    dependency: self.name_of(*d),
                });
            }
        }
        for (u, ins) in &deps {
            if !ins.contains(&id) || global(u) {
                continue;
            }
            let Some(pu) = self.position(*u) else {
                continue;
            };
            if new_pos(pu) < to {
                return Err(DocError::DependencyOrder {
                    dependant: self.name_of(*u),
                    dependency: moved.name.clone(),
                });
            }
        }
        Ok(())
    }
}

impl Transaction<'_> {
    /// Moves the rollback bar: `Some(id)` puts it right above `id` (`id` and every
    /// non-global object after it are rolled back), `None` puts it at the end (everything
    /// is evaluated). One recorded change (undoable).
    pub fn set_rollback(&mut self, first_rolled_back: Option<ObjectId>) -> Result<(), DocError> {
        if let Some(id) = first_rolled_back {
            if self.doc.get(id).is_none() {
                return Err(DocError::NotFound(id));
            }
        }
        // Barre « au-dessus de rien » = barre en fin de document.
        let old = self.doc.rollback();
        if old == first_rolled_back {
            return Ok(());
        }
        self.record(Change::SetRollback {
            old: self.doc.meta.rollback,
            new: first_rolled_back,
        })
    }

    /// Moves an object to position `to` of the document order (`IndexMap::move_index`
    /// semantics), checking dependencies ([`Document::check_move`]). The rollback bar keeps
    /// its place: if `id` is the first rolled-back object, the bar is first re-anchored on
    /// the next object.
    pub fn move_to(&mut self, id: ObjectId, to: usize) -> Result<(), DocError> {
        let from = self.doc.position(id).ok_or(DocError::NotFound(id))?;
        if from == to {
            return Ok(());
        }
        self.doc.check_move(id, to)?;
        if self.doc.rollback() == Some(id) {
            let next = self.doc.objects.get_index(from + 1).map(|(k, _)| *k);
            self.set_rollback(next)?;
        }
        self.record(Change::MoveObject { id, from, to })
    }

    /// Moves `id` right before `other` (see [`Transaction::move_to`]). Moving an object
    /// right before the first rolled-back object puts it above the bar.
    pub fn move_before(&mut self, id: ObjectId, other: ObjectId) -> Result<(), DocError> {
        let (from, at) = self.positions(id, other)?;
        self.move_to(id, if from < at { at - 1 } else { at })
    }

    /// Moves `id` right after `other` (see [`Transaction::move_to`]).
    pub fn move_after(&mut self, id: ObjectId, other: ObjectId) -> Result<(), DocError> {
        let (from, at) = self.positions(id, other)?;
        self.move_to(id, if from < at { at } else { at + 1 })
    }

    fn positions(&self, id: ObjectId, other: ObjectId) -> Result<(usize, usize), DocError> {
        let from = self.doc.position(id).ok_or(DocError::NotFound(id))?;
        let at = self.doc.position(other).ok_or(DocError::NotFound(other))?;
        if from == at {
            return Err(DocError::Reorder(format!(
                "cannot move `{}` relative to itself",
                self.doc.name_of(id)
            )));
        }
        Ok((from, at))
    }

    /// Refuses that an evaluated object (above the bar, or global) uses a rolled-back one.
    pub(crate) fn check_uses(&self, id: ObjectId, deps: &[ObjectId]) -> Result<(), DocError> {
        if self.doc.rollback().is_none() || self.doc.is_rolled_back(id) {
            return Ok(());
        }
        match deps
            .iter()
            .find(|d| **d != id && self.doc.is_rolled_back(**d))
        {
            Some(d) => Err(DocError::DependencyOrder {
                dependant: self.doc.name_of(id),
                dependency: self.doc.name_of(*d),
            }),
            None => Ok(()),
        }
    }
}
