<img src="assets/logo.svg" width="88" align="right" alt="Logo Gustave">

# gustave-core

Crates partagées de la suite Gustave : math, unités, expressions, géométrie 2D,
esquisse/solveur, modèle de document, stockage, représentation Git, registre d'opérations,
CLI et serveur MCP.

- Licence : Apache-2.0
- Copyright 2026 Gustave contributors — Apache-2.0 (`LICENSE`, `NOTICE`)
- Spécification : `docs/01-ARCHITECTURE.md`, `docs/02-DEPOTS-ET-STRUCTURE.md §2`,
  ADR-0007 (format compatible Git), ADR-0009 (registre d'opérations), ADR-0012 (opérations
  composées, aperçus, gardes de suppression, objets créés), ADR-0015 (barre de reprise,
  insertion au milieu de l'arbre, réordonnancement)
- Statut : en cours (cœur paramétrique, esquisses et registre utilisés par Monge, Poncelet,
  Foucault et `gustave-ui`)

## Crates

| Crate | Rôle |
|---|---|
| `gustave-math` | Vecteurs, points, transformations, boîtes, tolérances, prédicats robustes |
| `gustave-units` | Grandeurs dimensionnées, analyse et formatage des unités |
| `gustave-expr` | Langage d'expressions paramétriques avec unités |
| `gustave-geom` | Courbes 2D (lignes, arcs dans les deux sens, cercles, polylignes à renflement, NURBS) |
| `gustave-sketch` | Entités d'esquisse et solveur de contraintes (diagnostic des ddl, redondances et conflits, suggestions de contraintes manquantes `Sketch::suggest_constraints`) |
| `gustave-document` | Graphe d'objets, propriétés typées, transactions (et **transactions groupées** : un pas d'annulation pour plusieurs transactions), annuler/rétablir, recalcul incrémental, **gardes de suppression** (`Feature::before_delete`, crochets d'application), **barre de reprise** persistante, insertion à la barre et réordonnancement vérifié (crochets d'insertion) |
| `gustave-storage` | Conteneur SQLite des fichiers `.gustave` : sauvegarde atomique ou incrémentale mesurée, migrations de schéma, chargement robuste (fuzzing) |
| `gustave-vcs` | Dossier `.gustaveproj` lisible, diff sémantique, fusion à trois voies, JSON Schema des fichiers texte |
| `gustave-api` | Registre d'opérations : schémas, risques, politique, aperçu à blanc, audit, `core.*` dont **`core.batch`**, liste uniforme des objets créés, **portée du projet** (`ProjectScope` : chemins et identifiants confinés au projet de la session, refus typés audités, ADR-0016) |
| `gustave-features` | Fonctions intégrées (esquisses) et leurs opérations, dont `sketch.draw` (avec cotes tapées) / `sketch.drag_point` (outils à la souris), cotation intelligente `sketch.dimension` (inférence du type, refus d'une cote sur-contraignante ou cote de référence `driven`), `sketch.dimension.place`, `sketch.set_driven`, contraintes d'une sélection `sketch.constrain`, suppression multiple `sketch.delete` |
| `gustave-cli` | Binaire `gustave` (et base des CLI d'applications) |
| `gustave-mcp` | Serveur MCP généré depuis le registre, confiné au projet servi (ressources `gustave://doc/{id}/…` du seul document de la session) |
| `gustave-testkit` | Outils de test : comparaison géométrique tolérante (points, courbes, polylignes, maillages), snapshots textuels maison, constructeurs de documents déterministes |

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

## Arbre de construction : barre de reprise, insertion, réordonnancement

L'ordre des objets est l'arbre de construction (ADR-0015, spec §1).

- **Barre de reprise** — `core.rollback.set {"position": "Fillet1"}` (ou `{"after":
  "Extrude1"}`, ou `{"position": "end"}`) : les objets à partir de `Fillet1` sont mis de
  côté (non recalculés, sans sorties, état `rolled_back` dans le résumé, `core.object.get`
  et `core.object.list`) ; les paramètres (`core.parameter`) restent toujours évalués. La
  barre est enregistrée avec le document (`.gustave` et `.gustaveproj`), un pas
  d'annulation par déplacement, `core.rollback.get` pour la lire,
  `core.document.summary` l'expose (`rollback {position, index, rolled_back}`).
- **Insertion** — barre remontée, **toute** création (`core.object.create`,
  `core.parameter.set`, `core.batch`, `sketch.*`, opérations d'application) est insérée
  juste au-dessus de la barre, et ne peut utiliser que des objets évalués (erreur
  `DependencyOrder` sinon). Redescendre la barre recalcule les objets suivants sur les
  objets insérés. Les applications peuvent raccorder leurs chaînes avec un crochet
  d'insertion (`FeatureRegistry::add_insert_hook`), appliqué dans le même pas
  d'annulation.
- **Réordonnancement** — `core.object.move {"object": "Hole1", "before": "Fillet1"}`
  (ou `"after"`) : refusé avec une erreur qui nomme la dépendance violée
  (`` `Fillet1` depends on `Hole1` ``).

```sh
gustave run core.rollback.set -d piece.gustave -p '{"position": "Fillet1"}'
gustave run core.object.create -d piece.gustave -p '{"kind": "core.parameter", "name": "d", "props": {"value": "= 5 mm"}}'
gustave run core.rollback.set -d piece.gustave -p '{"position": "end"}'
```

## Performances du recalcul (ADR-0017)

- Document copie-sur-écriture (`Arc` par objet et par sortie) : cloner un document est
  quasi gratuit (instantanés, aperçus).
- Index des noms et des références inverses tenu à jour par `Document::apply` ; carte des
  dépendances en cache ; expressions analysées une seule fois (cache global).
- Changements d'une opération déduits du journal des `Change` (`gustave_vcs::diff_journal`,
  identique à `diff`) au lieu d'un clone et d'un diff complets.
- Recalcul annulable entre deux objets (`CancelToken`, `recompute_cancellable`).
- Bancs : `cargo bench -p gustave-features --bench recompute` (divan).

## Géométrie 2D : conventions

- Un `Arc2` décrit toujours sa géométrie dans le sens trigonométrique (`start_angle →
  end_angle`) ; le **sens de parcours** est porté par la courbe : `Curve2::Arc` (direct) ou
  `Curve2::ArcCw` (horaire, de `end_angle` vers `start_angle`). `Curve2::reversed()` est
  exact pour toutes les courbes (`reversed().point_at(t) == point_at(1 - t)`) : un arc
  devient `ArcCw` et inversement, un cercle devient un arc horaire complet. Le drapeau
  `reversed` des profils de `gustave-kernel` devient inutile (à retirer côté noyau).
- Balayage (`Arc2::sweep`) : `start_angle == end_angle` → arc **nul** (0) ;
  `end_angle = start_angle + 2πk` (k ≠ 0) → **cercle complet** (2π, `Arc2::full_circle`) ;
  sinon l'écart ramené dans `]0, 2π[`.
- `Curve2` est `#[non_exhaustive]` (ellipses à venir) : prévoir un bras `_`.
- Polylignes : `point_at` est paramétré par l'abscisse curviligne ; pour de nombreuses
  requêtes, `Curve2::sampler()` / `Polyline2::param()` précalculent les longueurs cumulées
  (O(n) une fois, puis O(log n) par point). `Polyline2::directed_segments()` donne les
  segments dans le sens de parcours.

## Stockage `.gustave` : sauvegardes, migrations, robustesse

- `save` (copie, écriture, renommage : atomique) n'écrit dans la copie que les lignes
  modifiées ; `save_incremental` écrit **en place** dans une transaction SQLite, sans copier
  le fichier (les gros blobs ne sont jamais recopiés) ; `Store` mémorise l'état de la
  dernière sauvegarde (aucune relecture) et met en attente les blobs (`add_blob`). Chaque
  sauvegarde renvoie un `SaveReport` (objets insérés/modifiés/déplacés/supprimés, blobs et
  octets écrits, lignes modifiées comptées par SQLite).
- Migrations : `PRAGMA user_version` ; étapes `n → n + 1` (`migrate::MIGRATIONS`, vide en
  v1) appliquées en une transaction ; `load` migre en mémoire, `upgrade_file` sur disque ;
  les fichiers plus récents sont refusés (`StorageError::TooNew`). Fichiers de référence
  v1 : `crates/gustave-storage/tests/fixtures/v1/` (régénération volontaire :
  `cargo test -p gustave-storage --test fixtures -- --ignored generate_v1_fixtures`).
- Robustesse : `tests/robustness.rs` (proptest : octets aléatoires, fichiers mutés, lignes
  et métadonnées hostiles, JSON profond, limites `LoadLimits`) ; `PROPTEST_CASES=20000`
  pour une longue campagne. Cible `cargo-fuzz` dans `crates/gustave-storage/fuzz/`
  (`cargo +nightly fuzz run load`), lancée chaque nuit en CI.

## Tests : `gustave-testkit`

```rust
use gustave_testkit::{assert_curves_close, assert_snapshot, DocBuilder, MeshTolerance};

let doc = DocBuilder::new("Bride").param("d", "40 mm").build(); // identifiants stables
assert_snapshot!("bride-summary", summary_text(&doc));          // tests/snapshots/*.snap
assert_curves_close(&actual, &expected, 1e-6);                  // Hausdorff + longueurs
```

Les snapshots sont des fichiers texte `tests/snapshots/<nom>.snap` du crate ; en cas
d'écart, la nouvelle sortie est écrite en `<nom>.snap.new` et le test échoue avec un diff ;
`GUSTAVE_BLESS=1 cargo test` accepte les nouvelles sorties. Les maillages se comparent par
volume, aire, boîte englobante et distance de Hausdorff échantillonnée
(`compare_meshes(&MeshView::new(&positions, &triangles), …)`).

## JSON Schema de l'export texte

`gustave-vcs::schema` génère (via `schemars`) les schémas de `objects/<uuid>.toml` et de
`project.toml`, copiés dans `crates/gustave-vcs/schema/` et
`../gustave-spec/format/` ; un test échoue s'ils sont périmés et vérifie que les
fichiers écrits s'y conforment (`GUSTAVE_BLESS=1 cargo test -p gustave-vcs` pour
régénérer).

## Utilisation

```sh
export CARGO_TARGET_DIR=../.shared-target   # dossier cible partagé (doc 09 §4)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p gustave-cli -- ops list
cargo deny check                            # licences, sources, avis de sécurité (deny.toml)
```

`rust-toolchain.toml` fixe la chaîne stable (rustfmt, clippy) ; la version minimale
supportée est `rust-version` (1.89, exigée par rusqlite 0.41), vérifiée par le job CI
« msrv ». `deny.toml` est identique dans tous les workspaces Rust (vérifié en CI).

## Limites connues

- Sauvegarde incrémentale : chaque objet est encore resérialisé pour calculer son
  empreinte (coût CPU proportionnel au document, écritures proportionnelles aux
  changements) ; le document ne suit pas encore lui-même les objets modifiés depuis la
  dernière sauvegarde.
- `Store::open` met à niveau sur disque un fichier d'une version antérieure (atomique) ;
  `load` le lit sans le modifier.
- Le dossier `.gustaveproj/` n'a pas encore de cadre de migration propre (seul le
  conteneur SQLite en a un) ; aucune version 2 n'existe à ce jour.

- Barre de reprise : une par document (pas encore par corps) ; la fusion à trois voies
  garde notre ordre des objets (un réordonnancement de l'autre branche est perdu) ; les
  crochets d'insertion ne s'exécutent que pour les opérations du registre.
- Une étape de `core.batch` qui écrit hors du document (export) n'est pas annulée si une
  étape suivante échoue : réserver les exports à des appels séparés, ou prévisualiser.
- Les opérations d'esquisse recalculent encore elles-mêmes (de façon incrémentale) avant
  d'éditer, y compris dans un lot.
- Un aperçu recalcule toujours une copie du document (limité aux objets touchés) ; pas de
  cache d'aperçus dans le registre (l'interface évite de redemander la même requête).
