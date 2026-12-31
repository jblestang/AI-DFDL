# Multi-Domain Review — `dfdl-hir` Coupling Quality & Separation of Concerns (P0–P3)

- **Timestamp (UTC):** `2026-12-31T04:06:07Z`
- **Crate:** `crates/dfdl-hir` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`)
- **Scope implemented:** **P0, P1, P2 et P3**
- **Garde-fous respectés:** Aucune modification sur `crates/dfdl-payload-generator/Cargo.toml` ni `Cargo.toml` racine.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Delta |
| :--- | ---: | ---: | ---: |
| Fichiers prod `.rs` (`src/`) | 46 | 56 | +10 (découpage modulaire) |
| Fichiers totaux `.rs` (`src/`) | 49 | 59 | +10 |
| Code prod LOC | 18 960 | 19 327 | +367 (+1,9 %, headers/contexts) |
| Code test LOC (`src/`) | 10 085 | 10 085 | 0 |
| Dépendance directe `dfdl-io` | présente (13 refs pour 2 enums) | **supprimée** | **-1** (`dfdl_core::io`) |
| Cycles SCC top-level | 0 | 0 | 0 |
| Cycles SCC `ir/` | **1** (`path_match↔schema↔validation`) | **0** | **-1** |
| Cycles SCC `properties/` | 0 | 0 | 0 |
| Cycles SCC `lowering/` | 0 | 0 | 0 |
| Arêtes montantes `lowering/expr_plan/* → mod.rs` | 2 (`dfs`, `ast_analysis`) | **0** (`util.rs`) | **-2** |
| `pub mod` dans `lowering/mod.rs` | **10** | **1** (`calendar`) | **-9** |
| Plus gros fichier prod (code LOC) | `lowering/mod.rs` (1 314) | `ast_analysis.rs` (894) | **-420** (-32 %) |
| Plus longue fonction prod (code LOC) | `try_lower_with_options` (1 002) | `assemble_semantic_schema` (539) | **-463** (-46 %) |
| Fonctions à 7 paramètres | **2** | **0** | **-2** |
| Fonctions à ≥ 6 paramètres | **12** | **4** | **-8** |
| Wrappers morts supprimés (après resserrement `pub(crate)`) | — | **4** | `-4` fonctions sans appelant |
| Régressions workspace (23 crates) | — | **0** | — |

---

## 2. Changements réalisés

### P0 — Dépendance `dfdl-io`, cycle SCC `ir/` et séparation HIR / SIR
- Suppression de `dfdl-io` dans [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/Cargo.toml) (`[features] std` et `[dependencies]`). Migration des imports `BitOrder`/`ByteOrder` dans `src/` et [expression_schema_integration.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/tests/expression_schema_integration.rs) vers `dfdl_core::io::*`.
- **Cycle `ir::path_match ↔ ir::schema ↔ ir::validation` éliminé :** extraction des types de nœuds purs (`CompiledType`, `CompiledElement`, `CompiledSequence`, `CompiledChoice`, `TermKind`, `CompiledTerm`, `CompiledSchemaParts`) dans le module feuille [ir/types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/types.rs). Réexports conservés dans [ir/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/mod.rs) et [ir/schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/schema.rs).
- **Remise à niveau de la frontière HIR/SIR :** déplacement de `validate_sir_semantic_parts` hors de `ir/validation.rs` vers [lowering/sir_validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/sir_validation.rs), en réutilisant `ir::validation::validate_initiated_content_child` via `HirValidationView`.

### P1 — Décomposition de `lowering/mod.rs` et `lowering/sequence.rs`
- [lowering/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/mod.rs) ramené à un orchestrateur lisible :
  - Phases 2–9 extraites dans [lowering/passes.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/passes.rs) (`LoweringScratch`, `run_lowering_passes`).
  - Phase 10 extraite dans [lowering/pool_assembly.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/pool_assembly.rs) (`PoolAssemblyInput`, `assemble_semantic_schema`, `precompile_encoded_delims`, `precompile_unparse_delims`, `lift_empty_stmt_seq_and_text_defaults`, `compute_term_reachable_qnames`).
- `lowering/sequence.rs` (1 061 code LOC) scindé en [lowering/sequence/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/sequence/mod.rs) (`OccurrencePlan`, `SequencePlan`) et [lowering/sequence/fixed_binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/sequence/fixed_binary.rs) (`FixedBinaryBudgetArgs` 6→1 param, `collect_element_step` 6→4 params).

### P2 — `lowering/expr_plan/`, `ir/properties/` et `builder/`
- [lowering/expr_plan/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/expr_plan/mod.rs) :
  - Utilitaires `push_unique` / `extend_unique` déplacés dans le module feuille [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/expr_plan/util.rs) (0 arête montante vers `mod.rs`).
  - `ExprPlanLowerCtx` (6→1 param), `SuspensionDepCtx` (7→3 params), `Pass3Env`, `FixedPointEnv`.
  - Découpage de `lower_expr_and_suspension_plans_with_options` en `analyze_all_term_exprs` (Pass 3) et `propagate_suspension_fixed_point` (Pass 4).
- `ir/properties.rs` (968 code LOC) scindé en [ir/properties/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/properties/mod.rs), [sub_structs.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/properties/sub_structs.rs) (`CalendarProperties`, `TextNumberExtras`, `BooleanProperties`, `ColdExtProperties`) et [accessors.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/ir/properties/accessors.rs).
- `builder.rs` scindé en [builder/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/builder/mod.rs) et [builder/alignment.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/builder/alignment.rs) (règles pures Table 14 réexportées à l'identique). `add_term_with_props` décomposée en `normalize_term_properties`, `compile_and_check_term_exprs`, `precompile_term_patterns_and_statements`.

### P3 — `properties/store/`, arité et visibilité `lowering`
- `properties/store.rs` (963 code LOC) scindé en [properties/store/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/properties/store/mod.rs) (stockage, accès, assertions, variables) et [properties/store/merge.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/properties/store/merge.rs) (`try_apply_layer_inner` décomposée en `count_new_layer_bindings`, `apply_layer_bindings`, `merge_layer_statements_and_meta`).
- Note explicative ajoutée dans [properties/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/properties/mod.rs) documentant la divergence intentionnelle de `local_only` vs `PropertyKey::is_inheritable()` (`Alignment`, `AlignmentUnits`, `FillByte`) afin de rester fidèle à `resolution/*.rs`.
- Réduction des arités internes restantes : `build_static_text_format_extras` (7→2 via `RawTextFormatTokens` dans [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/format.rs)), `lower_choice_plan` (6→3 via `ChoiceLowerCtx` dans [choice.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/choice.rs)), `check_static_binary_{length,calendar}_sde` (6→3 via `BinarySdeTarget` dans [deferred_sdes.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/deferred_sdes.rs)).
- Resserrage de visibilité dans [lowering/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/src/lowering/mod.rs) : 9 sous-modules passés en `pub(crate) mod` (seul `pub mod calendar;` reste public car consommé par `dfdl-parser` et `dfdl-tests`). Suppression des 4 wrappers morts révélés par ce resserrement (`lower_expr_and_suspension_plans`, `extended_framing_plan_from_props`, `sequence_plan_try_lower`, `fixed_binary_sequence_try_lower`).

---

## 3. Revue Multi-Domaine

### Architecture, Couplage & SoC
- **Points forts :** Graphe de modules strictement acyclique à **tous les niveaux** (`top-level`, `ir/`, `properties/`, `lowering/`, `lowering/expr_plan/`). Frontière HIR/SIR assainie (`ir/` ne connaît plus `SemanticSchema` ni ses plans post-lowering). Surface API `dfdl_hir::lowering::*` réduite de 90 % (`10 → 1` `pub mod`).
- **Gain concret immédiat :** Le resserrement `pub(crate)` a immédiatement mis au jour 4 fonctions wrappers mortes qui ont été supprimées proprement sans ajouter de `#[allow(dead_code)]`.

### Rust, Sécurité & `#![no_std]`
- `#![no_std]` + `alloc` vérifié (`--no-default-features`), `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- Aucun `#[allow(clippy::too_many_arguments)]` ni `#[allow(dead_code)]` introduit. Les 5 `#[allow(...)]` en prod sont inchangés (tous préexistants : `#[cfg(test)]` modules et wrappers `test-helpers`/tests).
- Scopes de borrow propres dans `propagate_suspension_fixed_point` (`dep_ctx` isolé avant `suspension_reqs.get_mut`).

### Sémantique DFDL & Compatibilité
- Aucune modification de logique métier, de règles Table 14, ni de sémantique `local_only` / `resolution/*.rs`.
- 100 % des réexports publics utilisés par `dfdl-schema`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-benchmark`, `dfdl-tests` et `dfdl-payload-generator` sont préservés.

---

## 4. Points résiduels documentés (hors périmètre P0–P3)

1. `ResolvedProperties` conserve ses 79 champs `pub` et `SchemaBuilder` / `PropertyStore` leurs champs `pub` existants pour compatibilité ascendante avec les appelants du workspace.
2. `impl CompiledSchema` reste réparti entre `ir/schema.rs` et `ir/path_validation/{mod,ast_checks,target_resolution}.rs` (`check_ast_query_paths` à 380 code LOC).
3. `assemble_semantic_schema` (539 code LOC) et `analyze_all_term_exprs` (428 code LOC) restent des fonctions de taille moyenne mais linéaires et cohérentes, chacune pouvant être découpée davantage ultérieurement si besoin.
4. `crates/dfdl-payload-generator/Cargo.toml` déclare `dfdl-hir` en dépendance normale alors qu'il n'est utilisé que dans `tests/test_payload_generator.rs` (non modifié conformément à la consigne).
5. 4 fonctions à 6 paramètres conservées (`collect_branch_first_qnames`, `push_fixed_value_validation_error` API publique, `define_variable_full` API publique, `validate_term_exprs`).

---

## 5. Vérifications exécutées

| Commande | Résultat |
| :--- | :--- |
| `cargo clippy -p dfdl-hir --all-targets` | **PASS** — 0 warning, 0 error |
| `cargo test -p dfdl-hir --no-default-features` | **PASS** — 144/144 (102 + 3 + 29 + 10) |
| `cargo test -p dfdl-hir --all-features` | **PASS** — 144/144 (102 + 3 + 29 + 10) |
| `cargo test -p dfdl-schema` | **PASS** — 223/223 (214 unit + 9 intégration) |
| `cargo check --workspace --all-targets` | **PASS** — 23 crates, 0 error |
| `git status --short -- crates/dfdl-payload-generator Cargo.toml` | **PASS** — aucune modification |
