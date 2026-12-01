# Independent TDML Expert Audit Report — Expected Test Output Verification

- **Timestamp:** `2026-12-01 06:43:20`
- **Auditor Perspective:** DFDL v1.0 / TDML Specification & Apache Daffodil Conformance Expert
- **Mode:** Independent Post-Remediation Audit (read-only inspection of current source + quantitative corpus scan; **no source or test code modified**)
- **Baseline Compared Against:** [`reviews/review_tdml_expert_audit_20261130_231356.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_tdml_expert_audit_20261130_231356.md) and Phases 1–4 remediation ([`reviews/review_tdml_remediation_20261201_042730.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_tdml_remediation_20261201_042730.md))
- **Files Audited:**
  - [`crates/dfdl-tests/src/tdml/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs)
  - [`crates/dfdl-tests/src/tdml/parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs)
  - [`crates/dfdl-tests/src/tdml/document.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs)
  - [`crates/dfdl-tests/src/tdml/infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs)
  - [`crates/dfdl-tests/src/tdml/error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs)
  - [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)
  - [`crates/dfdl-tests/src/tdml/tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs)
  - [`crates/dfdl-tests/src/tests/tdml_core.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs)
  - [`crates/dfdl-tests/src/tests/dfdl_schemas.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/dfdl_schemas.rs)
- **Corpus Cross-Checked:** `4,687` Apache Daffodil test cases (`4,067` `parserTestCase`, `620` `unparserTestCase`, `1` skipped `implementations` case, `2` known malformed `.tdml` XML files across `190` files) and `19` `.tdml` files under `crates/dfdl-tests/tests/dfdl_schemas/`.

---

## Executive Verdict

Phases 1–4 eliminated the largest historical blind spots in the TDML harness: `match="all"` default error/warning semantics, mandatory `onePass`/`twoPass`/`threePass` round-trip execution, strict `Absent`/`Nil`/empty/type checks, and `xfailed` separation for 42 of 50 upstream defect entries.

However, a fresh TDML-spec audit shows that **we are still NOT checking all expected test outputs accurately**. Specifically, this audit uncovered **4 P0, 7 P1, and 6 P2 verification gaps**, including:
1. A **live Apache Daffodil runner self-test** (`Validation.tdml::choice_errorNotSuppressed_validationErrorCheck`, explicitly carrying `<tdml:validationErrors><tdml:error>DUMMYERROR</tdml:error></tdml:validationErrors>` alongside `<tdml:errors>`) that exists specifically to assert that a TDML runner fails when expected validation errors are missing — and currently **passes** silently because `<tdml:validationErrors>` and `<tdml:warnings>` are never checked when `<tdml:errors>` is present.
2. **14 negative test cases** whose entire `<tdml:error>` expectation list is bypassed solely because every `<tdml:error>` happens to contain the class prefix `"Schema Definition Error:"` or `"Parse Error:"` (`error_match.rs:154-186`).
3. **100% of the 4,687 Daffodil test cases** run with expected-vs-actual XML namespace checking disabled (`check_namespaces == false`), leaving schema-compiler namespace/form bugs invisible to expected `<tdml:dfdlInfoset>` comparison.
4. A bit-level padding loophole in [`bitstreams_equal`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L619-L655) that allows truncated sub-byte unparser output to match full-byte expected output, plus **8 `UPSTREAM_TDML_DEFECTS` entries** still counted in `report.passed` instead of `report.xfailed`.

---

## 1. Verified Solid (And False Alarms Ruled Out)

The following TDML checks were verified sound against both code and upstream fixtures:

- **`match="all"` vs `match="any"` (`parser.rs`, `error_match.rs`):** Defaults to `TdmlMatchMode::All` for `<tdml:errors>`, `<tdml:validationErrors>`, and `<tdml:warnings>`, covering all `1,218` multi-`<tdml:error>` cases in the Daffodil corpus.
- **Mandatory Round-Trip Execution ([`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1630-L1856)):** Positive parser and unparser tests now unconditionally execute `onePass`, `twoPass`, or `threePass` round-trips (including OVC reparse/unparse) whenever `roundTrip`/`defaultRoundTrip` specifies one, and `RoundTripMode::from_attr(None) => None` aligns with `tdml.xsd` (`defaultRoundTrip="false"` unless specified).
- **Empty Infoset, Missing Expectations, Nil & Absent Rejection ([`infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L38-L461), [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1857-L1862)):** Empty expected XML fails, missing expectation elements fail, `ElementState::Absent` and `xsi:nil` mismatches are rejected, `DfdlValue` simple types are verified against compiled schema types, and numeric vs string/leading-zero/`&#xD;` distinctions are enforced.
- **Confirmed Valid Upstream Fixtures (NOT Bugs):**
  - `document.rs:392` (`type="bits"` non-`0`/`1` char filtering): Intentional for `14` parts in [`BitOrder.tdml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section05/simple_types/BitOrder.tdml) where Apache Daffodil embeds field labels and `X` padding placeholders inside `<documentPart type="bits">` (e.g., `URN X0000000 ...`). Still warrants restricting allowed non-bit documentation tokens carefully if desired, but cannot be naively rejected as an error without handling Daffodil's `BitOrder.tdml` convention.
  - `document.rs:372-406` (`LSBFirst` + `LTR` bit packing): In `Encodings.tdml` (`bits1a`, `bits2a`, `f293u003_01`, `f293u003_02`), single `bits` fragments with `bitOrder="LSBFirst"` pack cleanly into the low bits of the byte and align with [`flush_pending`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L200-L212) skipping left-shift when `pending_is_lsbf == true`.

---

## 2. P0 Findings (Direct False Positives / Unchecked Expected Outputs)

### P0-1: `<tdml:validationErrors>`, `<tdml:warnings>`, and `ignoreUnexpectedWarnings="false"` Are Silently Ignored Whenever `<tdml:errors>` Is Present
- **Locations:**
  - Schema compile error path: [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1437-L1477)
  - Parser error-with-validation path: [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1874-L1896)
  - Parser `<tdml:errors>` path: [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1915-L1970)
  - Unparser `<tdml:errors>` path: [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L2336-L2401)
  - Also missing `check_test_warnings` on schema compilation failure (`L1425-L1478`) and document/infoset error early returns (`L1498-L1514`, `L1981-L1997`, `L2403-L2421`).
- **What Happens:** `check_test_warnings` and `expected_validation_errors` are **only executed inside the `tc.expected_errors.is_empty()` branch** (`L1580-L1872` for parser, `L2054-L2335` for unparser). Any negative test case that specifies `<tdml:errors>` completely skips checking `<tdml:warnings>`, `ignoreUnexpectedWarnings="false"`, and `<tdml:validationErrors>`.
- **Corpus Smoking-Gun Evidence:**
  1. [`Validation.tdml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section02/validation_errors/Validation.tdml): `choice_errorNotSuppressed_validationErrorCheck` is **explicitly a negative self-test for TDML runners** (comment: *"This test demonstrates that the TDML runner should complain when a test is expecting a validation error but none occurs"*). It declares BOTH `<tdml:errors>` and `<tdml:validationErrors><tdml:error>DUMMYERROR</tdml:error></tdml:validationErrors>`. Because `expected_errors` is non-empty, `runner.rs:1915-1970` never checks `expected_validation_errors` and reports the test as **passed**!
  2. **7 test cases** declare BOTH `<tdml:errors>` and `<tdml:warnings>` (expected warnings currently never checked):
     - `section07/property_syntax/PropertySyntax.tdml::dafProperty1`, `dafProperty2`
     - `section14/sequence_groups/SequenceGroupDelimiters.tdml::NumSeq_02`
     - `section15/choice_groups/choice1773.tdml::queryStyle1`
     - `section15/choice_groups/testSharedGroups.tdml::badElement` (`unparserTestCase`)
     - `section23/dfdl_expressions/expressions.tdml::div11`, `div12`
  3. **18 negative test cases** declare `ignoreUnexpectedWarnings="false"` alongside `<tdml:errors>` (including `schema_warning_escalated_to_error`, `overlappingProperties2`, `lengthUnitsBitsForFloat_explicit2/3`, `outOfRangeLengthBinaryInteger10..13`), none of which currently verify absence of unexpected warnings.
- **Required Fix:** Always enforce `check_test_warnings` and `!tc.expected_validation_errors.is_empty()` on error paths (collecting schema warnings, runtime warnings, and validation errors regardless of whether `<tdml:errors>` is populated, and verifying `val_errs` when `parse_res`/`unparse_res` is `Ok` or diagnosing missing validation errors when `Err`). Also ensure `Validation.tdml::choice_errorNotSuppressed_validationErrorCheck` is investigated (if Daffodil's own suite expects a runner failure there, either the runner verifies `<tdml:validationErrors>` and fails or the test's self-test status in `TestValidation.scala` is checked and cataloged honestly).

---

### P0-2: Compound `<tdml:error>` Messages Bypass Specific Diagnostic Verification via `.contains("schema definition")` / `.contains("parse error")` / `.contains("unparse error")`
- **Location:** [`error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L154-L186)
- **What Happens:** Section 5 checks:
  ```rust
  if (exp_lower.contains("schema definition") || exp_lower.contains("schemadefinition"))
      && (err.kind == DFDLErrorKind::SchemaDefinition || ...)
  ```
  and similarly `.contains("parse error")`, `.contains("processing error")`, `.contains("unparse error")`, `.contains("validation error")`.
  When a single `<tdml:error>` tag puts the class prefix AND the actual reason in the same string — e.g.:
  `Schema Definition Error: binary xs:dateTime must be 32 bits when binaryCalendarRep='binarySeconds'` —
  `.contains("schema definition")` returns `true` immediately based on `err.kind == SchemaDefinition` **without checking a single word after the colon**!
- **Corpus Evidence (Measured):**
  - **18 compound `<tdml:error>` tags across 17 test cases** short-circuit solely on `err.kind` without verifying the diagnostic message body.
  - Worse, in **14 test cases, EVERY `<tdml:error>` tag in `<tdml:errors>` bypasses message verification completely** (even under `match="all"`):
    - `section05/facets/Facets.tdml::arraysOccursOutOfRange_01`, `arraysOccursOutOfRange_02`
    - `section05/simple_types/SimpleTypes.tdml::dateTimeBin3`, `dateTimeBin18`, `dateTimeBin19`, `dateTimeBin20`, `dateBinInvalid`, `decimal_binary_fail_04`, `millisecondAccuracy3`, `millisecondAccuracy4`, `millisecondAccuracy6`, `millisecondAccuracy7`
    - `section06/namespaces/namespaces.tdml::multifile_choice_01`
    - `section12/lengthKind/ExplicitTests.tdml::test_ExplicitLengthBytesBroken`
  - Plus compound bypassed siblings in `schema_warning_escalated_to_error` (`"Schema Definition Warning Escalated Error"` matches on `"schema definition"`!) and `choice_errorNotSuppressed_validationErrorCheck` (`"Alternative failed. Reason(s): List(Parse Error: ...)"`).
- **Required Fix:** Restrict Section 5 class-header matching strictly to **bare class headers** (after trimming trailing `:` / whitespace, e.g., `matches!(exp_lower.trim_end_matches(':').trim(), "schema definition" | "schema definition error" | "runtime schema definition error" | "schemadefinitionerror")` and likewise for `parse error`, `processing error`, `unparse error`, `validation error`), OR strip the header prefix before demanding that the remaining diagnostic body match! Never let `"Parse Error: <specific reason>"` pass on an arbitrary `DFDLErrorKind::Parse` error.

---

### P0-3: Expected-vs-Actual XML Namespace Checking Is Disabled for 100% of the Daffodil Corpus
- **Location:** [`infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L55-L59) & [`L223-231`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L223-L231) & [`L251`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L251)
- **What Happens:**
  ```rust
  let check_namespaces = if schema.is_none() || expected_root_ns.is_some() {
      Self::infoset_has_any_namespace(expected_root) || expected_root_ns.is_some()
  } else {
      false
  };
  ```
  Corpus measurement: **`rootNS` (`expected_root_ns`) is `None` in 0/4,687 test cases** (`0` tests specify `rootNS`), while **`1,000` of `2,740`** `parserTestCase` expected infosets declare explicit XML namespaces (`196` have mixed qualified/unqualified elements across `13` distinct namespace URIs)!
  Because `schema` is `Some` and `expected_root_ns` is `None`, `check_namespaces` is **`false` for all 4,687 tests**. The replacement check at [`infoset.rs:251`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L251) checks `actual.name.namespace == el.name.namespace` against our own `CompiledSchema` — which is **tautological** if the schema compiler assigns the wrong `targetNamespace`, mishandles `elementFormDefault="unqualified"`, or drops local `form="qualified"/"unqualified"`: both `CompiledSchema` and `ParserEngine` can agree on the wrong namespace and silently pass against a `<tdml:dfdlInfoset>` that explicitly expected a different namespace (or no namespace)!
- **Why It Was Disabled & Proper Fix:** Notice `parser.rs` copies in-scope prefixes onto the first element, while some Daffodil tests intentionally omit namespaces on unprefixed `<dfdlInfoset><r>...</r></dfdlInfoset>` shorthand when testing non-namespace features. However, **whenever `<tdml:dfdlInfoset>` explicitly specifies a namespace on an element OR uses explicit prefixes**, OR when the expected root has an explicit `xmlns`/`prefix:elem`, that expected namespace MUST be checked against `actual`. Concretely: distinguish **explicitly qualified** expected elements (check `actual.name.namespace == expected.name.namespace`) vs **unprefixed shorthand** (`expected.name.namespace.is_none()` when the infoset has zero namespace declarations at all), AND never ignore an explicit non-None `expected.name.namespace` mismatch!

---

### P0-4: `bitstreams_equal` `byte_padded_match` Accepts Truncated Sub-Byte Unparser Output
- **Location:** [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L626-L630)
- **What Happens:**
  ```rust
  let byte_padded_match =
      expected_bits.is_multiple_of(8) && actual_bits.next_multiple_of(8) == expected_bits;
  if actual_bits != expected_bits && !byte_padded_match {
      return false;
  }
  ```
  `actual_bits.next_multiple_of(8) == expected_bits` accepts ANY sub-byte truncation up to 7 missing bits in the final byte! For example:
  - Expected document = 1 byte (`expected_bits = 8`, `[0x80]` or `[0x00]`).
  - Buggy unparser stops after writing **1 bit** (`actual_bits = 1`), and `BitWriter` flushes a zero-padded byte (`[0x80]` or `[0x00]`).
  - `actual_bits.next_multiple_of(8)` is `8 == expected_bits`, `full_bytes = 1`, `rem_bits = 0`, byte `[0x80] == [0x80]` -> **returns `true`!**
  - Worse, in the opposite direction, if expected had `type="bits"` of length `8` (`"10000000"`) and the unparser wrote only `1` bit (`1`), TDML requires `actual_bits == 8` (`total_bits == 8`), NOT `1` bit! Even for `type="text"` / `type="byte"`, silent padding match is only valid up to alignment fill when the parser consumes byte-aligned chunks, and currently `bitstreams_equal` does not even check whether unused trailing bits in `actual` are zeroed vs `expected`'s bit pattern or whether `expected` came from `bits` vs `byte`/`text`.
- **Required Fix:** Remove unconditional `byte_padded_match` across `bits` parts; compare exact bit counts (`actual_bits == expected_bits`), or only allow final partial-byte padding up to the next byte boundary when the TDML document ends with byte/text/file parts AND explicitly track whether expected document length came from bit-granular vs byte-granular parts (never masking away 1..7 missing bits when bits were specified or when trailing pad bits differ).

---

## 3. P1 Findings (Significant Verification & Honesty Gaps)

### P1-1: `ignoreCase` Is Ignored in `error_match.rs` (Case Sensitivity Never Enforced for `<tdml:error>` / `<tdml:warning>`)
- **Locations:** [`error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L19-L85), [`L113-L127`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L113-L127), [`L148`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L148)
- **What Happens:** `parser.rs:359-363, 459-463` carefully parses `defaultIgnoreCase` and `ignoreCase` (which defaults to `false` per TDML spec — and is `false` on all `4,687/4,687` Daffodil cases!). `runner.rs` passes `tc.ignore_case` to `matches_error_strings` (file-not-found / unparse byte diff messages only), **but `matches_expected_error_with_mode`, `matches_expected_diagnostics`, and `matches_expected_warnings` do not even take an `ignore_case: bool` parameter** — they unconditionally fall back to `.to_ascii_lowercase().contains(...)`!

### P1-2: Remaining Overly Permissive Bridges in `error_match.rs` & Wildcards
- **Locations:**
  - Single `%...;` DFDL entity token short-circuit: [`error_match.rs:129-136`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L129-L136) — if an expected error string is `"Entity %NUL; cannot appear in property X"`, matching **only** `%NUL;` in any unrelated message returns `true` for the whole expectation.
  - Loose Section 6 phrasing bridges ([`error_match.rs:187-317`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L187-L317)):
    - `L193-195`: `"not allowed in attrib value"` -> any error containing `"xml"` or `"tokenization"`.
    - `L222`: `"closing tag"` -> any error containing `"tag"` or `"xml"`.
    - `L263-265`: `"discriminator"` -> any `"choice alternatives failed"`.
    - `L283`: `"qname"` -> any `"tokenization"` or `"xml"`.
    - `L291-293`: `'␊'` / `'\u{240a}'` -> any `"left over data"` or `"data dump"`.
    - `L296-298`: `"tunable limit"` / `"leadingskip"` -> any error containing `"limit"`.
    - `L301`: `"not found"` -> any `"delimiter mismatch"`.
    - `L304-306`: `"inconsistent"` -> any `"complex element"` or `"simple value"`.
    - `L309`: `"unexpected character"` -> any `"xml parsing error"`.
  - **Corpus Visibility Note (Upstream Fixture Weaknesses):** `11` Daffodil tests literally expect `"Placeholder"` or `"????"` ([`error_match.rs:100-104`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L100-L104)), and `47` upstream tests only specify a single generic `<tdml:error>Schema Definition Error</tdml:error>` or `<tdml:error>Parse Error</tdml:error>`. Those come from the upstream TDML XML files themselves rather than our parser, so they should stay visible/documented rather than hidden.

### P1-3: 8 `UPSTREAM_TDML_DEFECTS` Entries Still Inflate `report.passed` Instead of `report.xfailed`
- **Locations:** [`runner.rs:1757-1768`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1757-L1768) (`RequiresTwoPassRoundTrip` `6` cases + `gzipLayer1`) and [`runner.rs:2120-2124`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L2120-L2124) (`UnparsableOutOfRangeFixture`: `non_base_10_unparse_out_of_range`).
- **What Happens:** Although these 8 cases are declared in `UPSTREAM_TDML_DEFECTS` and documented in [`crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md), the runner does NOT set `used_xfailed = true` / `unp_xfailed = true` when invoking their fallback overrides (`onePass` -> `twoPass` downgrade or skipping `onePass` reparse). Consequently, `report.passed` reports `4,645` and `report.xfailed` reports `42`, whereas strict un-overridden conformance is **`4,637` passed + `50` `xfailed`**.

### P1-4: Negative Tests Expecting Fatal `<tdml:errors>` Accept Non-Fatal Validation Warnings (`val_errs`)
- **Locations:** [`runner.rs:1919-1926`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1919-L1926) (parser) and [`runner.rs:2354-2361`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L2354-L2361) (unparser)
- **What Happens:** Under TDML semantics, `<tdml:errors>` asserts **processing errors** (SDE/PE/UE that fail parsing or unparsing), whereas non-fatal facet/schema validation failures belong in `<tdml:validationErrors>`. Right now, if `parse_res`/`unparse_res` returns `Ok((..., val_errs))`, the runner checks `matches_expected_diagnostics(&val_errs, &tc.expected_errors, ...)` and passes a `<tdml:errors>` test even though parsing/unparsing succeeded! Only `<tdml:validationErrors>` should match `val_errs`.

### P1-5: Value-Comparison Precision Gaps in `infoset.rs`
- **Locations & Measured Corpus Impact:**
  1. **Additive `1.0 + max` Float/Double tolerance (`infoset.rs:285-314`):**
     ```rust
     let tol = 1e-6_f64 * (1.0 + a_f.abs().max(e_f.abs()));
     ```
     Adding `1.0` converts relative tolerance into an absolute tolerance of `1e-6` (`Float`) or `1e-14` (`Double`) around zero! That silently equates `0.0` with `9e-7` (`Float`) or `1e-15` (`Double`), and would mask real sign/scale errors on tiny numbers (the corpus contains `1.23E-9` in `Functions.tdml::double_constructor_07`). Furthermore, `a_f == e_f` in IEEE-754 treats `-0.0 == +0.0` (`-0.0` appears in `12` expected infoset elements such as `Facets.tdml::floatMinInclusiveNegativeZeroPass` / `doubleMinInclusiveNegativeZeroPass`, so `a_f.is_sign_negative() == e_f.is_sign_negative()` should be preserved unless zero-sign normalization is explicitly required).
  2. **Unconditional `\r` -> `\n` normalization when expected omits `\r` (`infoset.rs:342-347`):** If the parser mistakenly leaves a raw `\r` in data where no `\r` should exist in the parsed infoset, `norm_eol` strips it on the actual string before comparing against an expected string without `\r`, hiding real line-ending stripping bugs.
  3. **Global sub-millisecond truncation (`normalize_calendar_millis`, [`infoset.rs:174-198`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L174-L198)):** Unconditionally truncates sub-millisecond fractional digits on every `Date`/`Time`/`DateTime` comparison across all tests instead of preserving precision when actual or expected carries microseconds/nanoseconds (note `datetimemicroseconds_01`/`02` vs `millisecondAccuracy*` tests).

### P1-6: Global Delimiter-Encoding Check Disabled for All 620 Unparser Tests + Validation Disabled in Round-Trips
- **Locations:**
  - [`runner.rs:1368`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1368): `let check_delimiter_encoding = tc.kind != TdmlTestCaseKind::Unparser;`
    Globally disables compiler delimiter-encoding SDE checks for all `620` `unparserTestCase`s (`323` of which run parser passes via `onePass`/`twoPass` round-trip!).
  - [`runner.rs:583, 609`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L583-L609): `run_roundtrip_unparse` and `run_roundtrip_parse` hardcode `ValidationMode::Off` and ignore emitted diagnostics/warnings (`let (written_bits, _) = ...`, `let (rt_doc, _) = ...`).

### P1-7: Suite Coverage & CI Assertion Gaps (`tdml_core.rs` & `dfdl_schemas.rs`)
- **Locations:**
  - [`tdml_core.rs:899, 954-957`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L899-L957): `test_apache_daffodil_official_tdml_suite_smoke` sets `override_file_filter = Some("section06/namespaces/multiFile.tdml")`, which causes line `899` (`if override_file_filter.is_none() && test_filter.is_none()`) to skip `assert_eq!(total_failed, 0)`! Thus the smoke test can pass even if `multiFile.tdml` fails 100%!
  - [`dfdl_schemas.rs:92-95`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/dfdl_schemas.rs#L92-L95): Only `18` of `19` `.tdml` files under `crates/dfdl-tests/tests/dfdl_schemas/` are wired. [`JPEG/src/test/resources/com/mitre/jpeg/jpeg.tdml`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/dfdl_schemas/JPEG/src/test/resources/com/mitre/jpeg/jpeg.tdml) (`2` cases: `IMG_2308`, `multiImage`) is unwired and never executed. (Two other wired tests, `test_dfdlschema_gps_sps` and `test_dfdlschema_pcap2`, remain `#[ignore]`.)

---

## 4. P2 Findings (TDML Spec Fidelity & Maintenance Hygiene)

1. **P2-1 — `rootNS` Not Passed to Schema Compiler Root Selection ([`runner.rs:1223-1237`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1223-L1237)):**
   When `tc.root` AND `tc.root_ns` are both specified (`<tdml:parserTestCase root="r" rootNS="http://custom">`), `inferred_root` only takes `tc.root` without formatting `"{rootNS}r"` for schema root disambiguation across multiple imported schemas.
2. **P2-2 — `<tdml:dfdlInfoset type="file">` Attribute Ignored in Parser + Relative Fallback Bug ([`parser.rs:256-313, 558-564`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L558-L564), [`parser.rs:1044-1051`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L1044-L1051), [`runner.rs:1194`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1194)):**
   `TdmlTestSuite::parse_xml` discards the `type="file"` attribute (`36` tests in Daffodil corpus) and `runner.rs` guesses file vs inline XML using `!trimmed.starts_with('<') && (trimmed.ends_with(".xml") || trimmed.contains('/'))`. Moreover, `resolve_external_file_string` falls back to `read_xml_file_to_string(Path::new(rel))` directly without `base_dir` if `from_utf8` fails on a resolved UTF-16 `.xml` infoset!
3. **P2-3 — `xsi:type` Mostly Ignored & `.bin` Heuristic Hijacks Literal Strings ([`infoset.rs:556-558, 619-666`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L619-L666)):**
   Over `270` expected infoset elements declare explicit `xsi:type` (`xs:int`, `xsd:float`, `xs:decimal`, `xs:dateTime`, etc.), yet `parse_infoset_xml` only inspects `xsi:type` for `anyURI`. Conversely, any plain string element ending in `.bin` triggers filesystem lookup (`Blobs.tdml` convention) even without `xsi:type="xs:anyURI"`.
4. **P2-4 — Missing `tc.model` Reference Silently Falls Back to `default_schema_xml` ([`runner.rs:1004`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1004)):**
   If a test specifies `model="nonexistent.dfdl.xsd"` and lookup fails, `runner.rs` falls back to `default_schema_xml` instead of returning an explicit `SchemaDefinition` error (`Model schema '...' was not found`). (Only works by accident when `default_schema_xml` doesn't have the requested `root`.)
5. **P2-5 — Minor Silent Fallbacks in `document.rs` & Dead Code in `parser.rs`:**
   - [`document.rs:69-96`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L69-L96): Malformed `%#x...;` / `%#...;` numeric entities are silently dropped instead of returning an error.
   - [`document.rs:285-286`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L285-L286): `encode_sub_byte_char(ch, enc).unwrap_or((0, cb))` silently substitutes `0` for unmappable characters.
   - [`document.rs:409-413`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L409-L413): Unrecognized `documentPart/@type` silently emits raw UTF-8 bytes instead of returning an error.
   - [`parser.rs:628-681`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L628-L681): Unreachable `if in_infoset { ... }` inside `_ =>` because lines `256-313` already handle `if in_infoset { ... continue; }` at the top of `StartElement`.
6. **P2-6 — Targeted Test Hygiene & Unparser TwoPass Ordering ([`tdml_core.rs:1013-1119`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/tdml_core.rs#L1013-L1119), [`runner.rs:2111`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L2111)):**
   Targeted tests (`test_optional_with_separators_case`, `test_regular_expressions_requested_cases`, `test_toplevel_annotation_invalid_02_case`) only check `report.total > 0` and `report.failed == 0`, without verifying `report.xfailed == 0` or exact expected case count; `unparserTestCase` checks Pass-1 bitstream equality before checking `twoPass`/`threePass` (`L2111`), whereas TDML `twoPass` on unparser tests specifically allows Pass-1 bytes to differ if `parse(out1) -> unparse(doc1)` converges on Pass 2.

---

## 5. Recommended Remediation Sequence (If Requested)

| Wave | Scope | Items Addressed |
| :--- | :--- | :--- |
| **Wave A — Enforce Ignored Assertions** | Run `<tdml:validationErrors>`, `<tdml:warnings>`, `ignoreUnexpectedWarnings`, `ignoreCase` across ALL paths (including `<tdml:errors>`); fix `smoke` test `total_failed == 0` assertion; do not let `val_errs` satisfy `<tdml:errors>`. | **P0-1**, **P1-1**, **P1-4**, **P1-7** |
| **Wave B — Eliminate Match & Bitstream Loopholes** | Restrict `error_match.rs` Section 5 to bare class headers + tighten `%...;` and loose Section 6 bridges; remove unsafe `byte_padded_match` from `bitstreams_equal`; record the 8 round-trip/out-of-range overrides under `report.xfailed`. | **P0-2**, **P0-4**, **P1-2**, **P1-3** |
| **Wave C — Namespace, Numeric Precision & Hygiene** | Enforce explicit expected XML element namespaces (`P0-3`); fix additive Float/Double zero tolerance & `-0.0` sign + strict `\r`/sub-ms rules (`P1-5`); re-enable `check_delimiter_encoding` on round-trip unparser tests (`P1-6`); wire `jpeg.tdml` (`P1-7`) & clean up `P2-1..P2-6`. | **P0-3**, **P1-5**, **P1-6**, **P1-7**, **P2-1..P2-6** |
