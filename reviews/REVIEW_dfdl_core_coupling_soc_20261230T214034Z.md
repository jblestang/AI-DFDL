# Revue Couplage, Séparation des Préoccupations & Multi-Domaines — `dfdl-core` (P0–P3)

- **Date (UTC)** : `2026-12-30T21:40:34Z`
- **Crate ciblé** : `crates/dfdl-core` (hub afférent de 18 crates dans le workspace)
- **Périmètre** : Corrections P0 (suppression de tous les cycles et arêtes superflues), P1 (découpage des 3 monolithes les plus utilisés), P2 (découpage de `expr/variables`, `properties/entities` et `expr/parser`), P3 (isolation `expr-parser` derrière une feature Cargo).
- **Contraintes respectées** : `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zéro régression d'API publique.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Évolution |
| --- | --- | --- | --- |
| Fichiers `.rs` dans `crates/dfdl-core/src` | 27 | 45 | +18 fichiers modulaires |
| Lignes totales | 20 360 | 20 594 | +234 (en-têtes/imports/façades) |
| Cycles top-level | **1** (`expr ↔ properties`) | **0** (`[]`) | Éliminé |
| Cycles sous-modules `expr` | **2** (`ast ↔ path`, `parser ↔ path`) | **0** (`[]`) | Éliminés |
| Cycles sous-modules `properties` / `infoset` / `kernel` | 0 | **0** (`[]`) | Maintenu |
| Arête `properties → expr` | Présente (`PropertySyntax`) | **Supprimée** (`False`) | Éliminée |
| Arête `properties → pattern` | Présente (wrapper 2 lignes) | **Supprimée** (`False`) | Éliminée |
| Feature `expr-parser` | Absente | **Présente** (`default = ["expr-parser"]`) | Isolation compilation/surface |

> Note méthodologique sur les LOC : la mesure post-refactoring comptabilise `9 359` lignes de code de production hors commentaires/blancs/tests (le plus gros fichier étant désormais `expr/variables/runtime.rs` avec `1 105` lignes de code de production, `1 790` lignes totales commentaires inclus).

### Graphe top-level après refactoring

- `expr -> ['properties', 'util']`
- `infoset -> ['types']`
- `kernel -> ['expr', 'infoset', 'types']`
- `properties -> ['encoding', 'util']`
- `types -> ['expr']`

### Graphes sous-modules après refactoring

- `expr` : `ast -> ['model']`, `parser -> ['ast', 'model']`, `path -> ['model']` (`0` cycle)
- `properties` : `entities -> ['entity_parser', 'keys']`, `parsers -> ['entities', 'entity_parser']` (`0` cycle)
- `infoset` : `node_ref -> ['tree']`, `sink -> ['node_ref', 'tree']` (`0` cycle)
- `kernel` : aucun cycle interne (`0` cycle)

---

## 2. Changements Réalisés

### P0 — Rupture des cycles et suppression des arêtes superflues
- Déplacement de `PropertySyntax` vers [syntax.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/syntax.rs), ré-exporté dans [properties/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/mod.rs) et [expr/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/mod.rs).
- Remplacement du wrapper `is_valid_dfdl_regex` par `pub use dfdl_regex::is_valid_dfdl_regex;` dans [entities/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entities/mod.rs).
- Extraction du modèle de données pur (`UnaryOp`, `BinaryOp`, `ExprAst`, `PathAxis`, `StepTarget`, `PathStep`, `InfosetPath`) dans la feuille [model.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/model.rs), avec ré-exports intacts dans [ast.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/ast.rs) et [path.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/path.rs).
- Déplacement de `impl InfosetPath { parse, try_parse }` dans [expr/parser/path.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser/path.rs) (derrière `#[cfg(feature = "expr-parser")]`).

### P1 — Découpage des 3 monolithes les plus utilisés
- `kernel/state.rs` → `kernel/state/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state/mod.rs), [view.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state/view.rs), [indexed_store.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state/indexed_store.rs) (champs internes restés strictement privés, `ScopeToken`/`SemanticCheckpoint` co-localisés), [infoset_views.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state/infoset_views.rs).
- `infoset/tree/query.rs` → `infoset/tree/query/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/mod.rs), [matcher.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/matcher.rs), [document.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/document.rs), [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/builder.rs), [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/arena.rs).
- `infoset/sink.rs` → `infoset/sink/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/mod.rs), [null_sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/null_sink.rs), [builder_sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/builder_sink.rs), [arena_sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/arena_sink.rs).

### P2 — Découpage de `expr/variables`, `properties/entities` et `expr/parser`
- `expr/variables.rs` → `expr/variables/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/mod.rs), [definitions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/definitions.rs), [runtime.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/runtime.rs).
- `properties/entities.rs` → `properties/entities/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entities/mod.rs), [validate.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entities/validate.rs), [codec.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entities/codec.rs), [runtime_props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entities/runtime_props.rs).
- `expr/parser.rs` → `expr/parser/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser/mod.rs) (conserve `#[grammar = "expr/dfdl_expression.pest"]` avec visibilité resserrée `pub(in crate::expr::parser)` sur `DfdlPestParser`), [path.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser/path.rs).

### P3 — Feature Cargo `expr-parser` (Option 1 retenue)
- Ajout de `default = ["expr-parser"]` et `expr-parser = []` dans [crates/dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml).
- Conditionnement (`#[cfg(feature = "expr-parser")]`) de `expr::parser`, `parse_expr`, `parse_expr_sde`, `validate_expression_namespaces`, du fallback `super::parse_expr` dans `ExprAst::has_variable_or_property_ref`, et des tests dépendants (`expr/ast.rs`, `expr/path.rs`, `infoset/tree/query/mod.rs`, `infoset/tree/tests.rs`, `kernel/state/infoset_views.rs`).
- Activation explicite de `features = ["expr-parser"]` sur les 7 crates consommateurs `default-features = false` : `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-schema`, `dfdl-sir`, `dfdl-unparser`, `dfdl-validator`.
- `dfdl-kernel` et `dfdl-layers` restent sans `expr-parser` (ils ne compilent plus `dfdl_expression.pest` ni `expr::parser`).

> **Point d'attention documenté (P3)** : `pest` et `pest_derive` restent des dépendances obligatoires de `dfdl-core` car [entity_parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entity_parser.rs) (`properties/dfdl_entities.pest`) est requis sans feature par `properties::entities`, `properties::parsers` et `dfdl-kernel` (`coercion.rs`, `delimiters.rs`, `numbers/format.rs`). Les rendre optionnels nécessiterait soit un scanner d'entités sans Pest, soit le déplacement/gating de `entity_parser` + `entities` dans un chantier dédié.

---

## 3. Revue Multi-Domaines

### Architecture & Couplage
- **Points forts** : DAG strictement acyclique aux niveaux top-level et sous-modules ; responsabilité unique respectée sur les 6 sous-arborescences découpées ; zéro fuite de visibilité inutile (`ScopeToken`/`SemanticCheckpoint` encapsulés dans `indexed_store`, `DfdlPestParser` borné à `pub(in crate::expr::parser)`).
- **Axes d'amélioration futurs** : `expr/variables/runtime.rs` (`1 105` lignes de code de production) pourra être scindé ultérieurement (lookup/mutation/rollback vs résolution des défauts paresseux) si le fichier continue à grossir. `properties/entity_parser.rs` reste le seul frein au retrait complet de `pest`/`pest_derive` sur `--no-default-features`.

### Rust, `#![no_std]` & Sécurité
- **Points forts** : `#![no_std]` + `alloc` et `#![forbid(unsafe_code)]` préservés sur toutes les matrices ; `init_pest_call_limit()` reste actif même en `--no-default-features` pour protéger `entity_parser` ; `clippy -D warnings` propre sans aucun warning (y compris `unused_imports` corrigé sur `infoset/tree/tests.rs:62` pour `--no-default-features`).
- **Remarque mineure** : sous `--no-default-features`, le fallback sur `predicate_expr` brut (sans `predicate_ast` pré-compilé) dans `ExprAst::has_variable_or_property_ref` retourne `false` au lieu d'invoquer `parse_expr`. Ce comportement est cohérent puisque aucun `ExprAst` avec prédicat non compilé ne peut être créé via `expr::parser` dans ce profil.

### Isolation Git & Local-Only
- `git status --short` vérifié propre (aucun crate local-only suivi).
- Index Graft reconstruit (`9 208` nœuds, `15 924` arêtes, `562` cartes).

---

## 4. Résultats de Vérification

| Commande | Résultat |
| --- | --- |
| `cargo check -p dfdl-core --no-default-features` | PASS (0 warning) |
| `cargo clippy -p dfdl-core --no-default-features -- -D warnings` | PASS (0 warning) |
| `cargo clippy -p dfdl-core --all-targets --no-default-features -- -D warnings` | PASS (0 warning, après gating `DFDLErrorKind`) |
| `cargo clippy -p dfdl-core --all-targets --all-features -- -D warnings` | PASS (0 warning) |
| `cargo test -p dfdl-core --no-default-features` | PASS (**55/55** unit + **2/2** doc-tests) |
| `cargo test -p dfdl-core --all-features` | PASS (**76/76** unit + **2/2** doc-tests) |
| `cargo check --workspace` | PASS (tous les crates compilent) |
| `graft build` | PASS (`9208` nœuds, `15924` arêtes) |
