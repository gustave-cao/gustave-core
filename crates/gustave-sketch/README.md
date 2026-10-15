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
3. Gauss–Newton à **région de confiance** : pas de **norme minimale** au sens des moindres
   carrés (QR de Householder ordonnée de `Jᵀ` ; les lignes exactement dépendantes sont
   intégrées par un petit système de Woodbury), accepté selon le rapport décroissance
   réelle / prédite de `‖r‖²` ; si le pas ne tient pas dans la région, pas de
   Levenberg–Marquardt `−Jᵀ(JJᵀ + λI)⁻¹ r` de longueur bornée (dogleg en dernier recours),
   avec correction d'accélération géodésique pour suivre les vallées courbes. Le pas de
   norme minimale fait bouger le moins possible la géométrie sous-contrainte.
   Une composante bloquée passe par une **récupération de branche** (redémarrages sur
   l'autre branche des équations non signées, points réfléchis ou symétrisés,
   « tunnel » depuis une quasi-solution) puis, si elle est réellement incohérente, par
   l'**isolement du conflit** (re-résolution des seules équations indépendantes, pour que
   seules les contraintes en conflit restent non satisfaites).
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

Esquisse de 198 entités / 233 contraintes en une seule composante : ≈ 2,2 ms en release ;
la même avec une cote en conflit (diagnostic complet) : ≈ 150–190 ms
(`cargo test -p gustave-sketch --release -- --ignored --nocapture timing`).

## Limites connues

- Solveur local : un départ situé sur une autre branche que la solution voulue (point
  de l'autre côté d'une droite alors que la cote est plus petite que le bruit, triangle
  retourné…) est en général récupéré, mais pas toujours. Cas résiduel identifié (≈ 1 cas
  sur 600 000 du test de propriétés) : `PointLineDistance(p, L)` combinée à un `Angle`
  entre `L` et une droite passant par `p`, quand ces droites sont presque colinéaires
  (les deux équations sont alors presque dépendantes) ; voir les tests ignorés de
  `tests/properties.rs`.
- Algèbre linéaire dense (avec exploitation du profil) : une contrainte qui relie la toute
  première géométrie à la toute dernière élargit la bande et augmente le coût ; le
  diagnostic d'une grande esquisse en conflit coûte quelques centaines de millisecondes.
- Les décisions de rang utilisent un seuil relatif (`SolverOptions::rank_tolerance`) ; des
  configurations quasi dégénérées peuvent être classées différemment selon le seuil.
- `PointLineDistance` et la tangence utilisent une valeur absolue : la valeur 0 est
  non lisse (utiliser `PointOnLine`).
