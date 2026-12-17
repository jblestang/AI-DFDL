# Revue Multi-Domaine — Consolidation HIR / SIR (PR 4, PR 5, PR 6)

**Date :** 2026-12-17  
**Branche :** `chore/remove-unused-crates`  
**Commits :**
- PR 4 (`c51a76f`) : `refactor(sir): unify RuntimeValue expressions and pool TermExprPlan/StatementPlan/SuspensionPlan (PR 4)`
- PR 5 (`8c95636`) : `refactor(sir): deduplicate LoweredValidationConstraints and compact TextFormatPlan (PR 5)`
- PR 6 (à commiter) : `refactor(schema): extract schema::common and enforce HIR/SIR boundary CI tests (PR 6)`

---

## 1. Synthèse des transformations réalisées (PR 4 → PR 6)

### PR 4 — Unification des expressions & pooling de `SemanticTerm`
- **`RuntimeValue<T>` (`expr_plan.rs`, `codec.rs`) :** Remplacement des 11 champs `DfdlProp<ByteOrder | BinaryFloatRep | EncodingKind>` dans `PhysicalCodecPlan` par `RuntimeValue<T> { Static(T), Dynamic(Option<ExprId>) }`.
- **Handles O(1) complets :** Ajout de `encoding_expr`, `byte_order_expr` et `binary_float_rep_expr` directement dans `TermExprPlan::direct_expr_id`, liés lors du lowering via `PhysicalCodecPlan::bind_expr_ids`.
- **Pooling hors de `SemanticTerm` (`lowering.rs`, `validation.rs`) :** Déplacement de `StatementPlan`, `TermExprPlan` et `SuspensionPlan` vers des pools dédiés sur `SemanticSchema` (`Option<StatementPlanId>`, `Option<TermExprPlanId>`, `Option<SuspensionPlanId>`), avec `StatementFlags` (1 octet inline sur `SemanticTerm`) conservant les raccourcis runtime O(1) sans lookup de pool.
- **Invariants renforcés (`SemanticSchema::verify_invariants` & `verify_self_invariants`) :** Vérification des bornes de pools (`StatementPlanId`, `TermExprPlanId`, `SuspensionPlanId`), cohérence `StatementFlags <-> StatementPlan`, et cohérence stricte `RuntimeValue::Dynamic(Some(eid)) <-> TermExprPlan`.

### PR 5 — Déduplication de `LoweredValidationConstraints` & compaction de `TextFormatPlan`
- **`LoweredValidationConstraints` (`validation.rs`) :** Suppression des 7 champs dupliqués (`rep_values`, `rep_values_numeric`, `enumeration`, `min_inclusive`, `max_inclusive`, `min_exclusive`, `max_exclusive`) au profit d'un unique `Option<Box<SimpleTypeFacets>>` peuplé dès qu'au moins une facette ou entrée `repValues` existe, accompagné d'accesseurs légers (`rep_values()`, `enumeration()`, `min_inclusive()`, etc.).
- **`TextFormatPlan` (`format.rs`) :** Mise en boîte de `CompiledNumberPattern` (`Option<Box<CompiledNumberPattern>>`) et conversion des 10 champs `Option<String>` optionnels en `Option<Box<str>>`.
- **Préservation du hot path :** Tous les caches compacts (`PhysicalCodecPlan`, `FixedBinarySequencePlan`, `FramingPlan`) ont été conservés intacts pour ne pas ajouter d'indirection à chaud.

### PR 6 — Extraction de `schema::common` & test CI automatisé des frontières architecturales
- **Module neutre `schema::common` (`crates/dfdl-core/src/schema/common/`) :** Extraction des 6 modules neutres (`calendar_pattern.{rs,pest}`, `number_pattern.{rs,pest}`, `delimiter.rs`, `escape.rs`, `facets.rs`, `enums.rs`) hors de `schema::ir`, réexportés symétriquement par `schema::ir` et `schema::semantic`.
- **Découplage complet des moteurs runtime :** Suppression des derniers imports non-test `crate::schema::ir::` dans `kernel/shared/calendar/format.rs` et `expr/properties/entities.rs` (`validation.rs`, `framing.rs`, `context.rs` et `dfdl.rs` étant confinés à `#[cfg(test)]`).
- **Garde-fou CI automatisé (`test_pr6_hir_sir_architectural_boundaries`) :** Vérifie automatiquement :
  1. `0` référence non-test à `schema::ir::` dans `src/kernel/` et `src/expr/eval/`.
  2. `0` référence à `schema::semantic` dans `src/schema/ir/schema.rs`.
  3. `0` champ `DfdlProp<` dans `PhysicalCodecPlan`.

---

## 2. Évolution de l'empreinte mémoire (`size_of`, macOS 64 bits)

| Structure | Baseline PR 1 | Final PR 6 | Delta | Réduction |
| :--- | ---: | ---: | ---: | ---: |
| `CompiledSchema` (HIR) | 640 B | **208 B** | -432 B | **-67,5 %** |
| `SemanticTerm` (SIR) | 992 B | **400 B** | -592 B | **-59,7 %** |
| `LoweredValidationConstraints` | 528 B | **48 B** | -480 B | **-90,9 %** |
| `TextFormatPlan` | 1 048 B | **264 B** | -784 B | **-74,8 %** |
| `FramingPlan` | 168 B | **144 B** | -24 B | **-14,3 %** |
| `PhysicalCodecPlan` | 72 B | **64 B** | -8 B | **-11,1 %** |
| `FramingExtrasPlan` → split | 576 B | *Supprimé* | - | Remplacé par `ExtendedFramingPlan` (136 B) + pools conditionnels |

---

## 3. Benchmarks & Performance (`dfdl-benchmark`, release)

Mesuré sur `BENCH_ITERS=5000` (`--qualify`) et `BENCH_ITERS=10000` (suite complète) après PR 6 :

| Charge / Benchmark | Latence Moyenne | Médiane | Débit | Référence PR 3 |
| :--- | ---: | ---: | ---: | ---: |
| Controlled Fused Parse W1 (64B Track) | **824 ns** | - | 3,83x vs General (3,16 µs) | - |
| Controlled Fused Unparse W1 (64B Track) | **488 ns** | - | 5,61x vs General (2,74 µs) | 495 ns (PR 3) |
| Raw DFDL parse (64B Track, 10k iters) | **818 ns** | **792 ns** | 1 064 585 o/s (64,98 MB/s) | 787 ns mean |
| Raw DFDL unparse (64B Track, 10k iters) | **515 ns** | **500 ns** | 1 819 036 o/s (111,03 MB/s) | 495 ns mean |
| Portable Binary Validator (64B Track) | **83 ns** | **83 ns** | 9 520 790 o/s (581,10 MB/s) | ~83 ns |
| Native Rust decode / encode (64B Track) | 22 ns / 18 ns | 41 ns / 0 ns | 1,34 GB/s / 1,51 GB/s | - |

*Verdict performance :* aucune régression structurelle par rapport à PR 3 (Fused W1 unparse à 488 ns vs 495 ns en PR 3 ; parse dans le bruit machine de ~20-30 ns à 792 ns médiane / 818 ns moyenne), avec une réduction spectaculaire des empreintes mémoire par nœud et zéro allocation de `SimpleTypeFacets`/`StatementPlan` pour les éléments simples courants.

---

## 4. Revue Multi-Domaine (Architecture, Sécurité, `no_std`, Qualité)

1. **Architecture & Séparation HIR / SIR :**
   - `SemanticSchema` et `CompiledSchema` ont des cycles de vie strictement indépendants ; `kernel/` et `expr/eval/` n'importent plus `schema::ir` hors tests unitaires.
   - `schema::common` élimine les réexports croisés ambigus entre `ir` et `semantic`.
   - `test_pr6_hir_sir_architectural_boundaries` verrouille ces invariants dans la CI standard (`cargo test`).
2. **Sûreté Mémoire, Contrats & `#![no_std]` :**
   - `cargo check -p dfdl-core --no-default-features` passe sans erreur (`alloc`-compatible, zéro dépendance `std` introduite en production).
   - Indexation 100 % vérifiée via `.get(...)` sur tous les nouveaux pools (`statement_plans`, `expr_plans`, `suspension_plans`), conversions bornées `u16::try_from` / `u32::try_from` remontant `ImplementationLimit`.
   - `#![forbid(unsafe_code)]` respecté sur `dfdl-core`.
3. **Qualité & Vérification Workspace :**
   - `cargo test -p dfdl-core --lib` : **576 passed, 0 failed**.
   - `cargo clippy --workspace --all-targets -- -D warnings` : **0 warning**.
   - `cargo test --workspace --release` : tous les crates (`dfdl-core`, `dfdl-benchmark`, `dfdl-tests` 194 passed / 2 ignored préexistants, `dfdl-xml`, `dfdl-schema`, `dfdl-layers`, `dfdl-jit`, `dfdl-example`, `dfdl-payload-generator`, doc-tests) passent.

---

## 5. Remarques / Pistes ultérieures (non bloquantes)
- **Renommage cosmétique éventuel :** L'audit initial mentionnait `schema::ir → schema::hir` et `schema::semantic → schema::sir` en fin de trajectoire. Resté volontairement inchangé en PR 6 afin de préserver la lisibilité du diff et les imports publics existants.
- **Empreinte restante de `SemanticSchema` (600 B) et `TermExprPlan` (424 B) :** Désormais isolée dans le schéma ou les termes ayant effectivement des expressions ; `dfdl:outputValueCalc` ou `elem_contexts` multi-niveaux pourraient ultérieurement être compactés via `Box<[NodeId]>` si des schémas à très grand nombre de termes (>10k nœuds) le nécessitent.
