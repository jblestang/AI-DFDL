# TDML / DFDLSchemas Parity Exclusions Re-Assessment & Partial-Fix Closure

- **Date:** `2026-12-09 05:32:59 +01:00`
- **Scope:** Re-assessment of the 14 post-`PU30`–`PU35` intentional TDML / DFDLSchemas exclusions and surgical closure of all remaining TDML-safe gaps inside `crates/dfdl-core/`.

---

## Fixes Applied (`crates/dfdl-core/`)

1. **Closed Exclusion #10 (`P1-30` — Static `0`-bit packed/BCD/IBM4690Packed parse error kind):**
   - Updated `ParserEngine::read_nibble_bytes` ([binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L178-L188)) to report `nibble_err_kind` (`SchemaDefinition` for static `length="0"`, `Parse` for runtime/prefixed `0`-bit lengths) instead of hardcoding `DFDLErrorKind::Parse`.
   - `packed.tdml::zeroLengthPackedCharset` remains satisfied at compile time by `crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs`, and `runtimeLengthPackedCharset1` continues to report `Parse Error`.
2. **Finished safe validation & dynamic-expression half of Exclusion #7 (`P1-26` — Binary calendar `calendarTimeZone`):**
   - Added `calendar_time_zone: Option<String>` to `DynamicPropOverrides` ([parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L74-L83)) and evaluated dynamic `calendar_time_zone_prop` expressions for binary calendars in `parse_simple_value_with_content_start` ([checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1681-L1694), [L1817-L1831](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1817-L1831)).
   - Unified `eff_tz` validation (`validate_calendar_time_zone` + `normalize_calendar_tz_for_date`) across `Packed`, `Bcd`, and `Ibm4690Packed` in `parse_calendar_from_digits` ([calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L132-L182)) while preserving `default_tz` output propagation scoped to `Packed`.
3. **Finished safe partial-count half of Exclusion #11 (`P1-32` — `OccursCountKind::Expression` when `0 < count < minOccurs`):**
   - Updated `unparse_element_with_index_internal` ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L814-L860)) and both ordered and unordered sequence unparsing ([groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2106-L2160), [L3642-L3660](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3642-L3660), [L3849-L3872](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3849-L3872)) so `OccursCountKind::Expression` with `0 < children_count < min_occurs` succeeds under `ValidationMode::Off` and records `DFDLErrorKind::Validation` under `ValidationMode::Limited`/`Full` (preserving `Unparse Error` when `children_count == 0` for `UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01`).
4. **Unit Tests Added:**
   - Added `test_exclusions_reassessment_fixes` in [suspensions_and_edge_cases.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/suspensions_and_edge_cases.rs#L9405-L9739).

---

## Remaining Intentional TDML / DFDLSchemas Parity Exclusions (13)

1. **`P0-5`:** Possessive `%WSP*;`/`%WSP+;` delimiter matching (`DelimitedTests.tdml::delimsCheck`).
2. **`P1-2`:** Complex variable-width `lengthUnits="characters"` Runtime SDE (`testUnparserGeneral.tdml::variableWidthComplexType`, `PrefixedTests.tdml::pl_complexContentLengthCharacters_utf8_1`).
3. **`P1-4`:** Missing-node `ExpressionError` on `ProcessingError` asserts raised as fatal `SchemaDefinition` (`discriminator.tdml::assertSDENotPE1`).
4. **`P1-19` (narrow range bypass only):** Non-base-10 narrow XSD subtype upper-bound bypass (`TextStandardBase.tdml::non_base_10_unparse_out_of_range`). *Fixed in `PU33`: negative and fractional/non-integer rejections.*
5. **`P1-20`:** Lax whitespace stripping when `textTrimKind="none"` and pad char is whitespace (`WhiteSpace.tdml::whiteSpaceDuringLax`).
6. **`P1-25`:** `'k'` `0..=24` accepted in `strict` calendar mode (`SimpleTypes.tdml::timeFormatting7`).
7. **`P1-26` (`bcd`/`ibm4690Packed` TZ output only):** `default_tz` infoset output scoped to `Packed` (`SimpleTypes.tdml`, `TestFakeTDL.tdml`). *Fixed: dynamic `calendarTimeZone` expression evaluation and full TZ validation for `Bcd`/`Ibm4690Packed`.*
8. **`P1-27` (Part 2 only):** Zoneless `binaryCalendarEpoch` remains zoneless (`SimpleTypes.tdml::dateTimeBin*`). *Fixed in `PU34`: Part 1 `div_euclid(1000)`.*
9. **`P1-28`:** Fixed `1900+cs` / `2000` `calendarCenturyStart` window (`SimpleTypes.tdml::dateCalendarCenturyStart`).
10. **`P1-32` (`count == 0` only):** `OccursCountKind::Expression` with `0 == count < minOccurs` raises `Unparse Error` (`UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01`). *Fixed: `Parsed` `0 < minOccurs` (`PU35`) and `Expression` `0 < count < minOccurs` `Validation` error.*
11. **`P1-33` (parse `valueLength` only):** `if elem.location.is_some()` branch preserved for parsed escaped strings (`Functions.tdml::valueLength_3` vs `valueLength_unparse_0`). *Fixed in `PU35`: unparse `Nil` `eff_props` and `LengthUnits::Bits` truncation measurement.*
12. **`P2-5`:** `seq.members.len() > 1 &&` kept on infix separator removal (`Facets.tdml::scalarElementsExtra`).
13. **`P2-22`:** `execute_set_variables_after_ovc` allows idempotent writes to already-`Read` variables with matching coerced value (`test_dfdlschema_pcap` where `dfdl:byteOrder` is read before `MagicNumber` OVC re-asserts it).

---

## Verification Results

- `cargo test -p dfdl-core -- test_exclusions_reassessment_fixes`: `1 passed; 0 failed`
- `cargo check --no-default-features`: `Finished` with exit code `0`, `0` warnings
- `cargo clippy --workspace --all-targets -- -D warnings`: `Finished` with exit code `0`, `0` warnings
- `cargo test -p dfdl-core`: `469 passed; 0 failed` unit tests + `4 passed; 0 failed` doc-tests
- `cargo test -p dfdl-tests --release -- --nocapture test_apache_daffodil_official_tdml_suite`: `4687` total — `4619 passed (98.5%)`, `68 XFailed (Upstream, 1.5%)`, `0 failed (0.0%)`
- `cargo test -p dfdl-tests --release -- test_dfdlschema_pcap test_dfdlschema_faketdl`: `2 passed; 0 failed; 1 ignored` (`test_dfdlschema_pcap2` upstream WIP stub)
- `graft build`: exit code `0` (`5027` nodes, `9461` edges)
