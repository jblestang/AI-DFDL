# Multi-Domain Review: Wave 2 DFDL v1.0, XPath 2.0, Backtracking, Unparser & Scoping Conformance

**Timestamp:** `20261201_223824`  
**Audit Baseline:** [`reviews/review_5_domain_expert_audit_20261201_215300.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_5_domain_expert_audit_20261201_215300.md)  
**Scope:** Wave 2 fixes across `dfdl-core`, `dfdl-schema`, and `dfdl-tests` (`dfdl-jit` untouched).

---

## 1. DFDL v1.0 & XPath 2.0 Expert Review

1. **Statement Evaluation Order (§9.5.1 / §9.5.2):**
   - Swapped `dfdl:discriminator` ahead of `dfdl:assert` across all 7 parser evaluation sites in [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs) and [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs).
   - Preserved §9.5.2 failed-sequence expression discrimination in [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1136-L1157) so partial-infoset discriminators (`discrimExpression_04`, `discrimExpression_07`) still resolve their enclosing PoU before failing.
2. **Document Final Terminator at EOF (§12.3.2):**
   - Added [`BitReader::is_document_eof`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs) and removed the `enclosing_complex_elements.is_empty()` bypass in [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs) and [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs). Missing trailing `%NL;` under `documentFinalTerminatorCanBeMissing="no"` is now properly rejected (`DelimitedTests.tdml::NumSeq_10` re-classified accordingly).
3. **Lexical Scoping & Hierarchy Validation (§8.1):**
   - Unified all 13 non-inheritable local properties (`Length`, `LengthKind`, `LengthUnits`, `AlignmentUnits`, `OccursCountKind`, `FillByte`, `PrefixLengthType`, `PrefixIncludesPrefixLength`, `Representation`, `LeadingSkip`, `TrailingSkip`, `OccursCount`, `Layer`) between [`PropertyKey::is_inheritable`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs#L408-L446) and [`PropertyStore::merge_parent`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/store.rs#L381).
   - Replaced parent `effective_props` leakage in lowering with [`lexical_child_parent_props`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L186-L212) while keeping structural `is_hidden`, `hiddenGroupRef`, `parseUnparsePolicy`, namespaces, and enclosing separator metadata intact.
   - Added [`SchemaCompiler::resolve_member_occurs_count_kind`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L960-L999) so sequence member `occursCountKind` still resolves lexical `<dfdl:format>` / `dfdl:ref` rules without inheriting parent component local attributes.
   - **Follow-up observation:** `PropertyScope` in [`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs) still contains other `get_property_key` calls (e.g., `SeparatorSuppressionPolicy`, which remains inheritable in `is_inheritable()`). Any future move of a property out of `is_inheritable()` should similarly audit direct `<dfdl:format>` vs element-parent lookup sites.
4. **XPath 2.0 Numeric Arithmetic (F&O §6.2.4):**
   - [`operators.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs) now preserves `UnsignedLong` precision above `i64::MAX`, uses `#![no_std]` `ExactDecimal` (`i128` mantissa + `u32` scale, up to 38 digits, half-even division) for `xs:decimal`, and returns `DfdlValue::Decimal` for `integer div integer`.
   - Added [`parse_non_neg_integral_decimal`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L569-L591) across all 5 `occursCount` and `length` expression/fast-path integer extraction sites ([`parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L163-L234), [`checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L804-L889), [`unparser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs#L141-L143)) so integer `div` expressions (e.g. PNG `PLTE`'s `{ ../../Length div 3 }`) cleanly coerce integral `Decimal` values to `usize`.

---

## 2. Rust & `#![no_std]` Engineering Review

- Both `dfdl-core` and `dfdl-schema` remain strictly `#![no_std]` with `alloc` (`ExactDecimal`, `parse_non_neg_integral_decimal`, `is_suspendable_ovc_error`, and `lexical_child_parent_props` use zero `std` items).
- Workspace clippy with `-D warnings` (enforcing `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects` on library crates) passes cleanly across all targets.
- `Checkpoint` in [`traits.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/traits.rs) cleanly carries `bit_order: BitOrder` as a `Copy` field (`BitReader` and `BitWriter` save and restore it without allocations), and `BitWriter::is_byte_aligned` checks bit position modulo 8 directly.

---

## 3. Compiler & Namespace Resolution Review

- Removed case-insensitive (`eq_ignore_ascii_case`) and cross-namespace root/type/ref fallbacks in [`lower/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs), [`xsd_ast.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs), [`type_resolution.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs), and [`complex_type.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs).
- Fixed [`QName::parse("{}")`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs) (`{}local`) so empty Clark braces normalize to `namespace: None`.
- **Note for future hardening:** When `xs:element/@ref` targets a missing QName (e.g. an unresolvable namespace prefix), [`type_resolution.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L40-L85) no longer cross-binds to a local element in another namespace, though missing `@ref` resolution itself still relies on upstream/element checks rather than an immediate SDE if the element lacks an explicit type. Left untouched intentionally to avoid breaking existing synthetic schemas in downstream crates.

---

## 4. Performance & Backtracking/Unparser Replay Review

- [`resolve_and_splice_suspensions`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1153-L1304) only replays downstream sequence members when `actual_ovc_bits != assumed_ovc_bits`, keeping exact-width binary/fixed OVCs on the zero-replay splicing fast path while guaranteeing exact alignment padding and MTA boundaries for variable-width text OVCs.
- `parse_non_neg_integral_decimal` inspects bytes directly without intermediate `String` or `ExactDecimal` allocations.
- Choice/sequence speculative backtracking truncates `warnings`, `validation_errors`, `in_scope_delimiters`, `in_scope_terminators`, variable map checkpoints, and pops `pou_stack` on fatal errors.

---

## 5. Safety & Error-Masking Review

- [`is_suspendable_ovc_error`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L20-L33) restricts unparser suspension strictly to unresolved dependency errors (`"does not exist"`, `"does not have a value"`, `"has no value"`, `"Value length unknown"`, `"Content length unknown"`, `"not yet unparsed"`, `"circular dependency"`).
- Fatal expression errors (`fn:error()`, rounding/domain errors) and representation overflows (`OVCTooLargeForElem` / data-too-long) surface immediately without being masked as suspension deadlocks, and unresolvable circular dependencies preserve the underlying `last_err` message.
- **Residual note:** `is_suspendable_ovc_error` matches error message substrings rather than a structured `UnresolvedDependency` error variant on `DFDLErrorKind`; future refactoring to a dedicated error variant or metadata flag would eliminate string coupling.

---

## 6. Post-Final-Edit Verification Summary

| Check | Outcome |
| :--- | :--- |
| `cargo check -p dfdl-core --no-default-features` | **PASS** |
| `cargo check -p dfdl-schema --no-default-features` | **PASS** |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| `cargo test --workspace --exclude dfdl-tests` | **PASS** (`dfdl-core`: 357 + 4 doc-tests, `dfdl-schema`: 137, `dfdl-benchmark`: 16, `dfdl-xml`: 9, `dfdl-layers`: 7, `dfdl-regex`: 18, `dfdl-jit`: 13, `dfdl-dump`: 10, `dfdl-example`: 6 + 45 integration tests, `dfdl-payload-generator`: 20 integration tests; 0 failed) |
| `cargo test --release -p dfdl-tests --lib` | **PASS** (`185 passed; 0 failed; 2 ignored`, including `test_dfdlschema_png`, `test_dfdlschema_jpeg`, `test_dfdlschema_pcap`, and all `conformance_clusters`) |
| `TDML_DEBUG=1 cargo test --release -p dfdl-tests --lib -- test_apache_daffodil_official_tdml_suite --nocapture` | **PASS** (**4,630 passed**, **57 `xfailed`**, **0 failed** across 4,687 test cases in 188 executed suites; 2 known malformed skipped) |
| `graft build` | **PASS** (4,230 nodes, 6,405 edges, 262 files indexed) |
