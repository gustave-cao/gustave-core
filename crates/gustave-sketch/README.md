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
   « tunnel » depuis une quasi-solution ; le signe forcé d'une équation non signée est
   l'opposé de celui du point de blocage **et**, s'il diffère, l'opposé de celui du départ),
   puis par un **repli global multi-départs** (ci-dessous) et, seulement si tout cela
   échoue et qu'elle est réellement incohérente, par l'**isolement du conflit**
   (re-résolution des seules équations indépendantes, pour que seules les contraintes en
   conflit restent non satisfaites).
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

### Repli global multi-départs

Quand la descente locale et la récupération de branche ont échoué, une solution existe en
général tout près du départ (l'utilisateur a un peu bougé la géométrie, ou modifié une
cote), mais le départ est hors de son bassin d'attraction : de l'autre côté d'un **pli**
du système (deux branches de solutions qui se rejoignent, p. ex. un point presque au pied
de la perpendiculaire à une droite) ou du coin d'une équation non signée ; toute descente
aboutit alors à un minimum parasite de `‖r‖²`.

`Solver::global_search` relance la résolution locale prudente (petite région de confiance)
depuis `x₀ + ρ_k u_k`, où `u_k` est le `k`-ième point de la suite à discrépance faible de
Kronecker (récurrence additive `frac(k α)`, `α_i = φ_n^{-i}`, `φ_n` racine positive de
`x^{n+1} = x + 1`) ramené à `[-1, 1]ⁿ`, et où le rayon `ρ_k` croît géométriquement de
0,5 % à 100 % de l'échelle de longueur de la composante (64 départs). Les directions
quasi aléatoires couvrent uniformément tous les orthants, donc toutes les combinaisons de
choix de branche ; les rayons croissants font que la première solution trouvée est proche
du départ. Un départ prometteur est mené à terme puis peut « tunneler », comme dans la
récupération de branche. Le repli est **déterministe** (même entrée ⇒ même résultat) et
borné par un budget de travail en itérations × inconnues² : il ne coûte rien aux esquisses
bien posées (il ne s'exécute qu'en cas d'échec) et ne s'applique pas aux grosses
composantes (au-delà d'environ 70 inconnues), ce qui préserve le temps de diagnostic d'une
grande esquisse en conflit. Une composante n'est déclarée en conflit qu'après l'échec de ce
repli, et l'analyse de rang/cohérence au point final désigne les contraintes en cause.

Pourquoi pas une homotopie de Newton `H(x, t) = r(x) − (1 − t) r(x₀)` ? Dans le cas réel
elle n'est pas globalement convergente : sur le cas résiduel historique (distance
point-droite + angle entre droites presque colinéaires), l'ensemble des solutions de
`H(·, t)` est vide pour un intervalle de `t` (l'angle impose `θ(t)`, qui passe par 0 alors
que la distance exige `|u| sin θ(t) ≠ 0`) et le chemin part à l'infini, même sur le système
signé correct.

Tangence au point de jonction : si un arc partage une extrémité avec la droite (ou l'autre
arc), la tangence est exprimée en ce point (rayon ⟂ droite, ou centres alignés), ce qui
évite la racine double de la forme « distance = rayon ».

## Performances

Esquisse de 198 entités / 233 contraintes en une seule composante : ≈ 2,2 ms en release ;
la même avec une cote en conflit (diagnostic complet) : ≈ 200 ms (le repli global ne
s'applique pas à une composante de cette taille)
(`cargo test -p gustave-sketch --release -- --ignored --nocapture timing`).

## Validation (test de propriétés)

`tests/properties.rs` : esquisses aléatoires dont les cotes sont mesurées sur une
configuration « vérité », départ = vérité + bruit ≤ 0,2 mm par coordonnée, résolution
exigée à 1e-9 sans conflit signalé. Le test ignoré `campaign_random_sketches` tire les mêmes
entrées sans s'arrêter au premier échec et imprime chaque cas fautif
(`CAMPAIGN_CASES=250000 CAMPAIGN_SEED=7 cargo test -p gustave-sketch --release --test
properties -- --ignored --nocapture campaign`).

| Version | Cas | Échecs |
|---|---|---|
| Avant (récupération de branche seule) | 10 M (graines 1–40) | 26 (≈ 1 / 385 000) |
| + choix du signe forcé corrigé | 10 M (graines 1–40) | 2 |
| + repli global multi-départs | 45 M (campagne : graines 1–160 ; proptest : 25 × 200 000, graines 5001–5025) | 0 |

Coût : débit du test de propriétés ≈ 84 µs/cas contre 82 µs avant (les replis ne
s'exécutent qu'en cas d'échec) ; esquisse de 198 entités inchangée.

## Limites connues

- Solveur local avec replis : le repli global est heuristique (multi-départs bornés), pas
  une méthode à convergence prouvée ; un cas extrême (départ très loin de toute solution,
  grosse composante au-delà du budget) peut encore être déclaré en conflit à tort. Aucun
  échec connu sur le test de propriétés (voir ci-dessus).
- Algèbre linéaire dense (avec exploitation du profil) : une contrainte qui relie la toute
  première géométrie à la toute dernière élargit la bande et augmente le coût ; le
  diagnostic d'une grande esquisse en conflit coûte quelques centaines de millisecondes.
- Les décisions de rang utilisent un seuil relatif (`SolverOptions::rank_tolerance`) ; des
  configurations quasi dégénérées peuvent être classées différemment selon le seuil.
- `PointLineDistance` et la tangence utilisent une valeur absolue : la valeur 0 est
  non lisse (utiliser `PointOnLine`).
