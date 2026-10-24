use crate::index::{DocIndex, path_head};
use crate::transaction::Transaction;
use crate::{Change, DocError, Object, ObjectId, ObjectState, TransactionRecord, Value};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Direct dependencies of every object, in document order ([`Document::dependency_map`]).
pub(crate) type DepMap = IndexMap<ObjectId, Vec<ObjectId>>;

/// Journal of the changes applied to a document while at least one reader is interested
/// ([`Document::begin_journal`]). Not copied with the document: a copy starts with none.
#[derive(Debug, Default)]
pub(crate) struct Journal {
    depth: usize,
    entries: Vec<JournalEntry>,
}

/// One change recorded by a journal ([`Document::begin_journal`]), with the state of the
/// object it touches just before it was applied.
#[derive(Debug, Clone)]
pub struct JournalEntry {
    /// The change, as applied.
    pub change: Change,
    /// The touched object before the change (`None`: it did not exist, or the change
    /// touches no object). Shared with the document: recording it copies nothing.
    pub before: Option<Arc<Object>>,
}

impl Clone for Journal {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Position in the change journal returned by [`Document::begin_journal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a journal must be closed with Document::end_journal"]
pub struct JournalMark {
    depth: usize,
    start: usize,
}

/// Current document schema version (see `gustave-spec`).
pub const SCHEMA_VERSION: u32 = 1;

/// Document-level metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    /// Document identifier.
    pub id: Uuid,
    /// Title.
    pub title: String,
    /// Schema version of the serialized form.
    pub schema_version: u32,
    /// Preferred display unit for lengths.
    pub length_unit: String,
    /// Preferred display unit for angles.
    pub angle_unit: String,
    /// Rollback bar: the first object **below** the bar (rolled back), `None` when the bar
    /// is at the end of the document. Change it through [`Transaction::set_rollback`] (one
    /// undo step); see [`Document::rollback`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<ObjectId>,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            id: Uuid::now_v7(),
            title: String::new(),
            schema_version: SCHEMA_VERSION,
            length_unit: "mm".into(),
            angle_unit: "deg".into(),
            rollback: None,
        }
    }
}

/// Handle of an open grouped transaction ([`Document::begin_group`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a group must be committed or aborted"]
pub struct GroupMark {
    depth: usize,
}

/// A Gustave document: metadata + ordered object graph + history + evaluation results.
///
/// Cloning is cheap: objects, outputs, history and indexes are shared (`Arc`) and copied
/// on write, so previews and interface snapshots do not deep-copy the model.
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Metadata.
    pub meta: Metadata,
    // Objets partagés entre copies (aperçus, instantanés de l'interface), copiés à
    // l'écriture (`Arc::make_mut`).
    pub(crate) objects: IndexMap<ObjectId, Arc<Object>>,
    // Les enregistrements sont partagés (`Arc`) : cloner un document pour un aperçu ne
    // recopie pas tout l'historique.
    pub(crate) undo: Vec<Arc<TransactionRecord>>,
    pub(crate) redo: Vec<Arc<TransactionRecord>>,
    /// Open grouped transactions: length of the undo stack when each group was opened.
    pub(crate) groups: Vec<usize>,
    pub(crate) states: HashMap<ObjectId, ObjectState>,
    pub(crate) outputs: HashMap<ObjectId, Arc<crate::Outputs>>,
    /// Names and reverse references, maintained by [`Document::apply`].
    pub(crate) index: Arc<DocIndex>,
    /// Cached dependency map, dropped by every change that can alter it.
    pub(crate) deps: OnceLock<Arc<DepMap>>,
    pub(crate) journal: Journal,
    /// Object whose dependants are not recomputed for now ([`Document::defer_dependants`]):
    /// evaluation state, not saved, ignored by equality.
    pub(crate) deferred: Option<ObjectId>,
}

impl PartialEq for Document {
    /// Two documents are equal when their metadata and objects are equal (history and
    /// evaluation caches are ignored).
    fn eq(&self, o: &Self) -> bool {
        self.meta == o.meta && self.objects == o.objects
    }
}

impl Document {
    /// Creates an empty document.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            meta: Metadata {
                title: title.into(),
                ..Metadata::default()
            },
            ..Self::default()
        }
    }

    /// Builds a document from metadata and objects (e.g. when loading a file). A rollback
    /// bar naming an object that does not exist is dropped (bar at the end).
    pub fn from_parts(mut meta: Metadata, objects: Vec<Object>) -> Result<Self, DocError> {
        if meta.schema_version > SCHEMA_VERSION {
            return Err(DocError::SchemaVersion {
                found: meta.schema_version,
                supported: SCHEMA_VERSION,
            });
        }
        let mut names = HashSet::new();
        for o in &objects {
            if !names.insert(o.name.clone()) {
                return Err(DocError::DuplicateName(o.name.clone()));
            }
        }
        if meta
            .rollback
            .is_some_and(|r| !objects.iter().any(|o| o.id == r))
        {
            meta.rollback = None;
        }
        Ok(Self {
            meta,
            index: Arc::new(DocIndex::build(&objects)),
            objects: objects.into_iter().map(|o| (o.id, Arc::new(o))).collect(),
            ..Self::default()
        })
    }

    /// Objects in document order.
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values().map(|o| &**o)
    }

    /// Number of objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Returns `true` if the document has no object.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Object by id.
    pub fn get(&self, id: ObjectId) -> Option<&Object> {
        self.objects.get(&id).map(|o| &**o)
    }

    /// Object by name (constant time: names are indexed).
    pub fn by_name(&self, name: &str) -> Option<&Object> {
        self.index.names.get(name).and_then(|id| self.get(*id))
    }

    /// Resolves an object reference given either a name or an id string.
    pub fn resolve(&self, name_or_id: &str) -> Result<&Object, DocError> {
        if let Some(o) = self.by_name(name_or_id) {
            return Ok(o);
        }
        name_or_id
            .parse::<ObjectId>()
            .ok()
            .and_then(|id| self.get(id))
            .ok_or_else(|| DocError::NameNotFound(name_or_id.to_string()))
    }

    /// Returns a fresh unique name `prefix1`, `prefix2`, …
    pub fn unique_name(&self, prefix: &str) -> String {
        (1..)
            .map(|i| format!("{prefix}{i}"))
            .find(|n| self.by_name(n).is_none())
            .unwrap_or_else(|| prefix.to_string())
    }

    /// Evaluation state of an object.
    pub fn state(&self, id: ObjectId) -> ObjectState {
        self.states.get(&id).cloned().unwrap_or_default()
    }

    /// Defers the recompute of everything downstream of `root` (`None`: nothing is
    /// deferred, the next [`Document::recompute`] catches up). Deferred objects that
    /// become dirty stay `Dirty` and **keep their previous outputs**; `root` itself and
    /// everything upstream are recomputed as usual.
    ///
    /// Conception (français) : pendant l'édition d'une esquisse déjà utilisée, chaque
    /// trait validé ouvre un instant le contour ; recalculer l'aval à chaque trait met la
    /// pièce en erreur au milieu du tracé (revue R-115) et coûte une reconstruction 3D par
    /// clic (R-808). L'interface diffère donc l'aval de l'esquisse éditée et le rattrape à
    /// « Terminer l'esquisse ». C'est un état d'évaluation, comme la barre de reprise
    /// mais sans effacer les sorties : il n'est ni enregistré ni annulable.
    pub fn defer_dependants(&mut self, root: Option<ObjectId>) {
        self.deferred = root.filter(|id| self.objects.contains_key(id));
    }

    /// The object whose dependants are deferred ([`Document::defer_dependants`]).
    pub fn deferred_root(&self) -> Option<ObjectId> {
        self.deferred.filter(|id| self.objects.contains_key(id))
    }

    /// Objects whose recompute is deferred: every transitive dependant of
    /// [`Document::deferred_root`] (empty when nothing is deferred).
    pub fn deferred_objects(&self) -> HashSet<ObjectId> {
        let mut out = HashSet::new();
        let Some(root) = self.deferred_root() else {
            return out;
        };
        let mut stack = self.users_of(root);
        while let Some(cur) = stack.pop() {
            if cur != root && out.insert(cur) {
                stack.extend(self.users_of(cur));
            }
        }
        out
    }

    /// `true` when the object is in error or blocked (no clone of the fault).
    pub fn is_failed(&self, id: ObjectId) -> bool {
        matches!(
            self.states.get(&id),
            Some(ObjectState::Error(_) | ObjectState::Blocked(_))
        )
    }

    /// Evaluated outputs of an object (after recompute).
    pub fn outputs(&self, id: ObjectId) -> Option<&crate::Outputs> {
        self.outputs.get(&id).map(|o| &**o)
    }

    /// Undo stack (oldest first): labels and structured calls (R-403).
    pub fn undo_records(&self) -> impl DoubleEndedIterator<Item = &TransactionRecord> {
        self.undo.iter().map(|t| t.as_ref())
    }

    /// Redo stack (the next step to redo last).
    pub fn redo_records(&self) -> impl DoubleEndedIterator<Item = &TransactionRecord> {
        self.redo.iter().map(|t| t.as_ref())
    }

    /// Number of undo steps.
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Records the operation call that made the last undo step (called by the operation
    /// registry right after the call, outside any group). Nothing happens when the
    /// history is empty.
    pub fn describe_last_step(&mut self, call: crate::OpCall) {
        if let Some(last) = self.undo.last_mut() {
            Arc::make_mut(last).call = Some(call);
        }
    }

    /// Labels of the undo stack (oldest first).
    pub fn undo_labels(&self) -> Vec<&str> {
        self.undo.iter().map(|t| t.label.as_str()).collect()
    }

    /// Labels of the redo stack (next redo last).
    pub fn redo_labels(&self) -> Vec<&str> {
        self.redo.iter().map(|t| t.label.as_str()).collect()
    }

    /// Runs `f` inside a transaction. On success the changes are committed as one undo step;
    /// on error every change is rolled back and the error is returned.
    ///
    /// Inside a group ([`Document::begin_group`]), the committed transaction becomes part of
    /// the group's single undo step.
    pub fn transact<R, E: From<DocError>>(
        &mut self,
        label: impl Into<String>,
        origin: impl Into<String>,
        f: impl FnOnce(&mut Transaction<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        let mut tx = Transaction {
            doc: self,
            changes: Vec::new(),
        };
        match f(&mut tx) {
            Ok(r) => {
                let changes = std::mem::take(&mut tx.changes);
                if !changes.is_empty() {
                    // Dans un groupe, la pile « refaire » n'est vidée qu'à la validation du
                    // groupe : une annulation du groupe doit la laisser intacte.
                    if self.groups.is_empty() {
                        self.redo.clear();
                    }
                    self.undo.push(Arc::new(TransactionRecord {
                        label: label.into(),
                        origin: origin.into(),
                        changes,
                        call: None,
                    }));
                }
                Ok(r)
            }
            Err(e) => {
                let changes = std::mem::take(&mut tx.changes);
                for c in changes.iter().rev() {
                    // Inverse of a change that was successfully applied cannot fail.
                    let _ = self.apply(&c.inverse());
                }
                Err(e)
            }
        }
    }

    /// Opens a grouped transaction: every transaction committed until the matching
    /// [`Document::commit_group`] is merged into **one** undo step, or rolled back together
    /// by [`Document::abort_group`]. Groups nest; marks must be closed innermost first.
    /// Undo and redo are refused while a group is open.
    pub fn begin_group(&mut self) -> GroupMark {
        self.groups.push(self.undo.len());
        GroupMark {
            depth: self.groups.len(),
        }
    }

    /// `true` while a grouped transaction is open.
    pub fn in_group(&self) -> bool {
        !self.groups.is_empty()
    }

    fn close_group(&mut self, mark: GroupMark) -> Result<usize, DocError> {
        if self.groups.len() != mark.depth {
            return Err(DocError::Group(
                "groups must be closed innermost first".into(),
            ));
        }
        let start = self.groups.pop().unwrap_or(0).min(self.undo.len());
        Ok(start)
    }

    /// Closes a group, merging its transactions into one undo step labelled `label`
    /// (nothing is recorded if the group made no change). Returns the number of changes.
    pub fn commit_group(
        &mut self,
        mark: GroupMark,
        label: impl Into<String>,
        origin: impl Into<String>,
    ) -> Result<usize, DocError> {
        let start = self.close_group(mark)?;
        let records: Vec<Arc<TransactionRecord>> = self.undo.drain(start..).collect();
        let changes: Vec<Change> = records
            .iter()
            .flat_map(|r| r.changes.iter().cloned())
            .collect();
        let n = changes.len();
        if n > 0 {
            if self.groups.is_empty() {
                self.redo.clear();
            }
            self.undo.push(Arc::new(TransactionRecord {
                label: label.into(),
                origin: origin.into(),
                changes,
                call: None,
            }));
        }
        Ok(n)
    }

    /// Like [`Document::commit_group`], with the label and origin of the group's first
    /// transaction (for wrappers that add follow-up changes to an operation's undo step).
    pub fn commit_group_merged(&mut self, mark: GroupMark) -> Result<usize, DocError> {
        let start = self.groups.get(mark.depth.wrapping_sub(1)).copied();
        let (label, origin) = start
            .and_then(|i| self.undo.get(i))
            .map(|r| (r.label.clone(), r.origin.clone()))
            .unwrap_or_default();
        self.commit_group(mark, label, origin)
    }

    /// Closes a group and rolls back every change made since [`Document::begin_group`].
    pub fn abort_group(&mut self, mark: GroupMark) -> Result<(), DocError> {
        let start = self.close_group(mark)?;
        let records: Vec<Arc<TransactionRecord>> = self.undo.drain(start..).collect();
        for r in records.iter().rev() {
            for c in r.changes.iter().rev() {
                self.apply(&c.inverse())?;
            }
        }
        Ok(())
    }

    /// Runs `f` as one grouped transaction ([`Document::begin_group`]): committed as a
    /// single undo step on success, entirely rolled back on error.
    pub fn group<R, E: From<DocError>>(
        &mut self,
        label: impl Into<String>,
        origin: impl Into<String>,
        f: impl FnOnce(&mut Document) -> Result<R, E>,
    ) -> Result<R, E> {
        let mark = self.begin_group();
        match f(self) {
            Ok(r) => {
                self.commit_group(mark, label, origin)?;
                Ok(r)
            }
            Err(e) => {
                self.abort_group(mark)?;
                Err(e)
            }
        }
    }

    /// Undoes the last transaction; returns its label.
    pub fn undo(&mut self) -> Result<String, DocError> {
        if self.in_group() {
            return Err(DocError::Group(
                "cannot undo inside a grouped transaction".into(),
            ));
        }
        let rec = self.undo.pop().ok_or(DocError::EmptyHistory("undo"))?;
        for c in rec.changes.iter().rev() {
            self.apply(&c.inverse())?;
        }
        let label = rec.label.clone();
        self.redo.push(rec);
        Ok(label)
    }

    /// Redoes the last undone transaction; returns its label.
    pub fn redo(&mut self) -> Result<String, DocError> {
        if self.in_group() {
            return Err(DocError::Group(
                "cannot redo inside a grouped transaction".into(),
            ));
        }
        let rec = self.redo.pop().ok_or(DocError::EmptyHistory("redo"))?;
        for c in &rec.changes {
            self.apply(c)?;
        }
        let label = rec.label.clone();
        self.undo.push(rec);
        Ok(label)
    }

    /// Ids of objects whose evaluation depends directly on `id`, in document order.
    pub fn dependants(&self, id: ObjectId) -> Vec<ObjectId> {
        let mut users = self.users_of(id);
        users.sort_by_key(|u| self.objects.get_index_of(u).unwrap_or(usize::MAX));
        users
    }

    /// Objects depending directly on `id` (reverse index; no particular order).
    pub(crate) fn users_of(&self, id: ObjectId) -> Vec<ObjectId> {
        let Some(o) = self.objects.get(&id) else {
            return Vec::new();
        };
        self.index
            .users(id, &o.name)
            .filter(|u| *u != id && self.objects.contains_key(u))
            .collect()
    }

    /// Direct dependencies of every object: explicit inputs, `Ref` values and names
    /// referenced from expressions (`d1`, `Sketch1.width`).
    pub fn dependency_map(&self) -> IndexMap<ObjectId, Vec<ObjectId>> {
        (*self.dep_map()).clone()
    }

    /// Cached dependency map (rebuilt after a change that can alter it).
    pub(crate) fn dep_map(&self) -> Arc<DepMap> {
        self.deps
            .get_or_init(|| {
                Arc::new(
                    self.objects
                        .values()
                        .map(|o| (o.id, self.deps_of(o)))
                        .collect(),
                )
            })
            .clone()
    }

    pub(crate) fn deps_of(&self, o: &Object) -> Vec<ObjectId> {
        let fresh;
        let refs = match self.index.refs(o.id) {
            Some(r) => r,
            None => {
                fresh = crate::index::ObjRefs::of(o);
                &fresh
            }
        };
        let names = &self.index.names;
        let mut deps: Vec<ObjectId> = refs
            .ids
            .iter()
            .copied()
            .chain(refs.names.iter().filter_map(|n| names.get(n).copied()))
            .filter(|d| *d != o.id && self.objects.contains_key(d))
            .collect();
        deps.sort();
        deps.dedup();
        deps
    }

    /// Starts recording every change applied to the document (transactions, undo, redo,
    /// rollbacks of failed transactions…) until [`Document::end_journal`]. Journals nest.
    /// Used by the operation registry to report what an operation changed without copying
    /// the document.
    pub fn begin_journal(&mut self) -> JournalMark {
        self.journal.depth += 1;
        JournalMark {
            depth: self.journal.depth,
            start: self.journal.entries.len(),
        }
    }

    /// Stops a journal and returns the changes applied since [`Document::begin_journal`], in
    /// application order. `None` if the mark does not belong to this document's open
    /// journals (e.g. the document was replaced in between).
    pub fn end_journal(&mut self, mark: JournalMark) -> Option<Vec<JournalEntry>> {
        if self.journal.depth != mark.depth || mark.start > self.journal.entries.len() {
            return None;
        }
        let entries = if self.journal.depth == 1 {
            std::mem::take(&mut self.journal.entries)
                .into_iter()
                .skip(mark.start)
                .collect()
        } else {
            self.journal.entries[mark.start..].to_vec()
        };
        self.journal.depth -= 1;
        Some(entries)
    }

    /// Applies a raw change (no history). Used by transactions, undo/redo and merges.
    pub fn apply(&mut self, change: &Change) -> Result<(), DocError> {
        if self.journal.depth == 0 {
            return self.apply_raw(change);
        }
        let before = change
            .touched()
            .and_then(|id| self.objects.get(&id).cloned());
        self.apply_raw(change)?;
        self.journal.entries.push(JournalEntry {
            change: change.clone(),
            before,
        });
        Ok(())
    }

    fn apply_raw(&mut self, change: &Change) -> Result<(), DocError> {
        match change {
            Change::InsertObject { object, index } => {
                if self.by_name(&object.name).is_some() {
                    return Err(DocError::DuplicateName(object.name.clone()));
                }
                let index = (*index).min(self.objects.len());
                self.objects
                    .shift_insert(index, object.id, Arc::new(object.clone()));
                let ix = Arc::make_mut(&mut self.index);
                ix.names.insert(object.name.clone(), object.id);
                ix.set_refs(object);
                self.deps.take();
            }
            Change::RemoveObject { object, .. } => {
                let removed = self
                    .objects
                    .shift_remove(&object.id)
                    .ok_or(DocError::NotFound(object.id))?;
                self.states.remove(&object.id);
                self.outputs.remove(&object.id);
                let ix = Arc::make_mut(&mut self.index);
                if ix.names.get(&removed.name) == Some(&object.id) {
                    ix.names.remove(&removed.name);
                }
                ix.drop_refs(object.id);
                self.deps.take();
            }
            Change::SetProperty { id, key, new, .. } => {
                let o = Arc::make_mut(self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?);
                match new {
                    Some(v) => {
                        o.props.insert(key.clone(), v.clone());
                    }
                    None => {
                        o.props.shift_remove(key);
                    }
                }
                Arc::make_mut(&mut self.index).set_refs(o);
                self.deps.take();
            }
            Change::Rename { id, new, .. } => {
                if self.by_name(new).is_some_and(|o| o.id != *id) {
                    return Err(DocError::DuplicateName(new.clone()));
                }
                let o = Arc::make_mut(self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?);
                let old = std::mem::replace(&mut o.name, new.clone());
                let ix = Arc::make_mut(&mut self.index);
                if ix.names.get(&old) == Some(id) {
                    ix.names.remove(&old);
                }
                ix.names.insert(new.clone(), *id);
                self.deps.take();
            }
            Change::SetInputs { id, new, .. } => {
                let o = Arc::make_mut(self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?);
                o.inputs = new.clone();
                Arc::make_mut(&mut self.index).set_refs(o);
                self.deps.take();
            }
            Change::SetSuppressed { id, value } => {
                let o = Arc::make_mut(self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?);
                o.suppressed = *value;
            }
            Change::SetRollback { old, new } => {
                if let Some(id) = new {
                    if !self.objects.contains_key(id) {
                        return Err(DocError::NotFound(*id));
                    }
                }
                // Les objets qui changent de côté de la barre (et leurs dépendants) sont à
                // recalculer.
                let a = self.bar_index(*old);
                self.meta.rollback = *new;
                let b = self.bar_index(*new);
                let crossed: Vec<ObjectId> = self
                    .objects
                    .keys()
                    .skip(a.min(b))
                    .take(a.max(b) - a.min(b))
                    .copied()
                    .collect();
                self.mark_dirty_many(crossed);
                return Ok(());
            }
            Change::MoveObject { id, from, to } => {
                let cur = self
                    .objects
                    .get_index_of(id)
                    .ok_or(DocError::NotFound(*id))?;
                let last = self.objects.len().saturating_sub(1);
                if cur != *from || *to > last {
                    return Err(DocError::Reorder(format!(
                        "object {id} is not at position {from} or position {to} is out of range"
                    )));
                }
                self.objects.move_index(*from, *to);
                // L'ordre de la carte des dépendances suit celui du document.
                self.deps.take();
            }
        }
        if let Some(id) = change.touched() {
            self.mark_dirty(id);
        }
        Ok(())
    }

    /// Marks an object and everything downstream as needing recompute.
    pub fn mark_dirty(&mut self, id: ObjectId) {
        self.mark_dirty_many([id]);
    }

    /// Marks objects and everything downstream as needing recompute. Uses the reverse
    /// dependency index: the cost is proportional to the objects reached.
    pub fn mark_dirty_many(&mut self, ids: impl IntoIterator<Item = ObjectId>) {
        let roots: HashSet<ObjectId> = ids
            .into_iter()
            .filter(|id| self.objects.contains_key(id))
            .collect();
        let mut stack: Vec<ObjectId> = roots.iter().copied().collect();
        let mut seen = HashSet::new();
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            let was_clean = matches!(
                self.states.get(&cur),
                Some(ObjectState::Ok | ObjectState::Error(_) | ObjectState::Blocked(_))
            );
            self.states.insert(cur, ObjectState::Dirty);
            if !roots.contains(&cur) && !was_clean {
                // Already dirty: its dependants are dirty too.
                continue;
            }
            stack.extend(self.users_of(cur));
        }
    }

    /// Marks every object dirty.
    pub fn mark_all_dirty(&mut self) {
        let ids: Vec<ObjectId> = self.objects.keys().copied().collect();
        for id in ids {
            self.states.insert(id, ObjectState::Dirty);
        }
    }
}

/// Ids of the objects named by the head of the paths an expression references.
pub(crate) fn expr_dependencies(names: &HashMap<String, ObjectId>, src: &str) -> Vec<ObjectId> {
    crate::index::parsed_expr(src)
        .refs
        .iter()
        .filter_map(|p| names.get(path_head(p)).copied())
        .collect()
}

/// Rewrites the sub-element paths of `old` in text held by a value (texts, lists, JSON
/// strings): `old/…` becomes `new/…` and `old.x` becomes `new.x` when `old` is a whole
/// word. Returns `None` when nothing changes. Expressions are handled separately.
pub(crate) fn rename_paths_in_value(v: &Value, old: &str, new: &str) -> Option<Value> {
    match v {
        Value::Text(t) => rename_paths(t, old, new).map(Value::Text),
        Value::List(items) => {
            let renamed: Vec<Option<Value>> = items
                .iter()
                .map(|i| rename_paths_in_value(i, old, new))
                .collect();
            if renamed.iter().all(Option::is_none) {
                return None;
            }
            Some(Value::List(
                renamed
                    .into_iter()
                    .zip(items)
                    .map(|(r, i)| r.unwrap_or_else(|| i.clone()))
                    .collect(),
            ))
        }
        Value::Json(j) => rename_paths_in_json(j, old, new).map(Value::Json),
        _ => None,
    }
}

fn rename_paths_in_json(j: &serde_json::Value, old: &str, new: &str) -> Option<serde_json::Value> {
    use serde_json::Value as J;
    match j {
        J::String(t) => rename_paths(t, old, new).map(J::String),
        J::Array(items) => {
            let renamed: Vec<Option<J>> = items
                .iter()
                .map(|i| rename_paths_in_json(i, old, new))
                .collect();
            if renamed.iter().all(Option::is_none) {
                return None;
            }
            Some(J::Array(
                renamed
                    .into_iter()
                    .zip(items)
                    .map(|(r, i)| r.unwrap_or_else(|| i.clone()))
                    .collect(),
            ))
        }
        J::Object(map) => {
            let mut out = map.clone();
            let mut changed = false;
            for (k, v) in map {
                if let Some(nv) = rename_paths_in_json(v, old, new) {
                    out.insert(k.clone(), nv);
                    changed = true;
                }
            }
            changed.then_some(J::Object(out))
        }
        _ => None,
    }
}

/// Text version of [`rename_paths_in_value`].
fn rename_paths(text: &str, old: &str, new: &str) -> Option<String> {
    if old.is_empty() || !text.contains(old) {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut i = 0;
    while let Some(pos) = text[i..].find(old) {
        let at = i + pos;
        let end = at + old.len();
        let before_ok = text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(word(c) || c == '/' || c == '.'));
        let mut rest = text[end..].chars();
        let after_ok = match rest.next() {
            Some('/') => true,
            Some('.') => rest.next().is_some_and(|c| c.is_alphabetic() || c == '_'),
            _ => false,
        };
        out.push_str(&text[i..at]);
        if before_ok && after_ok {
            out.push_str(new);
            changed = true;
        } else {
            out.push_str(old);
        }
        i = end;
    }
    out.push_str(&text[i..]);
    changed.then_some(out)
}

impl Transaction<'_> {
    pub(crate) fn record(&mut self, c: Change) -> Result<(), DocError> {
        self.doc.apply(&c)?;
        self.changes.push(c);
        Ok(())
    }

    /// Read access to the document being modified.
    pub fn doc(&self) -> &Document {
        self.doc
    }

    /// Adds an object at the insertion point: at the end, or right above the rollback bar
    /// when the document is rolled back ([`Document::insertion_index`]). Fails on invalid
    /// or duplicate names, and, above the bar, if the object references a rolled-back
    /// object ([`DocError::Reorder`]).
    pub fn add(&mut self, object: Object) -> Result<ObjectId, DocError> {
        if !Object::is_valid_name(&object.name) {
            return Err(DocError::InvalidName(object.name));
        }
        let id = object.id;
        let index = self.doc.insertion_index();
        self.record(Change::InsertObject { object, index })?;
        if self.doc.meta.rollback.is_some() {
            let deps = self.doc.object_dependencies(id);
            self.check_uses(id, &deps)?;
        }
        Ok(id)
    }

    /// Removes an object. Fails if other objects depend on it.
    pub fn remove(&mut self, id: ObjectId) -> Result<Object, DocError> {
        let users = self.doc.dependants(id);
        let (index, _, object) = self
            .doc
            .objects
            .get_full(&id)
            .ok_or(DocError::NotFound(id))?;
        let object = (**object).clone();
        if !users.is_empty() {
            let users = users
                .iter()
                .filter_map(|u| self.doc.get(*u).map(|o| o.name.clone()))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(DocError::InUse {
                name: object.name,
                users,
            });
        }
        if self.doc.meta.rollback == Some(id) {
            // La barre reste à sa place : elle s'accroche à l'objet suivant.
            let next = self.doc.objects.get_index(index + 1).map(|(k, _)| *k);
            self.set_rollback(next)?;
        }
        self.record(Change::RemoveObject {
            object: object.clone(),
            index,
        })?;
        Ok(object)
    }

    /// Sets (or with `None`, removes) a property.
    pub fn set(&mut self, id: ObjectId, key: &str, value: Option<Value>) -> Result<(), DocError> {
        let old = self
            .doc
            .get(id)
            .ok_or(DocError::NotFound(id))?
            .props
            .get(key)
            .cloned();
        if old == value {
            return Ok(());
        }
        let refs = match &value {
            Some(v) if self.doc.meta.rollback.is_some() => self.doc.value_dependencies(v),
            _ => Vec::new(),
        };
        self.record(Change::SetProperty {
            id,
            key: key.to_string(),
            old,
            new: value,
        })?;
        self.check_uses(id, &refs)
    }

    /// Renames an object and rewrites expressions that reference the old name.
    pub fn rename(&mut self, id: ObjectId, new: &str) -> Result<(), DocError> {
        if !Object::is_valid_name(new) {
            return Err(DocError::InvalidName(new.to_string()));
        }
        let old = self.doc.get(id).ok_or(DocError::NotFound(id))?.name.clone();
        if old == new {
            return Ok(());
        }
        self.record(Change::Rename {
            id,
            old: old.clone(),
            new: new.to_string(),
        })?;
        // Rewrite expressions in all objects, and the references to sub-elements of the
        // object stored as text (`Extrude1/end & Extrude1/side[2:5]`, `Hole1.frame`) —
        // otherwise a rename breaks the persistent references of the features that use
        // its faces and edges (review R-005). A rewrite that fails aborts the rename.
        let mut rewrites = Vec::new();
        for o in self.doc.objects.values() {
            for (k, v) in &o.props {
                if let Value::Expr(src) = v {
                    let Ok(mut e) = gustave_expr::parse(src) else {
                        continue;
                    };
                    match e.rename_prefix(&old, new) {
                        Ok(0) => {}
                        Ok(_) => rewrites.push((o.id, k.clone(), Value::Expr(e.to_string()))),
                        Err(err) => {
                            return Err(DocError::RenameRefused {
                                old: old.clone(),
                                new: new.to_string(),
                                reason: format!("`{}.{k}` = `{src}`: {err}", o.name),
                            });
                        }
                    }
                } else if let Some(nv) = rename_paths_in_value(v, &old, new) {
                    rewrites.push((o.id, k.clone(), nv));
                }
            }
        }
        for (oid, k, v) in rewrites {
            self.set(oid, &k, Some(v))?;
        }
        Ok(())
    }

    /// Replaces explicit inputs.
    pub fn set_inputs(&mut self, id: ObjectId, inputs: Vec<ObjectId>) -> Result<(), DocError> {
        let old = self
            .doc
            .get(id)
            .ok_or(DocError::NotFound(id))?
            .inputs
            .clone();
        let added: Vec<ObjectId> = inputs
            .iter()
            .filter(|i| !old.contains(i))
            .copied()
            .collect();
        self.record(Change::SetInputs {
            id,
            old,
            new: inputs,
        })?;
        self.check_uses(id, &added)
    }

    /// Suppresses or unsuppresses an object.
    pub fn set_suppressed(&mut self, id: ObjectId, value: bool) -> Result<(), DocError> {
        let cur = self.doc.get(id).ok_or(DocError::NotFound(id))?.suppressed;
        if cur == value {
            return Ok(());
        }
        self.record(Change::SetSuppressed { id, value })
    }
}
