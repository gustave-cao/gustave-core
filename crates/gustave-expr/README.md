# gustave-expr

Langage d'expressions paramétriques avec unités pour la suite Gustave
(propriétés du type `= d1 * 2 + 5 mm`).

- Analyse lexicale + descente récursive → AST (`Expr`) avec positions (`Span`).
- Littéraux avec unités (`12.5 mm`, `1in`, `45°`, `3 N*m`, `2 N/mm^2`) ; une unité
  n'est reconnue que juste après un nombre, et les unités composées s'écrivent sans
  espaces (`2 mm * 3` = `(2 mm) * 3`).
- Opérateurs `+ - * / ^`, comparaisons, `and`/`or`/`not`, ternaire `c ? a : b`,
  fonctions (`sin`, `atan2`, `sqrt`, `round(x, 0.5 mm)`, `clamp`, `if`…), constante `pi`.
- Analyse dimensionnelle complète : `10 mm + 45 deg` est une erreur localisée.
- Références (`Sketch1.width`), extraction (`references()`), renommage
  (`rename_reference`, `rename_prefix`), impression canonique qui re-parse à l'identique.
- Module `graph` : tables de paramètres, détection de cycles (avec le chemin),
  ordre topologique, évaluation avec résolveur externe.
- Aucune panique sur entrée utilisateur (tests de propriétés), limites de taille et de
  profondeur.

```rust
use gustave_expr::graph::evaluate_parameters;
let v = evaluate_parameters([("d1", "10 mm"), ("d2", "d1 * 2 + 5 mm")], &()).unwrap();
assert_eq!(v["d2"].value_in("mm").unwrap(), 25.0);
```
