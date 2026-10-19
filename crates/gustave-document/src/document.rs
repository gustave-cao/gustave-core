use crate::transaction::Transaction;
use crate::{Change, DocError, Object, ObjectId, ObjectState, TransactionRecord, Value};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Metadata.
    pub meta: Metadata,
    pub(crate) objects: IndexMap<ObjectId, Object>,
    // Les enregistrements sont partagés (`Arc`) : cloner un document pour un aperçu ne
    // recopie pas tout l'historique.
    pub(crate) undo: Vec<Arc<TransactionRecord>>,
    pub(crate) redo: Vec<Arc<TransactionRecord>>,
    /// Open grouped transactions: length of the undo stack when each group was opened.
    pub(crate) groups: Vec<usize>,
    pub(crate) states: HashMap<ObjectId, ObjectState>,
    pub(crate) outputs: HashMap<ObjectId, crate::Outputs>,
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
            objects: objects.into_iter().map(|o| (o.id, o)).collect(),
            ..Self::default()
        })
    }

    /// Objects in document order.
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values()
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
        self.objects.get(&id)
    }

    /// Object by name.
    pub fn by_name(&self, name: &str) -> Option<&Object> {
        self.objects.values().find(|o| o.name == name)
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

    /// Evaluated outputs of an object (after recompute).
    pub fn outputs(&self, id: ObjectId) -> Option<&crate::Outputs> {
        self.outputs.get(&id)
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

    /// Ids of objects whose evaluation depends directly on `id`.
    pub fn dependants(&self, id: ObjectId) -> Vec<ObjectId> {
        let deps = self.dependency_map();
        deps.iter()
            .filter(|(_, ins)| ins.contains(&id))
            .map(|(o, _)| *o)
            .collect()
    }

    /// Direct dependencies of every object: explicit inputs, `Ref` values and names
    /// referenced from expressions (`d1`, `Sketch1.width`).
    pub fn dependency_map(&self) -> IndexMap<ObjectId, Vec<ObjectId>> {
        let by_name = self.names();
        self.objects
            .values()
            .map(|o| (o.id, self.deps_of(o, &by_name)))
            .collect()
    }

    pub(crate) fn deps_of(&self, o: &Object, by_name: &HashMap<&str, ObjectId>) -> Vec<ObjectId> {
        let mut deps: Vec<ObjectId> = o.inputs.clone();
        for v in o.props.values() {
            deps.extend(v.referenced_ids());
            if let Value::Expr(src) = v {
                for path in expr_references(src).iter() {
                    let head = path.split('.').next().unwrap_or(path);
                    if let Some(id) = by_name.get(head) {
                        deps.push(*id);
                    }
                }
            }
        }
        deps.retain(|d| *d != o.id && self.objects.contains_key(d));
        deps.sort();
        deps.dedup();
        deps
    }

    /// Applies a raw change (no history). Used by transactions, undo/redo and merges.
    pub fn apply(&mut self, change: &Change) -> Result<(), DocError> {
        match change {
            Change::InsertObject { object, index } => {
                if self.by_name(&object.name).is_some() {
                    return Err(DocError::DuplicateName(object.name.clone()));
                }
                let index = (*index).min(self.objects.len());
                self.objects.shift_insert(index, object.id, object.clone());
            }
            Change::RemoveObject { object, .. } => {
                self.objects
                    .shift_remove(&object.id)
                    .ok_or(DocError::NotFound(object.id))?;
                self.states.remove(&object.id);
                self.outputs.remove(&object.id);
            }
            Change::SetProperty { id, key, new, .. } => {
                let o = self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?;
                match new {
                    Some(v) => {
                        o.props.insert(key.clone(), v.clone());
                    }
                    None => {
                        o.props.shift_remove(key);
                    }
                }
            }
            Change::Rename { id, new, .. } => {
                if self.by_name(new).is_some_and(|o| o.id != *id) {
                    return Err(DocError::DuplicateName(new.clone()));
                }
                let o = self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?;
                o.name = new.clone();
            }
            Change::SetInputs { id, new, .. } => {
                let o = self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?;
                o.inputs = new.clone();
            }
            Change::SetSuppressed { id, value } => {
                let o = self.objects.get_mut(id).ok_or(DocError::NotFound(*id))?;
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

    /// Marks objects and everything downstream as needing recompute (one dependency
    /// analysis for all of them).
    pub fn mark_dirty_many(&mut self, ids: impl IntoIterator<Item = ObjectId>) {
        let roots: HashSet<ObjectId> = ids
            .into_iter()
            .filter(|id| self.objects.contains_key(id))
            .collect();
        // Fast path: nothing evaluated yet downstream (e.g. while building a document).
        let mut stack: Vec<ObjectId> = roots.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut deps: Option<IndexMap<ObjectId, Vec<ObjectId>>> = None;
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
            if self.states.values().all(|s| *s == ObjectState::Dirty) {
                continue;
            }
            let map = deps.get_or_insert_with(|| self.dependency_map());
            for (o, ins) in map.iter() {
                if ins.contains(&cur) {
                    stack.push(*o);
                }
            }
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

/// References used by an expression; unparsable expressions have none (their error is
/// reported at recompute). Results are memoized: documents re-evaluate the same sources
/// many times when building dependency maps.
pub(crate) fn expr_references(src: &str) -> std::sync::Arc<Vec<String>> {
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<String>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(src).cloned()) {
        return hit;
    }
    let refs: Arc<Vec<String>> = Arc::new(
        gustave_expr::parse(src)
            .map(|e| e.references().into_iter().collect())
            .unwrap_or_default(),
    );
    if let Ok(mut c) = cache.lock() {
        if c.len() > 100_000 {
            c.clear();
        }
        c.insert(src.to_string(), refs.clone());
    }
    refs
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
        let object = object.clone();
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
        // Rewrite expressions in all objects.
        let mut rewrites = Vec::new();
        for o in self.doc.objects.values() {
            for (k, v) in &o.props {
                if let Value::Expr(src) = v {
                    if let Ok(mut e) = gustave_expr::parse(src) {
                        if e.rename_prefix(&old, new).is_ok_and(|n| n > 0) {
                            rewrites.push((o.id, k.clone(), Value::Expr(e.to_string())));
                        }
                    }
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
