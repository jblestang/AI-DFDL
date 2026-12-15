# HIR / SIR Frontier Hardening & Unification Multi-Domain Review (`2026-12-16 00:05:10`)

**Branch:** `chore/remove-unused-crates`  
**Diff Scope:** `35 files changed, 1465 insertions(+), 882 deletions(-)`

---

## 1. Domain Review Across Architecture, Safety & Conformance

### A. Compiler IR & Algebraic Typing (`SemanticSchema` & `TermAnalysis`)
- **[`crates/dfdl-core/src/schema/semantic/lowering.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs), [`crates/dfdl-core/src/schema/semantic/analysis.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/analysis.rs), [`crates/dfdl-core/src/schema/semantic/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/mod.rs):**
  - Replaced `SemanticSchema`'s 11 parallel SoA vectors (`analyses`, `codecs`, `framings`, `choices`, `group_refs`, `occurrences`, `sequences`, `validations`, `statements`, `expr_plans`, `suspensions`) with `terms: Vec<Option<SemanticTerm>>` + `SemanticTermKind` (`SimpleElement`, `ComplexElement`, `Sequence`, `Choice`, `GroupRef`), preserving all existing accessors and adding `semantic_term(id)`.
  - Fixed the sparse-`NodeId` gap asymmetry: `term_analysis(gap)`, `expr_plan(gap)`, and `suspension_plan(gap)` now return `None` instead of `Some(&Default)`.
  - Precomputed `TermAnalysis::requires_representation` and `TermAnalysis::has_required_zero_repr_work` during `lower_term_recursive`, eliminating the two runtime $O(V^2)$ HIR DFS traversals (`term_requires_representation_impl` / `term_has_required_zero_repr_work_impl`) on [`CompiledSchema`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs).

### B. Phase Ordering & HIR/SIR Compilation Pipeline (`builder.rs` & `path_validation.rs`)
- **[`crates/dfdl-core/src/schema/builder.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs), [`crates/dfdl-core/src/schema/ir/schema.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs), [`crates/dfdl-core/src/schema/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/mod.rs):**
  - Eliminated the phase inversion in `CompiledSchema::try_from_builder_parts`: split validation into pre-lowering `validate_hir_structural_parts` (adding a unique `NodeId` invariant check) -> SIR lowering & `verify_invariants` -> post-lowering `validate_sir_semantic_parts` consuming the already-lowered `FramingPlan`, `PhysicalCodecPlan`, and `TermAnalysis::has_representation`.
  - Removed throwaway `FramingPlan::from_term` / `PhysicalCodecPlan::from_simple_type` calls, `term_has_representation_hir`, and dead export `validate_schema_ir`.
- **[`crates/dfdl-core/src/schema/semantic/expr_plan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/expr_plan.rs), [`crates/dfdl-core/src/schema/ir/path_validation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/path_validation.rs):**
  - Stored `pub ast: Option<ExprAst>` on `CompiledExprEntry` and `pub primary_elem_context: Vec<NodeId>` on `TermExprPlan` (captured from `build_static_dfs_info`'s `root_element_id` DFS pass), and exported `pub(crate) fn unwrap_trace_ast`.
  - Removed `parse_braced_expr`, `unwrap_trace_ast`, `build_element_ancestor_stacks`, `collect_ancestor_stacks_dfs`, and `validate_expr_query_paths` from `path_validation.rs`, reusing SIR ASTs (`term_expr_ast`) and primary element contexts directly.

### C. Execution Kernel Authority & Zero-Raw-HIR Backend Boundary
- **Fail-fast SIR enforcement (`kernel/parser`, `kernel/unparser`, `expr/eval`, `dfdl-payload-generator`):**
  - Added `require_framing_plan`, `require_occurrence_plan`, `require_validation_plan`, and `require_statement_plan` returning `DFDLErrorKind::InternalInvariant` on missing SIR slots; removed all 8 production `FramingPlan::from_term` fallbacks, `lower_occurrence_fallback`, `.map_or_else` fallbacks on `statement_plan` / `validation_plan`, and the `PhysicalCodecPlan::from_text_simple_type` fallback in [`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs).
  - Wired pre-parsed SIR `term_expr_ast` / `term_expr_entry` lookups into [`ivc.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/ivc.rs), [`asserts.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks/asserts.rs), [`choice.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs), [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [`ordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/ordered.rs), [`navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs), and [`schema_walk.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/schema_walk.rs).
  - Remaining `parse_expr` calls outside `schema/` / `expr/` are documented and limited to standalone dynamic raw strings lacking owning `NodeId` / `DfdlProp` backing (inherited stacked delimiters in [`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs), escape chars in [`suspensions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs), raw strings in [`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs) / [`dfdl.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/dfdl.rs), synthetic `PathStep` predicates without `predicate_ast`, and invalid-expression error formatting fallbacks).
- **Zero-raw-HIR backend boundary ([`capability.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/capability.rs), [`validator/plan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/validator/plan.rs), [`dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs)):**
  - Enriched [`FramingPlan`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/framing.rs), [`PhysicalCodecPlan`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/codec.rs) (`BinaryHex.byte_order` + `static_byte_order()`), and [`CompiledValidationPlan`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/validation.rs) (`LoweredValidationConstraints`, allocated only when constraints exist) + [`StatementPlan`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/validation.rs) (`discriminator_expr`, `assert_exprs`).
  - Verified **0** production `.properties.` / `props.` accesses remain in `capability.rs`, `validator/plan.rs`, and `dfdl-jit/src/layout.rs`.

### D. Rust / `no_std + alloc` / Embedded ARM Safety
- Zero `unsafe` code added; `#![forbid(unsafe_code)]`, `--no-default-features`, and `thumbv7m-none-eabi` all build with 0 warnings under workspace deny lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `missing_docs`).

---

## 2. Observed Verification Matrix (All Run After Final Edits)

| Check | Command | Observed Result |
| --- | --- | --- |
| **Workspace Clippy** | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 errors, 0 warnings) |
| **`no_std` Host** | `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | **PASS** (0 warnings) |
| **`no_std` Embedded ARM** | `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | **PASS** (0 warnings) |
| **`dfdl-core` Suite** | `cargo test -p dfdl-core` | **PASS** (`529` lib + all `10` integration suites + `4` doctests, `0` failed) |
| **`dfdl-schema` Suite** | `cargo test -p dfdl-schema` | **PASS** (`190 passed; 0 failed`) |
| **`dfdl-jit` Suite** | `cargo test -p dfdl-jit` | **PASS** (`23` unit + `1` `test_dump_assembly` + `2` `test_faketdl_comparison`, `5` microbenchmarks ignored, `0` failed) |
| **`dfdl-payload-generator`** | `cargo test -p dfdl-payload-generator` | **PASS** (`4` unit + `21` integration, `0` failed) |
| **`dfdl-benchmark`** | `cargo test -p dfdl-benchmark` | **PASS** (`17 passed; 0 failed`) |
| **OGF DFDL 1.0 Conformance** | `cargo test -p dfdl-tests ogf_dfdl10_conformance -- --nocapture` | **PASS** (`9 passed; 0 failed`, `187` filtered out) |
| **Apache Daffodil TDML Suite** | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **PASS** (`4619 passed (98.5%)`, `68 xfailed (1.5%)`, `0 failed` across `188` executed suites) |
| **Graft Knowledge Graph** | `graft build` | **PASS** (exit 0; `6591` nodes, `12983` edges, `398` cards) |
