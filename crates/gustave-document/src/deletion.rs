//! Deletion guards: features and applications may veto or extend the deletion of objects.
//!
//! Choix de conception : la suppression d'un objet passe par un [`DeletePlan`] construit par
//! [`FeatureRegistry::plan_delete`]. Chaque objet concerné est soumis
//! 1. à la [`Feature`](crate::Feature) de son type (`Feature::before_delete`), puis
//! 2. aux crochets génériques de l'application ([`FeatureRegistry::add_delete_hook`]), qui
//!    voient tous les types (règles transverses : « un appareil encore placé sur un folio »).
//!
//! Un crochet peut **refuser** (`veto`, avec une raison lisible : toutes les raisons sont
//! listées dans l'erreur) ou **étendre** la suppression (`also_remove` d'autres objets,
//! `also_set` pour nettoyer une propriété ailleurs). Les objets ajoutés sont eux-mêmes soumis
//! aux crochets. Le plan est appliqué dans **une** transaction : modifications d'abord, puis
//! suppressions des objets ajoutés (les derniers découverts d'abord), puis l'objet visé.
//! Les opérations qui suppriment des objets génériquement (`core.object.delete`) passent
//! par ce mécanisme ; une application n'a donc plus besoin de surcharger l'opération.

use crate::{DocError, Document, FeatureRegistry, Object, ObjectId, Transaction, Value};

/// Signature of an application-wide deletion hook.
pub type DeleteHook = dyn Fn(&Document, &Object, &mut DeletePlan) + Send + Sync;

/// What deleting an object implies: vetoes, extra objects to delete, properties to clear.
#[derive(Debug, Clone, PartialEq)]
pub struct DeletePlan {
    target: ObjectId,
    name: String,
    reasons: Vec<String>,
    remove: Vec<ObjectId>,
    edits: Vec<(ObjectId, String, Option<Value>)>,
}

impl DeletePlan {
    fn new(target: &Object) -> Self {
        Self {
            target: target.id,
            name: target.name.clone(),
            reasons: Vec::new(),
            remove: vec![target.id],
            edits: Vec::new(),
        }
    }

    /// Object whose deletion was requested.
    pub fn target(&self) -> ObjectId {
        self.target
    }

    /// Refuses the deletion; `reason` is shown to the user (and to language models).
    pub fn veto(&mut self, reason: impl Into<String>) {
        let r = reason.into();
        if !self.reasons.contains(&r) {
            self.reasons.push(r);
        }
    }

    /// Deletes another object together with the target (cascade). It goes through the
    /// hooks as well.
    pub fn also_remove(&mut self, id: ObjectId) {
        if !self.remove.contains(&id) {
            self.remove.push(id);
        }
    }

    /// Sets (or with `None`, removes) a property of another object in the same transaction,
    /// e.g. to drop a reference to the deleted object.
    pub fn also_set(&mut self, id: ObjectId, key: impl Into<String>, value: Option<Value>) {
        self.edits.push((id, key.into(), value));
    }

    /// Reasons of the vetoes (empty when the deletion may proceed).
    pub fn reasons(&self) -> &[String] {
        &self.reasons
    }

    /// Every object the plan deletes, the target first.
    pub fn removed(&self) -> &[ObjectId] {
        &self.remove
    }

    /// Fails with [`DocError::DeletionRefused`] if a hook vetoed the deletion.
    pub fn check(&self) -> Result<(), DocError> {
        if self.reasons.is_empty() {
            Ok(())
        } else {
            Err(DocError::DeletionRefused {
                name: self.name.clone(),
                reasons: self.reasons.clone(),
            })
        }
    }
}

impl FeatureRegistry {
    /// Registers an application-wide deletion hook, called for every object about to be
    /// deleted (whatever its kind). `name` identifies the hook (replacing one of the same
    /// name).
    pub fn add_delete_hook(
        &mut self,
        name: &'static str,
        hook: impl Fn(&Document, &Object, &mut DeletePlan) + Send + Sync + 'static,
    ) {
        self.delete_hooks.retain(|(n, _)| *n != name);
        self.delete_hooks.push((name, std::sync::Arc::new(hook)));
    }

    /// Names of the registered deletion hooks.
    pub fn delete_hooks(&self) -> Vec<&'static str> {
        self.delete_hooks.iter().map(|(n, _)| *n).collect()
    }

    /// Builds the deletion plan of `id`: asks the feature of every concerned object and the
    /// application hooks. The plan may contain vetoes ([`DeletePlan::check`]).
    pub fn plan_delete(&self, doc: &Document, id: ObjectId) -> Result<DeletePlan, DocError> {
        let target = doc.get(id).ok_or(DocError::NotFound(id))?;
        let mut plan = DeletePlan::new(target);
        let mut i = 0;
        while let Some(cur) = plan.remove.get(i).copied() {
            i += 1;
            let Some(o) = doc.get(cur) else {
                continue;
            };
            if let Some(f) = self.get(&o.kind) {
                f.before_delete(doc, o, &mut plan);
            }
            for (_, hook) in &self.delete_hooks {
                hook(doc, o, &mut plan);
            }
        }
        Ok(plan)
    }
}

impl Transaction<'_> {
    /// Applies a deletion plan (see [`FeatureRegistry::plan_delete`]): refused if vetoed;
    /// otherwise edits, then extra objects (last discovered first), then the target.
    /// Returns the deleted objects.
    pub fn remove_planned(&mut self, plan: &DeletePlan) -> Result<Vec<Object>, DocError> {
        plan.check()?;
        for (id, key, value) in &plan.edits {
            if plan.remove.contains(id) {
                continue;
            }
            self.set(*id, key, value.clone())?;
        }
        let mut removed = Vec::new();
        for id in plan.remove.iter().rev() {
            if self.doc().get(*id).is_some() {
                removed.push(self.remove(*id)?);
            }
        }
        removed.reverse();
        Ok(removed)
    }
}
