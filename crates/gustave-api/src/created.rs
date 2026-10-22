//! Uniform report of what an operation created.
//!
//! Choix de conception : toute opération qui crée quelque chose (objet du document, entité
//! ou contrainte d'esquisse, élément de folio…) le renvoie dans un champ `created` de son
//! résultat, sous une forme unique `{kind, id, name?, within?}`. Les champs historiques
//! (`id`, `entity`, `points`…) restent pour la compatibilité. En plus, le registre complète
//! [`crate::ExecResult::created`] avec les objets apparus dans le document : un client
//! (interface, agent) n'a donc qu'un seul endroit à lire, même pour une opération qui
//! n'aurait pas encore son champ `created`.

use gustave_document::{Document, Object, ObjectId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Something an operation created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Created {
    /// What was created: the object kind for document objects (`core.parameter`,
    /// `sketch.sketch`, `elec.device`…), or the item kind inside an object
    /// (`sketch.line`, `sketch.point`, `sketch.constraint`, `elec.wire`…).
    pub kind: String,
    /// Identifier: the object id (UUID) for objects, the item id inside its container
    /// otherwise (sketch entity or constraint number, folio element id…).
    pub id: String,
    /// Object name (document objects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Name of the containing object (items inside a sketch, a folio…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
}

impl Created {
    /// A created document object.
    pub fn object(o: &Object) -> Self {
        Self::object_parts(&o.kind, o.id, &o.name)
    }

    /// A created document object from its parts.
    pub fn object_parts(kind: &str, id: ObjectId, name: &str) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
            name: Some(name.to_string()),
            within: None,
        }
    }

    /// An item created inside the object named `within`.
    pub fn item(kind: &str, id: impl ToString, within: &str) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
            name: None,
            within: Some(within.to_string()),
        }
    }

    /// Numeric id (sketch entities and constraints).
    pub fn id_u32(&self) -> Option<u32> {
        self.id.parse().ok()
    }
}

/// Merges the `created` field of an operation result with the objects of `after` that did
/// not exist before (`existed_before`), objects already listed are not repeated.
pub(crate) fn collect_created(
    result: &serde_json::Value,
    existed_before: impl Fn(ObjectId) -> bool,
    after: &Document,
) -> Vec<Created> {
    let mut out: Vec<Created> = result
        .get("created")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
        .unwrap_or_default();
    let listed: HashSet<String> = out.iter().map(|c| c.id.clone()).collect();
    for o in after.objects() {
        if !existed_before(o.id) && !listed.contains(&o.id.to_string()) {
            out.push(Created::object(o));
        }
    }
    out
}
