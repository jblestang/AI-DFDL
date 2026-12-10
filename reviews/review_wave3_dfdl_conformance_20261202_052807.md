# Wave 3 Multi-Domain Review: DFDL v1.0 Conformance & Verification

**Date:** `2026-12-02T05:28:07+01:00` (`reviews/review_wave3_dfdl_conformance_20261202_052807.md`)  
**Scope:** Remediation of all 8 audit findings ([`review_dfdl_expert_20261201_224912.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_dfdl_expert_20261201_224912.md)) plus downstream integration fixes exposed by the DFDLSchemas and Apache Daffodil TDML suites.  
**Exclusions:** `crates/dfdl-jit/` untouched; zero new external crates added.

---

## 1. DFDL v1.0 Conformance Domain

1. **DFDL-P0-1 (§16.1.5 `occursCountKind="stopValue"` & `dfdl:occursStopValue`):**
   - Added compile-time SDE validation requiring non-empty `dfdl:occursStopValue` when `occursCountKind == "stopValue"` ([`pre_resolution.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L66-L78)), `ColdExtProperties::occurs_stop_value` storage, runtime parsing stop-value termination + infoset/vmap/validation rollback on match + missing-stop-value `Parse` error + non-fatal `minOccurs` validation ([`element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L265)), and unparser stop-value emission ([`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)).

2. **DFDL-P0-2 (§13.2.1 Escape Scheme Symmetry):**
   - Removed unconditional `escapeEscapeCharacter` self-doubling in both `EscapeKind::EscapeCharacter` and `EscapeKind::EscapeBlock` ([`escape.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L80-L180)), making `escapeEscapeCharacter` escape only `escapeCharacter` / `escapeBlockEnd`.
   - Fixed [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L366-L382) so delimited scanning does not fall through and consume trailing non-delimiter bytes after `escapeBlockEnd`.

3. **DFDL-P0-3 (§12.3.1, §13.15–§13.16 `emptyValueDelimiterPolicy` & `dfdl:useNilForDefault`):**
   - Wired `emptyValueDelimiterPolicy` gating on simple empty elements in unparsing ([`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L960-L984)) and separator suppression ([`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L380-L452)), keeping `Complex` elements exempt per DFDL §12.3.1 (`Functions.tdml::nilled_05/08/09`).
   - Cataloged `SepTests.tdml::test_sep_evdp_1` as `UpstreamDefectKind::RequiresTwoPassRoundTrip` because it asserts Daffodil's `emptyValueDelimiterPolicyWarning: 'none' ignored, 'both' used` under `roundTrip="onePass"` while DFDL §12.3.1 unparses `"John,,Doe"`.
   - Resolved `dfdl:useNilForDefault` (invalid value -> `SchemaDefinition` error) and emitted `ElementState::Nil` on empty defaulted nillable simple representations during parsing ([`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L644-L795)).

4. **DFDL-P0-4 (§7.7 Variable State Machine & Scope):**
   - Undeclared `newVariableInstance` and `set_external_variable` now return `DFDLErrorKind::SchemaDefinition`, `VariableState::Read` rejects set-after-read during unparsing too, and `UnparseOnly` / `ParseOnly` `newVariableInstance` guards resolve via QName (`find_var_index_by_qname`).
   - Skipped `execute_set_variables` on `outputValueCalc` elements during unparsing (DFDL §7.9 / §17.1), restricted dynamic `byteOrder` evaluation to binary non-hexBinary simple elements (§13.2), removed the eager forward-`setVariable` workaround in `execute_new_variable_instances` (allowing `Undefined -> Set -> Read` via suspensions for `mil-std-2045` / `envelope-payload`), and added the built-in `urn:org.apache.daffodil.layers.gzip` `gzipLayer.dfdl.xsd` fallback defining `gz:compressionLevel` in [`schema_doc.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L576-L597).

5. **DFDL-P1-1 (§14.3, §16.1.4 Unordered Sequences):**
   - Speculative rollback in [`unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs) now restores `warnings`, `in_scope_delimiters`, and `in_scope_terminators`, checks `bit_position` + `sep_policy != Never`, treats `occursCountKind="parsed"` `minOccurs` violations as `Validation` diagnostics rather than fatal parse errors, runs `inputValueCalc` before probing duplicate scalar instances (`Scalar Element Error: Multiple instances detected`), and adds `unparse_unordered_sequence_members` in [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs).

6. **DFDL-P1-2 & DFDL-P1-3 (Prefixed Complex Unparse & Explicit Choice Length):**
   - Complex `lengthKind="prefixed"` unparsing now inherits `writer.bit_order()`, propagates `current_namespaces`, `ovc_values`, `dynamic_overrides`, `sequence_depth`, and `warnings`, measures `payload_bits` pre-flush, and emits via `suspensions::write_bit_chunk` without byte-padding corruption.
   - `choiceLengthKind="explicit"` unparsing uses `fill_byte_value` + `write_fill_padding` for LSBF/entity fidelity; parsing uses character bit width (`encoding_char_bits`/`encoding_unit_bits`) and skips static pre-check on variable-width UTF-8.

7. **DFDL-P1-4 (§17, §23 Structured Suspension Retryability & Cross-Sequence OVC Bubbling):**
   - Added `DFDLError::is_suspension_retryable: bool` in [`error.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs#L66-L120), replacing fragile substring checks in `is_suspendable_ovc_error`.
   - Added `sequence_depth`, bounded `term_contains_ovc`, unconditional `child_cursor` restoration on complex unparse errors, `SuspendedOvc::parent_child_cursor` for suspended nested groups (`Sequence`/`Choice`/`GroupRef`), and sub-byte `BitWriter::checkpoint`/`rollback` (`writer_bit_buf`, `writer_bits_in_buf` in [`traits.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/traits.rs#L28-L42) & [`bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L850-L875)).

---

## 2. Rust, Safety, `#![no_std]`, and Compiler/IR Review

- **`#![no_std]` integrity:** `dfdl-core` and `dfdl-schema` build cleanly with `--no-default-features` (`alloc` only).
- **Panic-free / lint discipline:** `cargo clippy --workspace --all-targets -- -D warnings` (enforcing `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`) passes with **0 warnings / 0 errors**.
- **Struct size invariant:** `schema::ir::tests::test_resolved_properties_size_bounded` passes with rare Wave 3 fields placed cleanly inside `ColdExtProperties`.
- **Performance:** Zero extra allocations on hot paths; `DFDLError` adds a single `bool`; `term_contains_ovc` is depth-bounded (`< 16`) and invoked only on sequence member OVC unwind.

---

## 3. Directly Observed Post-Final-Edit Verification Results

| Check / Suite | Command / Target | Result |
| :--- | :--- | :--- |
| `dfdl-core` `no_std` | `cargo check -p dfdl-core --no-default-features` | **Passed** |
| `dfdl-schema` `no_std` | `cargo check -p dfdl-schema --no-default-features` | **Passed** |
| Workspace Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | **Passed (0 warnings)** |
| Workspace Unit &crate Tests | `cargo test --workspace --exclude dfdl-tests` | **All passed** (`dfdl-core`: **364** unit + **4** doc-tests; `dfdl-schema`: **139**; `dfdl-benchmark`: **16**; `dfdl-dump`: **10** (2 ignored); `dfdl-example`: **6+7+29+9**; `dfdl-jit`: **13+1+2**; `dfdl-layers`: **7**; `dfdl-payload-generator`: **20**; `dfdl-regex`: **18**; `dfdl-xml`: **9**) |
| `dfdl-tests` Full Integration | `cargo test --release -p dfdl-tests --lib` | **185 passed, 0 failed, 2 ignored** (includes `PCAP`, `mil-std-2045`, `envelope-payload`, `PNG`, `JPEG`, `BMP`, `conformance_clusters`, `tdml_features`) |
| Official Apache Daffodil TDML Suite | `TDML_DEBUG=1 cargo test --release -p dfdl-tests --lib -- test_apache_daffodil_official_tdml_suite --nocapture` | **188 suites (4,687 cases): 4,629 passed (98.8%), 58 `xfailed` (1.2%), 0 failed (0.0%)** |
| Graft Context Graph | `graft build` | **Passed** (`4,248 nodes, 6,478 edges, 262 cards`) |
