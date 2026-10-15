# gustave-sketch

Entités d'esquisse 2D et solveur de contraintes géométriques de la suite Gustave.
Écrit à partir de méthodes numériques classiques (Gauss–Newton amorti, Levenberg–Marquardt,
QR de Householder) ; aucun code tiers sous licence GPL n'a été consulté.

## Modèle

- `Sketch` : vecteur plat de paramètres `f64` (coordonnées de points, rayons de cercles),
  chacun pouvant être fixé ; entités (`Point`, `Line`, `Circle`, `Arc`, drapeau
  `construction`) ; contraintes (`Constraint`). Identifiants stables (`EntityId`,
  `PointId`, `LineId`, `CircleId`, `ArcId`, `ConstraintId`), jamais réutilisés.
- Un arc impose implicitement `|centre − début| = |centre − fin|` (sens trigonométrique).
- Valeurs dimensionnelles en mm et radians ; la conversion d'unités relève de la couche document.
- Sérialisation serde de l'esquisse et du rapport.

## Solveur

1. Chaque contrainte est abaissée en équations scalaires `f(x) = 0` écrites une seule fois,
   de façon générique ; l'évaluation avec des nombres duaux (différentiation automatique
   avant) donne des jacobiennes exactes. Un test compare aux différences finies.
2. Décomposition en composantes connexes (union-find sur les paramètres libres).
3. Gauss–Newton à pas de **norme minimale** (QR de Householder ordonnée de `Jᵀ`) avec
   recherche linéaire ; repli Levenberg–Marquardt `dx = −Jᵀ(JJᵀ + λI)⁻¹ r`. Le pas de norme
   minimale fait bouger le moins possible la géométrie sous-contrainte.
4. La QR est « ordonnée » : les équations sont traitées dans l'ordre d'ajout et une
   équation dépendante des précédentes est écartée. C'est donc la dernière contrainte
   ajoutée qui est signalée redondante/conflictuelle. Le profil des colonnes est suivi :
   avec la numérotation des inconnues par première apparition, le coût est proche d'une
   factorisation bande.
5. Diagnostics : DDL restants (`n − rang`), dépendances (contrainte + contraintes dont elle
   dépend, cohérente ⇒ redondante, sinon conflictuelle), contraintes non satisfaites,
   liberté résiduelle par entité (rang de la projection sur le noyau de `J`).
6. Glisser-déposer (`solve_with_drag`) : moindres carrés hiérarchisés — contraintes dures
   exactes (linéarisées), objectif « point = cible » au sens des moindres carrés dans le
   noyau des contraintes dures, puis reprojection sur la variété des contraintes.

Tangence au point de jonction : si un arc partage une extrémité avec la droite (ou l'autre
arc), la tangence est exprimée en ce point (rayon ⟂ droite, ou centres alignés), ce qui
évite la racine double de la forme « distance = rayon ».

## Performances

Esquisse de 198 entités / 233 contraintes en une seule composante : ≈ 2,4 ms en release
(`cargo test -p gustave-sketch --release -- --ignored --nocapture timing`).

## Limites connues

- Algèbre linéaire dense (avec exploitation du profil) : une contrainte qui relie la toute
  première géométrie à la toute dernière élargit la bande et augmente le coût.
- Les décisions de rang utilisent un seuil relatif (`SolverOptions::rank_tolerance`) ; des
  configurations quasi dégénérées peuvent être classées différemment selon le seuil.
- `PointLineDistance` et la tangence utilisent une valeur absolue : la valeur 0 est
  non lisse (utiliser `PointOnLine`).
