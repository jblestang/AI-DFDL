# Multi-Domain Code Review: Semantic IR Invariant Hardening

- **Date:** 2026-12-23 (`20261223_162618`)
- **Branch:** `chore/remove-unused-crates` (on top of commit `994aebf`)
- **Domains:** Rust & Type Safety, Compiler/IR Design, DFDL 1.0 Semantics, Safety & Maintainability

## 1. Summary of Changes

1. **Validated construction gate (`crates/dfdl-sir/src/semantic/lowering/mod.rs`):**
   - Added private `SemanticSchema::assemble_from_parts(parts)` computing `DIRECT_ARENA_PARSE` / `DIRECT_ARENA_UNPARSE` capability bits.
   - Added `pub fn SemanticSchema::try_from_parts(parts: SemanticSchemaParts) -> DFDLResult<Self>`, which assembles the schema and runs `verify_self_invariants()` across all build profiles (including release) before returning `Ok(schema)`.
   - Gated the unchecked `SemanticSchema::from_parts` behind `#[cfg(any(test, feature = "test-helpers"))]` and `#[doc(hidden)]`, and updated `SemanticSchemaParts` doc links to `SemanticSchema::try_from_parts`.

2. **Eliminated duplicate lowering verification (`crates/dfdl-hir/src/lowering/mod.rs`):**
   - `try_lower_with_context` now constructs the schema via `SemanticSchema::try_from_parts(...)`.
   - Removed redundant `semantic.verify_self_invariants()?;` calls in `SemanticLowerer::lower`, `lower_ref`, and `lower_with_path_validation`.

3. **Decomposed release-mode SIR self-invariant verifier (`crates/dfdl-sir/src/semantic/lowering/verify.rs`):**
   - `verify_schema_tables` (L301): root slot presence, `encodings[0] == EncodingKind::Utf8`, empty `namespace_envs[0]`, dense `terms` slot identity (`sem.id.0 as usize == slot_idx`), `term_introspection_ids` bounds, strictly sorted `prop_ns_overrides` by `NodeId.0` (using safe `windows(2)`), and valid targets.
   - `verify_expr_inventory` (L367): dense `entry.id.0 as usize == idx`, valid `entry.owner`, `BoundExprOp` soundness (`parsed && ast.is_some()`, `LookAheadU64` bounds, valid `VarSlotLoad`), valid `deps.var_reads`, and valid `deps.path_refs.target_nodes`.
   - `verify_term_framing_and_analysis` (L435): framing/format/delimiter/cold pool handle bounds, bidirectional `has_escape_scheme == escape_scheme_id.is_some()`, strictly positive `alignment_bits`/`encoding_unit_bits`/`encoding_char_bits`, `TermAnalysis` `min <= max`, and `constant_content_and_value_bits` soundness.
   - `verify_term_expr_plan` (L584): checks `expr_ids`, all 13 direct O(1) handles (owner + exact `ExprOrigin`), `assert_exprs`, `set_var_exprs`, `nvi_exprs`, cached `VarSlot`s, and context `NodeId`s.
   - `verify_occurrence_plan` (L674): consistency of `is_scalar`, `is_array`, `is_parsed`, `is_stop_value` with `min_occurs`, `max_occurs`, `occurs_count_kind`.
   - `verify_sequence_plan` (L693) & `verify_fixed_binary_plan` (L722): `is_empty_statement_sequence == members.is_empty()`, valid member slots, `FixedBinarySequencePlan` ordering/separator/eligibility/width/alignment/codec/ASCII-pad/calendar checks, checked sums against `total_bits` and `total_occurrences`, and aggregate flag consistency.
   - `verify_choice_plan` (L872): branch slot validity, duplicate `single_byte_tag` flag consistency, dispatch tables (`exact_keys`, `key_ranges`, `lookahead.byte_lut`, `lookahead.int_keys`, `default_empty_branch`, `unparse_first_elements`), `lookahead.bit_count in 1..=64`, `byte_lut` restricted to `bit_count <= 8`, sorted `int_keys`, and strictly sorted `unparse_first_elements`.
   - `GroupRef` checks inside `verify_self_invariants` (L998): valid target, `chain_depth >= 1`, `sem.framing.is_hidden => chain_is_hidden`, `is_transparent => !chain_is_hidden && !sem.framing.is_hidden`.
   - Extended `verify_capabilities` (L206): `DIRECT_ARENA_PARSE` / `DIRECT_ARENA_UNPARSE` soundness and `has_runtime_variables` soundness.
   - Added unit tests covering all new invariant categories (`test_try_from_parts_and_schema_table_invariants`, `test_expr_inventory_framing_analysis_and_expr_plan_invariants`, `test_occurrence_sequence_choice_group_ref_and_capability_invariants`).

## 2. Review Findings

### Resolved during verification — Option A: `BoundExprOp::LookAheadU64` allows `bits == 0`
- **Issue:** Initial check rejected `bits == 0`, causing `lookAhead.tdml::lookAhead_zeroBitsize_01` to fail during `SemanticSchema::try_from_parts`.
- **Root cause:** `crates/dfdl-sir/src/semantic/expr_plan.rs:684` and `crates/dfdl-hir/src/lowering/invariants.rs:501` explicitly permit `bits == 0` (`dfdlx:lookAhead(offset, 0)` evaluates to `0`), unlike `CompiledLookAheadDispatch` (`choice.rs:94`) which requires `1..=64`.
- **Resolution:** Updated `verify_expr_inventory` (L392–L398) to reject `*bits > 64 || offset.saturating_add(*bits) > 512`, updated the error message, added an explanatory comment, and added a positive unit test case for `bits == 0`.

### Open low-priority hardening observation
- **Direct-arena eligibility and `has_dynamic_encoding`:** `compute_direct_arena_parse` and `compute_direct_arena_unparse` in `crates/dfdl-sir/src/semantic/arena_eligibility.rs` (lines 1079 and 1112) check `schema.capabilities().has_hidden_groups()` and codec `RuntimeValue::Static`, but do not inspect `t.framing.has_dynamic_encoding` on binary elements whose codec carries no `encoding` field. Worth evaluating in a follow-up hardening pass (not changed here to stay scoped).

### Safety, `#![no_std]`, and Style
- Zero `unsafe` code (`#![forbid(unsafe_code)]`).
- `#![no_std]` + `alloc` preserved (`alloc::vec::Vec::is_empty` used instead of `std`).
- Bounds-safe slice traversal (`windows(2)` + `matches!`) used for sorted-table checks.
- No compilation, clippy, or rustdoc warnings.

## 3. Verification Results

All commands ran with `CARGO_INCREMENTAL=0` (disk conservation):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass (0 warnings) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | Pass (0 warnings) |
| `cargo check --no-default-features -p dfdl-sir -p dfdl-hir` | Pass |
| `cargo test -p dfdl-sir` | Pass (`19 passed; 0 failed`) |
| `cargo test -p dfdl-tests --release --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact` | Pass (`1 passed; 0 failed`; ran in 8.46–8.71s; exact internal per-case totals not emitted in tail/filtered stdout) |
| `graft build` | Pass (`8311` nodes, `15147` edges; 3 of 519 files re-parsed) |

## 4. Diff Scope

- `crates/dfdl-hir/src/lowering/mod.rs`: +11 / -14
- `crates/dfdl-sir/src/semantic/lowering/mod.rs`: +47 / -13
- `crates/dfdl-sir/src/semantic/lowering/verify.rs`: +1501 / -140 (includes comprehensive unit tests)
- `reviews/review_sir_invariants_20261223_162618.md`: review record (this file)
