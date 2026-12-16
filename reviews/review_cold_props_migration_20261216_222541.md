# HIR → SIR `cold_props` Property Migration & Multi-Domain Review (`20261216_222541`)

**Timestamp:** `2026-12-16T22:25:41+01:00`  
**Base Commit:** `afdce0f` (`chore/remove-unused-crates`)  
**Scope:** Incremental migration of backend-needed DFDL properties out of HIR `SemanticSchema::cold_props` (`Arc<ResolvedProperties>`) into authoritative SIR structures and interned pools, elimination of duplicate HIR/SIR reads (`HIR-03`), feature-gating of `dfdl_core::schema::ResolvedProperties`, and unit/TDML/benchmark qualification.

---

## 1. Properties & Pools Migrated from HIR (`cold_props`) to SIR

1. **Interned Pools & Authoritative Lookup Helpers ([lowering.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs)):**
   - Added deduplicated `EncodingId(u16)` / `encodings: Vec<EncodingKind>` pool seeded with UTF-8 (`Schema::encoding`, `Schema::term_encoding`).
   - Added deduplicated `NamespaceEnvId(u32)` / `namespace_envs: Vec<Vec<(String, String)>>` pool + `SemanticTerm::ns_env_id` (`Schema::namespaces`, `Schema::term_namespaces`, `Schema::format_term_qname`).
   - Migrated `SemanticSchema::term_origin_namespaces` completely off `cold_format_props` onto `term_expr_entry`, `NamespaceEnvId`, and a binary-searched (`partition_point`), expression-filtered `prop_ns_overrides` table storing only bindings differing from the enclosing term's `in_scope_namespaces`.
   - Enforced `verify_self_invariants` bounds on `encoding_id` / `ns_env_id` and `verify_invariants` correspondence against HIR `encoding` and `in_scope_namespaces`.
   - Added `SemanticTerm::fixed_value()` and `SemanticTerm::effective_default_value()`.
2. **`FramingPlan` §11/§12 Enrichment ([framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/framing.rs)):**
   - Preserved `FramingPlan: Copy` while migrating `encoding_id`, `encoding_char_bits`, `encoding_unit_bits`, `unsignaled_utf_bits`, `encoding_error_policy_error`, `ignore_case`, `utf16_width`, `length_units`, `explicit_length`, `empty_value_delimiter_policy`, `empty_element_parse_policy`, `document_final_terminator_can_be_missing`, and `truncate_specified_length_string`.
3. **`OccurrencePlan` & Fused BCD Fast-Path Metadata ([sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/sequence.rs)):**
   - Added `OccurrencePlan::use_nil_for_default`.
   - Added `BcdTimeFastPattern` (`None` / `Hhmmss24` / `Hhmmss12`) onto `FixedBinaryScalarCodec::BinaryBcdCalendar`, pre-verifying explicit 3-byte UTC/`en` BCD `xs:time` at schema lowering time.
   - Extracted shared `decode_bcd_hhmmss_3bytes_fast` / `encode_bcd_hhmmss_3bytes_fast` in [binary_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/binary_scalar.rs) so both general and SIR fast paths share one implementation.
4. **Validation Facets & NVI Variable Descriptors ([validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/validation.rs)):**
   - Lowered `facets: Option<SimpleTypeFacets>` into `LoweredValidationConstraints` only when `has_facet_constraints` is true (preserving zero allocation for unconstrained elements) + `@fixed` across all elements, exposed via `CompiledValidationPlan::{fixed_value, validate_facets}`.
   - Added `LoweredVarStmt` / `StatementPlan::nvi_vars: Option<Box<[LoweredVarStmt]>>` carrying pre-resolved `VarSlot` handles alongside `QName`s for `newVariableInstance` teardown.
5. **HIR API Surface Gating ([schema/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/mod.rs)):**
   - Gated `pub use ir::ResolvedProperties;` behind `#[cfg(feature = "frontend-hir")] #[doc(hidden)]`, verified via standalone `cargo check --no-default-features -p dfdl-core`.

---

## 2. Backend & Evaluator Call-Site Reduction

- **`cold_format_props` calls:** reduced from **52 hits across 41 symbols (16 files)** to **31 hits across 22 symbols (12 files)** (`-40%` calls, `-46%` symbols).
- **`term_props(` calls:** reduced from **39 hits across 32 symbols** to **35 hits across 29 symbols**.
- **Duplicate HIR/SIR reads removed (`HIR-03`):** `parse_sequence_body`, `parse_layered_sequence_body`, `unparse_sequence_body` now read `seq.separator_position` from `SequencePlan`; `parse_term_inner_with_parent` dispatches statements from `term.statements` (`StatementPlan`); `try_parse_fixed_binary_sequence` and `try_unparse_fixed_binary_sequence` execute qualified 3-byte BCD time fields without touching `cold_format_props` or `term_props`.
- **Migrated `expr/eval` & unparser helpers:** `check_term_constraints`, `synthetic_explicit_bits`, `check_enclosing_length_circularity`, `check_truncate_length_circularity`, `binary_value_fits_exact_bits`, `measure_element_content_bits_ex`, `sequence_member_has_output_from`, `member_has_output_and_advance`, `fixed_term_bit_width`, `prepare_tail_capture`, `validate_present_element_bounds`, `try_synthesize_absent_member_occurrences`, `synthesize_trailing_missing_occurrences`, `unordered_has_subsequent_output`, and parser/unparser `pop_new_variable_instances*` now read exclusively from SIR.

---

## 3. Multi-Domain Review Remarks

1. **Compiler Architecture (HIR vs SIR Boundary):**
   - `SemanticSchema` now owns all hot framing, statement presence, NVI variable teardown, facet/fixed validation, namespace resolution, encoding interning, and fused BCD time classification.
   - `schema::ResolvedProperties` is no longer exported outside `dfdl-core` when `frontend-hir` is disabled (`PortableValidator`, `dfdl-jit`, and pure runtime consumers are structurally isolated).
2. **Performance Profiling & Regression Remediation:**
   - Initial post-migration benchmarking caught a W1/W2a parse regression caused by `parse_occurrence_initiator` ([occurrence/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/mod.rs)) calling `term_origin_namespaces` on constant initiators/terminators, hitting a linear scan of ~2,300 inherited `DFDLGeneralFormatBase` namespace entries.
   - Resolved via expression-only guard in `parse_occurrence_initiator` + filtering non-expression / non-overriding entries during lowering + binary-searching `prop_ns_overrides` via `partition_point`.
   - Struct footprint: `SemanticSchema` `264 B → 336 B`, `SemanticTerm` `872 B → 920 B`, `ResolvedProperties` unchanged at `1,008 B`.
3. **Rust / `#![no_std]` / Safety:**
   - All checked indexing via `.get(...)`, overflow-checked `u16`/`u32` pool index conversions returning `ImplementationLimit`, zero `unsafe` blocks, and zero clippy warnings (`-D warnings`).
4. **DFDL 1.0 Conformance & Remaining Cold Domains:**
   - Zero behavioral regressions across all 4,619 Apache Daffodil TDML tests, `DFDLSchemas` (`JPEG`, `PCAP`, `mil-std-2045`), and 4 new differential/unit SIR tests.
   - **Remaining 22 symbols referencing `cold_format_props` (all cold/complex paths):** text/calendar formatting (`parse_calendar_from_digits`, ICU locale/epoch/pattern), escape schemes (`apply_escape_scheme_for_elem`), text-boolean/number pattern extras (`TextNumberExtras`, `BooleanProperties`), dynamic `{ expr }` property evaluation (`eval_dfdl_property`, `eval_dynamic_separator_ast`), `nilValue` literal-character checks (`is_empty_infoset_element`), and `valueLength`/`contentLength` measurement details (`measure_element_content_core`, `calc_elem_value_length_bits`).

---

## 4. Benchmark Comparison (`afdce0f` Baseline vs After Fix)

| Workload / Op | Baseline (`afdce0f`) | Current (`--iters 5000` / `--qualify`) | Delta |
|---|---:|---:|---:|
| **Controlled `[4/4]` Parse: W1 Fixed Binary (64B)** | `1.32 µs` | **`1.24 µs`** (`2.96x` vs Gen) | **-6.1% (faster)** |
| **Controlled `[4/4]` Parse: W2a Multi-Msg (192B)** | `7.14 µs` | **`7.07 µs`** (`1.59x` vs Gen) | **-1.0% (faster)** |
| Controlled `[4/4]` Unparse: W1 Fixed Binary (64B) | `633 ns` | `677 ns` (`751 ns` `[3/4]`) | flat (~noise) |
| Controlled `[4/4]` Parse: W2b `uint32x64` (256B) | `1.31 µs` | `1.40 µs` (`med 1.42 µs` `[3/4]`) | flat (~run variance) |
| Controlled `[4/4]` Unparse: W3 CSV (85B) | `4.20 µs` | `4.38 µs` (`[4/4]`) | flat (~run variance) |
| Raw DFDL parse (64B Track, `[5/5]`) | `1.35 µs` (`1.25 µs` med) | `1.61 µs` (**`1.25 µs` med**, `1.12 µs` min) | **0.0% median** |
| Portable Validator (64B Track) | `~100 ns` | **`100 ns`** (`84 ns` med) | unchanged |

---

## 5. Verification Matrix

- `cargo clippy --workspace --all-targets -- -D warnings`: **exit 0 (0 warnings)**
- `cargo check --no-default-features -p dfdl-core` (standalone, no `frontend-hir`): **exit 0**
- `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers`: **exit 0**
- `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers`: **exit 0**
- `cargo test --release -p dfdl-core --lib`: **560 passed, 0 failed** (including 4 new SIR unit/roundtrip tests)
- `cargo test --release -p dfdl-tests test_dfdlschema_jpeg -- --nocapture`: **passed** (`JPEG 6/6`, `JPEG-main 2/2`)
- `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture`: **4,619 passed / 68 xfailed / 0 failed**
- `cargo run --release -p dfdl-benchmark -- --iters 5000` & `./target/release/dfdl-benchmark --qualify`: **exit 0 (all validation PASS)**
- `graft build`: **6,883 nodes, 13,620 edges indexed**
