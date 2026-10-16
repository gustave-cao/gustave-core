# gustave-core

Crates partagées de la suite Gustave : math, unités, expressions, géométrie 2D,
esquisse/solveur, modèle de document, stockage, représentation Git, registre d'opérations,
CLI et serveur MCP.

- Licence : Apache-2.0
- Spécification : `docs/01-ARCHITECTURE.md`, `docs/02-DEPOTS-ET-STRUCTURE.md §2`,
  ADR-0007 (format compatible Git), ADR-0009 (registre d'opérations), ADR-0012 (opérations
  composées, aperçus, gardes de suppression, objets créés)
- Statut : en cours (cœur paramétrique, esquisses et registre utilisés par Monge, Poncelet,
  Foucault et `gustave-ui`)

## Crates

| Crate | Rôle |
|---|---|
| `gustave-math` | Vecteurs, points, transformations, boîtes, tolérances, prédicats robustes |
| `gustave-units` | Grandeurs dimensionnées, analyse et formatage des unités |
| `gustave-expr` | Langage d'expressions paramétriques avec unités |
| `gustave-geom` | Courbes 2D (lignes, arcs, cercles, polylignes à renflement, NURBS) |
| `gustave-sketch` | Entités d'esquisse et solveur de contraintes |
| `gustave-document` | Graphe d'objets, propriétés typées, transactions (et **transactions groupées** : un pas d'annulation pour plusieurs transactions), annuler/rétablir, recalcul incrémental, **gardes de suppression** (`Feature::before_delete`, crochets d'application) |
| `gustave-storage` | Conteneur SQLite des fichiers `.gustave` |
| `gustave-vcs` | Dossier `.gustaveproj` lisible, diff sémantique, fusion à trois voies |
| `gustave-api` | Registre d'opérations : schémas, risques, politique, aperçu à blanc, audit, `core.*` dont **`core.batch`**, liste uniforme des objets créés |
| `gustave-features` | Fonctions intégrées (esquisses) et leurs opérations, dont `sketch.draw` / `sketch.drag_point` (outils à la souris) |
| `gustave-cli` | Binaire `gustave` (et base des CLI d'applications) |
| `gustave-mcp` | Serveur MCP généré depuis le registre |

## Registre d'opérations : points clés

- **Lot d'opérations** — `core.batch` exécute `steps: [{op, params}]` en **une**
  transaction (tout ou rien, un pas d'annulation, un seul recalcul, une seule entrée
  d'audit) ; la politique est vérifiée pour chaque étape ; `{"$from": "0/points/1"}`
  reprend une valeur du résultat d'une étape précédente ; prévisualisable (`--dry-run`).

  ```sh
  gustave run core.batch -d piece.gustaveproj -p '{"label": "Profil", "steps": [
    {"op": "sketch.create", "params": {"name": "P"}},
    {"op": "sketch.add_line", "params": {"sketch": "P", "start": [0, 0], "end": [40, 0]}},
    {"op": "sketch.add_constraint", "params": {"sketch": "P",
      "constraint": {"Horizontal": {"line": {"$from": "1/entity"}}}}}]}'
  ```
- **Aperçus** — `Registry::preview` (une entrée d'audit par appel : agents, scripts,
  bouton « Aperçu ») et `Registry::preview_interactive` (fantôme, glisser : les aperçus
  consécutifs d'une interface humaine, origine `gui`, sont fusionnés en une entrée avec un
  compteur `repeat` ; toute autre origine reste auditée appel par appel). Le document
  d'origine est recalculé en place avant la copie, l'historique est partagé (`Arc`).
- **Objets créés** — chaque opération qui crée renvoie `created: [{kind, id, name?,
  within?}]` (`kind` : `core.parameter`, `sketch.line`, `sketch.constraint`…), et
  `ExecResult::created` le complète avec les objets apparus dans le document.
- **Suppression** — `core.object.delete` construit un plan
  (`FeatureRegistry::plan_delete`) : les fonctions et les applications peuvent refuser
  (toutes les raisons sont listées) ou étendre la suppression, sans surcharger
  l'opération ; le résultat liste les objets supprimés.

## Utilisation

```sh
export CARGO_TARGET_DIR=../.shared-target   # dossier cible partagé (doc 09 §4)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p gustave-cli -- ops list
```

## Limites connues

- Une étape de `core.batch` qui écrit hors du document (export) n'est pas annulée si une
  étape suivante échoue : réserver les exports à des appels séparés, ou prévisualiser.
- Les opérations d'esquisse recalculent encore elles-mêmes (de façon incrémentale) avant
  d'éditer, y compris dans un lot.
- Un aperçu recalcule toujours une copie du document (limité aux objets touchés) ; pas de
  cache d'aperçus dans le registre (l'interface évite de redemander la même requête).
