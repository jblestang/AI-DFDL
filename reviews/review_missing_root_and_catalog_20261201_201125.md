# Multi-Domain Review: Missing Explicit Root `SchemaDefinition` Error & TDML Catalog Rationales

**Timestamp:** `2026-12-01T20:11:25+01:00`  
**Scope:**
- [`crates/dfdl-schema/src/compiler/lower/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L241-L350)
- [`crates/dfdl-schema/src/compiler/tests/elements_and_validation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/elements_and_validation.rs#L1405-L1456)
- [`crates/dfdl-payload-generator/tests/test_payload_generator.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/tests/test_payload_generator.rs#L25)
- [`crates/dfdl-payload-generator/examples/run_generator_tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/examples/run_generator_tests.rs#L18)
- [`crates/dfdl-payload-generator/src/main.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/main.rs#L36)
- [`crates/dfdl-payload-generator/README.md`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/README.md#L235)
- [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L157-L164)
- [`crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md)

---

## 1. DFDL / XSD Schema Compilation Domain Review

- **Removed Silent Root Fallback:** Previously, [`SchemaCompiler::lower_schema_to_ir_with_builder`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L242-L281) ended its `if let Some(r_name) = target_root` chain with `.or_else(|| schema.top_level_elements.first())`. That violated DFDL/TDML root selection semantics by silently compiling an unrelated first element whenever a caller or TDML test requested a missing root.
- **Targeted Diagnostic:** Removing `.or_else(|| schema.top_level_elements.first())` and adding the `!schema.top_level_elements.is_empty()` guard at [`lower/mod.rs:331-337`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L331-L337) returns:
  `Schema Definition Error: No global element found matching root '<r_name>'` (`DFDLErrorKind::SchemaDefinition`).
  When `target_root` is `None`, default resolution (`main_ns` match, then `first()`) is preserved. When `top_level_elements` is empty, the existing `"No top-level element found in XSD schema"` diagnostics remain intact.
- **Hidden Bugs Uncovered Immediately by Removing the Fallback:**
  1. **Workspace Caller Bug (`dfdl-payload-generator`):** 18 integration tests in [`test_payload_generator.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/tests/test_payload_generator.rs) and 18 example calls in [`run_generator_tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/examples/run_generator_tests.rs) invoked `compile_control_schema(Some("SimpleControlPayload"))`, whereas [`stanag5602_control.dfdl.xsd`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/schemas/stanag5602_control.dfdl.xsd#L47-L56) declares global element `SimpleTerminalStatus` (`SimpleControlPayloadType` is a `complexType`). Those calls had only worked via fallback to `top_level_elements[0]` (`SimpleTerminalStatus`). Updated all 36 calls plus `--root` CLI help/docs to `SimpleTerminalStatus`.
  2. **False-Positive Daffodil TDML Test (`textNumberPattern_negativeIgnored01b`):** [`TextNumberProps.tdml:480`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L480) requests `root="tnp04b"`, which does not exist anywhere in schema `textNumberPattern` (`tnp01..tnp19`). Previously it fell back to `tnp01` (`xs:int`), which happened to fail with `Parse Error`, masking the missing root as a false pass. It is now properly rejected at compile time and cataloged as `UpstreamDefectKind::MissingRootElement`.

## 2. TDML Compliance & Catalog Accuracy Review

- **Compile-Time `MissingRootElement` Matching:** [`runner.rs:1647-1663`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1647-L1663) now checks `UpstreamDefectKind::MissingRootElement` in the schema compilation error branch (preserving validation and warning assertions), while the obsolete parse-time check at `L2262` was removed. Both `substringbefore_09` (`root="e_substringbefore8"`) and `textNumberPattern_negativeIgnored01b` (`root="tnp04b"`) require `DFDLErrorKind::SchemaDefinition` and exact root-name error substrings.
- **Rationale Tightening (`comparison_operators_46a` & `NumSeq_10`):**
  - `comparison_operators_46a` (`runner.rs:157-164`, `UPSTREAM_TDML_DEFECTS.md:96`): Clarified that `e35` (`comparison_operators_46`) sets `dfdl:calendarTimeZone="UTC"` on `dateTime1`, whereas `e35a` omits `calendarTimeZone` so `dateTime1` is zoneless (`2000-01-01T12:00:00`) vs zoned `1999-12-31T23:00:00+00:00` — indeterminate per XSD 1.0 §3.2.7.4 and `false` under XPath 2.0 §10.4.6 UTC implicit timezone.
  - `NumSeq_10` (`runner.rs:469-476`, `UPSTREAM_TDML_DEFECTS.md:145`): Removed the false `documentFinalTerminatorCanBeMissing="yes"` claim and accurately documented that `DelimitedTests.tdml` inherits `documentFinalTerminatorCanBeMissing="no"` from `DFDLGeneralFormatBase.dfdl.xsd`, Pass 1 parses `"1,2,3,4,5,6"` via EOF sequence-terminator tolerance, and unparsing emits `%NL;` per DFDL §12.3.
- **Minor Finding (Non-Blocking):** `main_ns` lookup at `lower/mod.rs:338` after `!schema.top_level_elements.is_empty()` is only reached when a schema genuinely declares zero global elements; existing behavior for empty schemas is unchanged. `dfdl-example`'s `STANAG5602_CONTROL_DFDL_XSD` also retains `SimpleControlPayloadType` as a reusable `complexType` inside `stanag5602_simple.dfdl.xsd`.

## 3. Rust, `#![no_std]`, and Verification Evidence

All checks were run cleanly after the final edit:
- `cargo check -p dfdl-core --no-default-features` -> **0 errors**
- `cargo check -p dfdl-schema --no-default-features` -> **0 errors**
- `cargo clippy --workspace --all-targets -- -D warnings` -> **0 warnings, 0 errors**
- `cargo test --workspace --exclude dfdl-tests` -> **All passed** (0 failures across all crates including `dfdl-schema` [135 passed] and `dfdl-payload-generator` [20 passed])
- `TDML_DEBUG=1 cargo test --release -p dfdl-tests --lib -- tdml --nocapture` -> **66 passed, 0 failed**:
  - `test_apache_daffodil_official_tdml_suite`: **4,631 passed (98.8%), 56 `xfailed` (1.2%), 0 failed** across 4,687 test cases (188 executed suites, 2 known malformed skipped).
- `cargo test --release -p dfdl-tests --lib -- test_apache_daffodil_official_tdml_suite_smoke --nocapture` -> **1 passed** (**6 passed, 1 `xfailed`, 0 failed**).
- `graft build` -> context graph refreshed cleanly (262 files).
