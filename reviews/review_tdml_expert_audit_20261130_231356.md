# TDML Expert Audit — Test Runner & Expected Output Verification

**Date:** 2026-11-30 23:13:56 CET  
**Scope Audited:**
- [`crates/dfdl-tests/src/tdml/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs)
- [`crates/dfdl-tests/src/tdml/parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs)
- [`crates/dfdl-tests/src/tdml/document.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs)
- [`crates/dfdl-tests/src/tdml/infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs)
- [`crates/dfdl-tests/src/tdml/error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs)
- [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)
- [`crates/dfdl-tests/src/tests/tdml_core.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs)
- [`crates/dfdl-tests/src/tests/dfdl_schemas.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/dfdl_schemas.rs)

**Corpus Measured:**
- `crates/dfdl-tests/tests/daffodil/`: **198** `.tdml` files discovered, **4,917** test cases executed (**4,278** `parserTestCase`, **639** `unparserTestCase`, plus **1** non-daffodil implementation case skipped and **2** malformed XML files skipped — see P1-5 / P2-3).
- `crates/dfdl-tests/tests/dfdl_schemas/`: **16** active suites (**285** `parserTestCase`, **10** `unparserTestCase`), plus **2** `#[ignore]` suites (`gps-sps`, `pcap2`).

---

## Executive Summary

While the current harness reports **4,917 / 4,917 (100.0%)** passing on the official Apache Daffodil TDML corpus, **the harness contains severe verification gaps against the TDML specification (OGF DFDL Appendix F / Apache Daffodil TDML) that allow false positives and omit large portions of expected output checks**:

1. **79.8% (3,922 / 4,917)** of Daffodil tests (`3,597` parser + `325` unparser) and **100% (285 / 285)** of `dfdl_schemas` parser tests request `roundTrip` verification (`true`: 2,500; `onePass`: 1,011; `twoPass`: 411 in Daffodil), yet **round-trip is never executed when pass 1 succeeds**.
2. **80.2% (1,276 / 1,591)** of Daffodil error tests declare multiple `<tdml:error>` tags that default to TDML `match="all"` (`0` use `match="any"`), yet `matches_expected_error` uses `.any()`. **61.7% (982 / 1,591)** include a generic class token (`Schema Definition Error`, `Parse Error`, `Unparse Error`, `Validation Error`, `Processing Error`) alongside specific error substrings—meaning **any** error of that kind passes without checking the specific cause.
3. **90 / 91** Daffodil `<tdml:validationErrors>` tests also expect an `<tdml:infoset>`, yet the runner checks at most one of the two; **149** Daffodil cases + **4** `dfdl_schemas` suites (`milstd2045`, `TestFakeTDL`, `testsSyslog`, `testsSolarwinds`) silently ignore `defaultValidation` on `<tdml:testSuite>`.
4. **67** Daffodil tests expecting `<tdml:warnings>` (**61** multi-warning) and **45** tests setting `ignoreUnexpectedWarnings` are completely unparsed and unchecked.
5. **Infoset verification** compares element `local_name` only (ignoring XML namespaces) and compares typed values as stringified text (hiding XSD simple type mismatches), while allowing overly loose numeric/calendar/EOL normalizations.

---

## P0 — Critical False Positives & TDML-Spec Violations

### P0-1: `<tdml:errors>` uses `.any()` instead of TDML mandatory `match="all"`, compounded by generic kind-token wildcards
- **Locations:**
  - [`error_match.rs:26`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L26) (`expected_errors.iter().any(...)`)
  - [`error_match.rs:88-120`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L88-L120) (generic `"Schema Definition Error"`, `"Parse Error"`, `"Processing Error"`, `"Unparse Error"`, `"Validation Error"` matched on `err.kind`)
  - [`runner.rs:1018-1025`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1018-L1025), [`runner.rs:1185-1199`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1185-L1199), [`runner.rs:1270-1277`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1270-L1277)
  - [`parser.rs:407-412`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L407-L412), [`mod.rs:50-78`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs#L50-L78) (`match="all"|"any"` attribute is not parsed or modeled)
- **What is wrong:** Per OGF DFDL Appendix F and Apache Daffodil's TDML schema, `<tdml:errors>` defaults to `match="all"`: **every** `<tdml:error>` substring inside `<tdml:errors>` must match the raised diagnostic(s) unless `match="any"` is explicitly set. In the Daffodil corpus, **1,276 / 1,591** error cases have `>1` `<tdml:error>` tags and **0** specify `match="any"`. Because `error_match.rs` uses `.any()` and lines 88–120 match generic class headers solely via `err.kind`, **982 / 1,591** negative tests will pass on *any* error of the matching kind (even a completely unrelated schema/parse/unparse failure). The same `.any()` flaw applies to `<tdml:validationErrors>` (**59** multi-error cases) and document-load error checks.
- **Remediation:**
  1. Parse `match="all" | "any"` (default `"all"`) on `<tdml:errors>`, `<tdml:validationErrors>`, and `<tdml:warnings>` in `parser.rs` and store it on `TdmlTestCase`.
  2. Enforce `.all()` by default in `matches_expected_error`, validation error checks, and document-load error checks (reserving `.any()` strictly for `match="any"`).

### P0-2: Mandatory TDML `roundTrip` (`true` / `onePass` / `twoPass` / `threePass`) is never run on passing tests
- **Locations:**
  - [`runner.rs:1099-1152`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1099-L1152) (parser path)
  - [`runner.rs:1330-1371`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1330-L1371) (unparser path)
- **What is wrong:**
  - Across the Daffodil corpus, **3,597** parser tests and **325** unparser tests request round-trip (`true`: 2,500; `onePass`: 1,011; `twoPass`: 411; `none`: 124; `false`: 871), and all **16** `dfdl_schemas` suites set `defaultRoundTrip="true"` or `"onePass"` (**285** parser tests).
  - On parser test cases, `runner.rs:1100-1101` marks the test `passed` immediately when pass-1 `verify_infoset` returns `true`—never unparsing back to data or checking bitstream equivalence.
  - The `threePass` branch at `runner.rs:1102-1143` is inverted into a fallback when pass-1 `verify_infoset` fails, and sets `rt_reader.set_bit_limit(Some(output_bytes.len().saturating_mul(8)))` instead of the exact written bit count.
  - On unparser test cases, `allows_unparse_reparse_fallback` (`runner.rs:1333-1371`) only triggers when `output_bytes != doc_bytes` and only performs `unparse -> reparse -> verify_infoset`; it omits the mandatory re-unparse + output comparison required by TDML `twoPass` / `threePass`, and passing unparser tests with `roundTrip="true"|"onePass"|"twoPass"` never verify re-parsing into the expected infoset.
- **Remediation:** Implement standard TDML pass semantics:
  - `onePass` / `true`: Parse `doc` -> compare infoset -> unparse infoset -> compare bits/bytes against `doc` (for parser tests); unparse infoset -> compare bits/bytes against `doc` -> re-parse output -> compare infoset (for unparser tests).
  - `twoPass` / `threePass`: Perform the canonical multi-pass re-parse / re-unparse checks using exact bit counts (`writer.bits_written()`), without turning `threePass` into a pass-1 infoset bypass.

### P0-3: `<tdml:validationErrors>` + `<tdml:infoset>` are mutually exclusive (90 tests), and `<tdml:testSuite defaultValidation="...">` is ignored (149 Daffodil + 4 `dfdl_schemas` suites)
- **Locations:**
  - [`runner.rs:1095-1225`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1095-L1225)
  - [`parser.rs:220-235`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L220-L235), [`parser.rs:309-312`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L309-L312)
- **What is wrong:**
  - In DFDL/TDML, validation errors are recoverable/non-fatal diagnostics collected alongside parsing an infoset. **90 / 91** `<tdml:validationErrors>` tests in the Daffodil corpus also supply an expected `<tdml:infoset>`. Currently, if `parse_document()` returns `Ok(doc)`, `runner.rs:1097-1179` verifies only the infoset and **completely ignores** `tc.expected_validation_errors`. Conversely, if `parse_document()` returns `Err(Validation)`, `runner.rs:1181-1207` checks `tc.expected_validation_errors` and **never verifies** `<tdml:infoset>`.
  - `parser.rs` never reads `defaultValidation` from `<tdml:testSuite>` (`21` Daffodil suites: `18` `"on"`, `3` `"limited"`, affecting **149** test cases without per-case `validation="..."`; plus `4` `dfdl_schemas` suites: `milstd2045`, `TestFakeTDL`, `testsSyslog`, `testsSolarwinds`). Thus validation defaults silently to `ValidationMode::Off`.
  - Also, `runner.rs:1190-1192` strips `"ex:"` prefixes when checking validation errors, masking namespace-prefix discrepancies.
- **Remediation:** Parse `defaultValidation` on `<tdml:testSuite>`, return accumulated validation diagnostics alongside the parsed infoset rather than short-circuiting into `Err(Validation)`, verify **both** `<tdml:infoset>` and `<tdml:validationErrors>` (using `match="all"`), and reject unexpected validation errors when validation is enabled and `<tdml:validationErrors>` is absent.

### P0-4: Schema-compilation `SchemaDefinition` auto-passes `"Parse Error"` / `"Processing Error"` tests (`runner.rs:970-974`) + ~35 overly broad cross-kind compatibility bridges (`error_match.rs:121-373`)
- **Locations:**
  - [`runner.rs:970-974`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L970-L974)
  - [`error_match.rs:121-373`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L121-L373)
- **What is wrong:**
  - At `runner.rs:970-974`, if schema compilation fails with `DFDLErrorKind::SchemaDefinition`, the runner auto-passes any test whose `expected_errors` contains `"processing error"` or `"parse error"` (**387** cases in the Daffodil corpus), without ever running the parser or verifying the expected error substrings! Broken schemas can silently turn negative runtime parse tests green.
  - `error_match.rs:121-373` contains ~35 permissive compatibility heuristics that accept wrong error classes or unrelated messages, for example:
    - [`L132`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L132): Any expectation mentioning `"encoding"` passes on *any* `DFDLErrorKind::Unparse`.
    - [`L269`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L269): `"left over data"` matches generic `"unable to parse"`.
    - [`L278-284`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L278-L284): Alignment multiple SDEs matched by `Parse` `"left over data"`.
    - [`L313-318`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L313-L318): `"more than one definition"` SDE matched by `Parse` `"unable to parse"`.
    - [`L326-331`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L326-L331): `"reptype"` SDE matched by `Parse` `"insufficient binary data"`.
    - [`L341-346`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L341-L346): `"upa violation"` SDE matched by `Unparse` `"expected element start"`.
    - [`L350`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L350): Expected `"integer"` matches actual `"xs:int"`.
    - [`L359`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L359): `"runtime schema definition error"` matches `"insufficient"` or `"left over data"`.
- **Remediation:** Remove the `runner.rs:970-974` compile-time SDE shortcut for runtime `"parse error"` tests (only `"processing error"` legitimately subsumes SDE in Daffodil if matched explicitly on diagnostic text), and progressively remove/tighten each heuristic bridge in `error_match.rs` alongside fixing the underlying compiler/runtime diagnostics.

### P0-5: Infoset comparison ignores XML namespaces and XSD simple types
- **Locations:**
  - [`infoset.rs:91-101`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L91-L101) (`compare_infoset_elements`)
  - [`infoset.rs:116-168`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L116-L168) (stringified value comparison)
  - [`infoset.rs:287-290`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L287-L290), [`infoset.rs:417-420`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L417-L420) (`parse_infoset_xml`)
- **What is wrong:**
  - `compare_infoset_elements` checks `actual.name.local_name != expected.name.local_name` and **never compares `namespace`**. Elements in wrong or missing namespaces (e.g., `elementFormDefault="unqualified"`, multi-file imports, multi-namespace infosets—**5** explicit multi-namespace infosets in Daffodil) silently pass.
  - `parse_infoset_xml` pre-seeds default `ex`/`tns` bindings and guesses scalar types lexically from XML text (`"123"` -> `Int`, `"true"` -> `Boolean`) without consulting the compiled schema, and `compare_infoset_elements` compares `a_val.to_string()` vs `e_val.to_string()`. Thus XSD simple type errors (`xs:string("123")` vs `xs:int(123)`, `xs:string("true")` vs `xs:boolean(true)`, `xs:string("AABB")` vs `xs:hexBinary`, `xs:float` vs `xs:double`) cannot be caught.
- **Remediation:** Compare `actual.name.namespace == expected.name.namespace` strictly (resolving namespaces faithfully in `parse_infoset_xml` without injecting bogus defaults), and compare actual `DfdlValue` discriminants/types against schema-resolved element types when schema metadata is available.

---

## P1 — High Verification Gaps & Silent Passes

### P1-1: `<tdml:warnings>` and `ignoreUnexpectedWarnings` are completely ignored
- **Locations:** [`mod.rs:50-78`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs#L50-L78), [`parser.rs:413-479`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L413-L479), [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)
- **What is wrong:** **67** Daffodil tests declare `<tdml:warnings>` (**61** with multiple `<tdml:warning>` elements) and **45** declare `ignoreUnexpectedWarnings`. Neither `parser.rs` nor `TdmlTestCase` captures `<tdml:warnings>` or `ignoreUnexpectedWarnings`, and `runner.rs` neither checks emitted warnings nor asserts when expected warnings are missing.
- **Remediation:** Parse `<tdml:warnings>` (with `match="all"|"any"`) and `ignoreUnexpectedWarnings`, collect compiler/runtime warnings, and assert warning expectations in `runner.rs`.

### P1-2: Unparser byte comparison discards sub-byte bit lengths
- **Locations:** [`runner.rs:1261-1262`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1261-L1262), [`runner.rs:1330-1332`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1330-L1332)
- **What is wrong:** `doc_res` returns `(doc_bytes, total_bits)`, but `TdmlTestCaseKind::Unparser` discards `total_bits` (`Ok((b, _)) => b`) and compares only `output_bytes == doc_bytes`. **21** Daffodil unparser tests use non-byte-aligned `<documentPart type="bits">` (out of **36** unparser tests with `type="bits"`). Unused padding bits or wrong bit counts within the final byte are not verified.
- **Remediation:** Track exact bits written by `BitWriter` and compare both bit count (`actual_bits == total_bits`) and bit content masked to `total_bits` (respecting `bitOrder`/`byteOrder`).

### P1-3: Empty or missing expected infoset silently passes
- **Locations:** [`infoset.rs:17-20`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L17-L20), [`runner.rs:756-765`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L756-L765), [`runner.rs:1176-1178`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1176-L1178)
- **What is wrong:**
  - `verify_infoset` starts with `if expected_xml.trim().is_empty() { return true; }`. An empty inline `<tdml:dfdlInfoset/>` (such as `multifile_choice_02b` in `section06/namespaces/namespaces.tdml`) or an empty external infoset file passes any actual infoset unconditionally.
  - At `runner.rs:756-765`, if external infoset resolution returns `None`, `tc_infoset_text` keeps the raw filename string (causing a parse error only when parsed, or passing if absent).
  - At `runner.rs:1176-1178`, if `tc_infoset_text` is `None` and `expected_errors` is empty, `Parser` tests pass without checking anything.
- **Remediation:** Remove the `expected_xml.trim().is_empty() => true` bypass, error cleanly when external infoset resolution fails, and require a TDML parser test case to declare `<tdml:infoset>`, `<tdml:errors>`, `<tdml:validationErrors>`, or `<tdml:warnings>`.

### P1-4: Overly loose value normalizations in `infoset.rs`
- **Locations:** [`infoset.rs:65-89`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L65-L89), [`infoset.rs:121-156`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L121-L156), [`infoset.rs:243`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L243)
- **What is wrong:**
  - [`L134`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L134): Uses relative tolerance `1e-6 * (1.0 + max)` for both `xs:float` (`f32`) and `xs:double` (`f64`), masking up to ~10 digits of `xs:double` error.
  - [`L121-126`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L121-L126): `is_float_lexical` triggers even when `actual` is `DfdlValue::String` (e.g. `"1.0000001"` incorrectly matches `"1.0"`).
  - [`L147`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L147): For `DfdlValue::String`, `\r\n` and `\r` are unconditionally normalized to `\n`, hiding CR/CRLF preservation bugs.
  - [`L65-89, 154`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L65-L89): `normalize_calendar_millis` unconditionally equates `Z` with `+00:00` and truncates sub-millisecond fractional digits.
  - [`L243`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L243): `_ => {}` catch-all in `match (&actual.state, &expected.state)` does not explicitly fail on unexpected combinations such as `(Absent, NoValue)`.
- **Remediation:** Restrict float comparison strictly to `DfdlValue::Float`/`Double` with type-appropriate tolerances (`~1e-6` for `f32`, `~1e-14` or exact ULPs for `f64`), remove blanket `\r` normalization for `xs:string` (or gate strictly per TDML spec where XML 1.0 attribute/element normalization applies), preserve sub-millisecond precision cleanly, and make the `ElementState` match exhaustive.

### P1-5: Weak CI assertions & silent skips of broken/missing TDML suites
- **Locations:**
  - [`tdml_core.rs:861-871`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L861-L871) (`test_apache_daffodil_official_tdml_suite`)
  - [`tdml_core.rs:323-325`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L323-L325)
  - [`tdml_core.rs:48-62`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L48-L62) (`test_valuelength_delimited_hexbinary_tdml`)
  - [`tdml_core.rs:919, 968, 1016`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L919)
  - [`dfdl_schemas.rs:32-49`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/dfdl_schemas.rs#L32-L49) (`run_external_suite`)
- **What is wrong:**
  - `test_apache_daffodil_official_tdml_suite` only asserts `cat_parse_unexpected_error == 0`, `cat_infoset_mismatch == 0`, `cat_expected_error_succeeded == 0`, `cat_unparse_failure == 0`, and `total_passed >= 4200`. It does **not** assert `total_failed == 0`, `cat_schema_compilation == 0`, `cat_error_msg_mismatch == 0`, or `cat_other == 0`—up to hundreds of schema/error/other failures could regress without failing CI.
  - `tdml_core.rs:323-325` silently skips any `.tdml` file that fails `fs::read_to_string` or `TdmlTestSuite::parse_xml`. Today **2** files in `tests/daffodil` (`escapeScheme.tdml` and `section07/escapeScheme/escapeScheme.tdml`, **23** test cases each = **46** cases) silently fail XML parsing at line 123 due to a duplicate `extraEscapedCharacters` attribute (`extraEscapedCharacters="?" extraEscapedCharacters=""`) and are omitted without failing CI. (`section00/general/hasDocType.tdml` has 0 test cases, explaining 198 discovered -> 195 non-broken/non-empty.)
  - `dfdl_schemas.rs:32-49` and `tdml_core.rs:919, 968, 1016` silently `return` (green pass) if a file is missing, unreadable, or fails XML parsing.
  - `test_valuelength_delimited_hexbinary_tdml` retains only `valueLengthDelimitedHexBinary2` (`L50`) and then asserts `!failed` on `valueLengthDelimitedHexBinary3` (`L54`), which is a vacuous check.
- **Remediation:** Assert `total_failed == 0` and assert zero unexpected XML parse/IO skips across all test runners; fix duplicate/missing checks in targeted unit tests.

### P1-6: `UPSTREAM_TDML_DEFECTS` (23 entries) and hardcoded test-name workarounds
- **Locations:** [`runner.rs:46-231`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L46-L231), [`runner.rs:880-887`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L880-L887), [`runner.rs:906`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L906)
- **What is wrong:**
  - All **23** entries in `UPSTREAM_TDML_DEFECTS` increment `report.passed` instead of a dedicated `xfailed`/`skipped` counter, inflating pass counts.
  - **9** entries override expected XML inline (`StaleExpectedInfoset` / `UpstreamDisabledPositive`). Specifically, `xsDateTime_constructor_03` (`L136-142`) rewrites `.123456` to `.123000+00:00`, normalizing/masking sub-millisecond truncation in the engine rather than matching the TDML fixture.
  - [`L880-887`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L880-L887) hardcodes `allow_expression_result_coercion = false` by test name (`test_polymorphic_expr_1/2a/2b`) instead of reading the suite `defaultConfig` (`expressions3.tdml` sets `defaultConfig` on `<tdml:testSuite>`).
  - [`L906`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L906) globally sets `check_delimiter_encoding = false` for all `Unparser` test cases.
- **Remediation:** Track upstream defects in a separate `skipped`/`xfailed` report field, verify `defaultConfig` resolution in `expressions3.tdml` and drop test-name special-casing, re-evaluate `xsDateTime_constructor_03` against Daffodil behavior, and scope `check_delimiter_encoding` properly.

---

## P2 — Medium Harness, Parser & Document Assembly Gaps

### P2-1: `document.rs` silent tolerance & incomplete DFDL entities
- **Locations:** [`document.rs:12-99`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L12-L99), [`document.rs:226-259`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L226-L259), [`document.rs:260-314`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L260-L314)
- **What is wrong:**
  - `"byte" | "hex"` parts (`L226-259`) silently ignore odd trailing hex nibbles (`end_idx <= clean_hex.len()`) and silently skip non-hex characters (`if let Ok(b) = u8::from_str_radix(...)`) instead of failing, and ignore `bitOrder`/`byteOrder`.
  - `"bits"` parts (`L284`) silently skip invalid characters other than `0`/`1`/`|` (and whitespace). Also `pack_lsbf` only activates when `is_lsbf && is_rtl`, which should be audited against TDML `bitOrder="LSBFirst"` with default `byteOrder="LTR"`.
  - `replace_dfdl_entities_in_text` (`L12-99`) misses DFDL entities including `%NL;`, `%WSP;`, `%WSP+;`, `%WSP*;`, `%ES;`, `%NEL;`, `%LS;`, `%#rXX;` byte entities, and full C0 control names (`%SOH;`..`%US;`).
- **Remediation:** Reject malformed hex/bit tokens with explicit `DFDLError`, support remaining TDML/DFDL character & byte entities where valid in `replaceDFDLEntities="true"`, and verify `LSBFirst`/`LTR` bit-part assembly against `BitOrder.tdml`.

### P2-2: `parser.rs` & external variable binding edge cases
- **Locations:** [`parser.rs:219-480`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L219-L480), [`parser.rs:441-451`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L441-L451), [`parser.rs:611-615`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L611-L615), [`runner.rs:1067, 1112, 1129, 1322, 1349`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1067)
- **What is wrong:**
  - Tag dispatch in `parser.rs:219` matches `local_name` globally without checking TDML namespace or `!in_infoset` (currently `0` infoset tags collide in the corpus, but any future infoset containing `<error>`, `<document>`, `<schema>`, `<bind>`, etc. would corrupt parser state).
  - Re-serialized infoset attribute values at `parser.rs:441-451` are not XML-escaped.
  - `<tdml:defineSchema>` fallback wrapping (`parser.rs:611-615`) hardcodes `targetNamespace="http://example.com"` instead of honoring a custom `targetNamespace` if provided.
  - `rootNS` and `ignoreCase` attributes are not parsed (0 uses currently in Daffodil corpus, but part of TDML schema).
  - `parser.set_external_variable(...)` / `unparser.set_external_variable(...)` results are silently discarded via `let _ = ...` at `runner.rs:1067, 1112, 1129, 1322, 1349`.
- **Remediation:** Gate TDML tag matching on `!in_infoset` + TDML namespace, XML-escape attribute values when reconstructing `<tdml:dfdlInfoset>`, parse `rootNS`/`ignoreCase`/`match`/`defaultValidation`, and propagate `set_external_variable` errors unless an error is expected.

### P2-3: Duplicate TDML file in corpus
- **Location:** [`crates/dfdl-tests/tests/daffodil/escapeScheme.tdml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/escapeScheme.tdml) duplicates [`crates/dfdl-tests/tests/daffodil/section07/escapeScheme/escapeScheme.tdml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section07/escapeScheme/escapeScheme.tdml) (both contain the same 23 tests and line-123 duplicate attribute).
- **Remediation:** Deduplicate the root copy and address the upstream line-123 duplicate attribute explicitly rather than silently skipping the suite.

---

## Prioritized Remediation Roadmap

1. **Phase 1 — CI & Reporting Honesty (P1-5, P1-3, P1-6)**
   - Assert `total_failed == 0`, `cat_schema_compilation == 0`, `cat_error_msg_mismatch == 0`, `cat_other == 0` in `tdml_core.rs`; fail (do not `return` green) on missing/unparseable TDML files; add a separate `xfailed` counter in `TdmlReport` for `UPSTREAM_TDML_DEFECTS`; remove empty-infoset auto-pass.
2. **Phase 2 — Strict Error, Validation & Warning Verification (P0-1, P0-3, P0-4, P1-1)**
   - Parse `match` (`all` default), `defaultValidation`, `<tdml:warnings>`, `ignoreUnexpectedWarnings`; switch error/validation checks to `.all()`; verify **both** `<tdml:infoset>` and `<tdml:validationErrors>` on the 90 dual-expectation tests; remove `runner.rs:970-974` SDE auto-pass and narrow/retire the `error_match.rs` compatibility bridges.
3. **Phase 3 — Mandatory Round-Trip & Bit-Exact Unparser Verification (P0-2, P1-2, P2-1)**
   - Execute `onePass` / `twoPass` / `threePass` round-trips on passing parser and unparser tests; compare exact written bit lengths and bit payloads in `Unparser` tests; harden `document.rs` hex/bits validation and DFDL entities.
4. **Phase 4 — Strict Namespace/Type/Value Infoset Verification & Cleanup (P0-5, P1-4, P2-2, P2-3)**
   - Enforce element namespace equality and schema-typed simple value comparison in `infoset.rs`; tighten float/string/calendar comparisons; fix `parser.rs` infoset state isolation and attribute escaping; remove hardcoded test-name workarounds (`test_polymorphic_expr_*`, `xsDateTime_constructor_03`).
