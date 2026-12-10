# Post-Remediation DFDL 1.0 Expert Review — `crates/dfdl-core` (Waves 1–4)

- **Date:** `2026-12-09T23:14:43+0100`
- **Baseline Audit:** [review_dfdl_core_norm_parse_unparse_20261209_215215.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_dfdl_core_norm_parse_unparse_20261209_215215.md)
- **Scope:** `crates/dfdl-core` (with regression verification across `#![no_std]`, workspace `clippy --all-targets -- -D warnings`, workspace unit/integration tests, and full release `dfdl-tests` Apache Daffodil TDML + DFDLSchemas suite).
- **Domains Reviewed:** OGF DFDL 1.0 (`GFD-P-R.240`) framing/escapes, positional sequences, calendars/`chrono-tz`/ICU4X, text/binary numbers, parser control flow, unparser symmetry/suspensions, expressions/EBV/property resolution, `#![no_std]` safety, and Clippy cleanliness.

---

## 1. Landed Remediation Summary (Waves 1–4)

### Wave 1 — Critical Data-Corruption & Round-Trip Fixes
- **`P0-1` (Unmappable escape-scheme characters):** Checked `Encoding::find_unmappable_char` before encoding `escapeCharacter`, `escapeEscapeCharacter`, `escapeBlockStart`, `escapeBlockEnd`, and `extraEscapedCharacters` in [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs), preventing lossy substitution to `'?'`.
- **`P0-5` (Binary `xs:boolean` unparse collision):** Prevented `true`/`false` wire-value collisions in [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs) when one of `binaryBooleanTrueRep`/`binaryBooleanFalseRep` is `NotSpecified`.
- **`P0-6` (BCE leap-year & year-zero unification):** Rejected `"-0000"`, gated XSD 1.0 `+1` leap shift strictly on `!allow_year_zero` (`binaryCalendarEpoch`), and aligned infoset validation with proleptic ISO-8601 / XSD 1.1 across [iso.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/iso.rs), [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs), and [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs).
- **`P0-9` (`{{` double-unescaping):** Added `lookup_dfdl_property_ast` in [properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1844) and `eval_dfdl_prop_str` across [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs) / [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs) / [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs) so `DfdlProp::Constant` values are returned verbatim without re-parsing `{{`.

### Wave 2 — Delimiter Scanning & Positional Sequence Symmetry
- **`P0-2` (Multi-byte UTF-8 / UTF-16 delimited scanning):** Added `read_one_delimited_char_unit` in [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L85) so raw `%#rXX;` or differing-encoding enclosing delimiters cannot split multi-byte UTF-8 characters or UTF-16 variable-width surrogate pairs mid-codepoint.
- **`P0-7`, `P0-8`, `P1-23` (Positional sequence separators on parse):** Fixed `slots_processed > 0` infix gating, `Prefix` + `Never` premature loop termination, `Infix` + `Never` double-separator consumption, and leading `member_idx == 0` empty-slot skipping under `trailingEmpty*` and `AnyEmpty` (`maxOccurs == 1`) in [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs).
- **`P1-25`, `P1-26`, `P1-30` (Positional sequences & suspensions on unparse):** Updated `OccursCountKind::StopValue` output lookahead and trailing empty suppression, `minOccurs == 1, maxOccurs > 1` `Implicit` omitted-slot synthesis, and `remaining_omitted_slots` `total_element_count` / `skip_next_leading_sep` propagation across dynamic separator suspensions in [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs).

### Wave 3 — Calendars (`chrono-tz`) & Text/Binary Numbers
- **`P1-13` (IANA TZDB HMS precision & DST gaps):** Added `iana_local_offset` and `effective_tz_offset_minutes_at_hms` in [tz.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/tz.rs#L85-L216), preserving hour/minute/second precision for half-hour DST zones (`Australia/Lord_Howe`), rejecting spring-forward gaps in `Strict` mode across [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1170-L1206), and resolving `Lax` gaps symmetrically (`+2h` post-gap local lookup matching Java/ICU lenient advancement and `test_wave_pu34_domain5_calendars`).
- **`P1-14` (Dateless `xs:time` & mid-year permanent shifts):** Disabled DST and anchored dateless `xs:time` to modern reference year `2020` (avoiding 1970 UK BST `+01:00`) across [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs), [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs), and [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs); updated `iana_standard_offset_minutes_at` in [tz.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/tz.rs) to evaluate target-date `base_utc_offset()` (capturing Russia 2014 mid-year shifts) while adjusting negative-DST zones (`Europe/Dublin`).
- **`P1-15` (`GMT0` resolution):** Allowed non-offset `"GMT..."`/`"UTC..."` strings in [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs) to fall through to `chrono-tz` lookup (`GMT0` -> `+00:00`, invalid `GMTfoo` -> `None`).
- **`P1-16` (`Q`/`q` with `D`/`w`/`g`):** Deferred quarter-to-month synthesis until after Julian day / day-of-year / week-of-year resolution and validated quarter consistency against resolved month under `Strict` in [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs).
- **`P2-11` & `P2-12` (Infoset whitespace trimming & dead `'r'`):** Trimmed calendar infoset inputs in [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L94), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L1302), and [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1364), and removed dead `'r'` arm in [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L220).
- **`P1-9` (Empty decimal sep with grouping `.`):** Rejected patterns requiring a decimal point or exponent with `SchemaDefinition` when `textStandardGroupingSeparator="."` suppresses default `'.'` and `textStandardDecimalSeparator` is omitted in [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L180-L202).
- **`P1-10` (BCD/Packed `endOfParent` delimiter scan):** Disabled delimiter scanning inside `read_nibble_bytes` when `lengthKind == EndOfParent` in [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L221-L243).
- **`P1-11` (Zoned pattern error kinds & compile-time `*` pad):** Changed zoned pattern `;` / `#` errors from `Parse` to `SchemaDefinition` in [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L205-L224) and added `positive.pad.is_some()` rejection at compile time in [number_pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/number_pattern.rs#L1148-L1163).
- **`P2-6` (Scientific notation zero formatting):** Honored `min_int` when formatting `0` in scientific notation even when `max_int > min_int` in [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1443-L1448).

### Wave 4 — Parser Control Flow, Unparser Symmetry & Expressions
- **`P1-5` (Part 2 — Escaped `%%NL;`):** Added `Self::contains_unescaped_nl_entity` in [unparser/framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L280) so escaped `%%NL;` literals no longer trigger `outputNewLine` resolution.
- **`P1-20` (EOF nillable `%ES;`/`%WSP*;`):** Exempted nillable elements with `%ES;` or `%WSP*;` `nilValue` tokens from EOF short-circuiting (`count == 0`) while keeping `count > 0` termination in [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L421-L526).
- **`P1-21` (Scalar `occursCountKind="expression"`):** Ignored `occursCount` expression evaluation when `is_scalar == true` (`minOccurs == 1 && maxOccurs == Some(1)`) in [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L121).
- **`P1-22` (Partial — Optional `parsed` in unordered sequences):** Allowed `minOccurs == 0, maxOccurs == 1, occursCountKind="parsed"` members in unordered sequences to parse >1 occurrences (deferring `maxOccurs` enforcement to validation) while preserving `Scalar Element Error` for true `minOccurs=1, maxOccurs=1` scalars in [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs).
- **`P2-15` (Parser `fixed` empty defaulting):** Consulted `term.properties.fixed_value()` alongside `elem.default_value` in empty-representation defaulting branches in [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2306-L2354).
- **`P2-18` (`Choice` `pou_stack` leak):** Popped the pushed `Choice` PoU frame before returning the `initiatedContent='yes'` + `inputValueCalc` SDE in [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1892-L1901).
- **`P1-24`, `P1-27`, `P1-28`, `P1-29`, `P2-19`, `P2-20`, `P2-21`, `P2-22` (Unparser symmetry & suspensions):**
  - `dfdl:valueLength` honors `xs:string` effective text representation under inherited `representation="binary"` and `ElementState::NoValue` defaulting in [unparser/element/validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs).
  - Non-empty `default`/`fixed` `NoValue`/`Absent` elements are no longer misclassified as empty by `evdp="none"` or separator suppression in [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs) and [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs).
  - Absent `inputValueCalc` elements are skipped cleanly in direct `unparse_term` ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)) and unordered sequences ([unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)).
  - Complex `lengthKind="prefixed"` probe now propagates `doc`/`base_path`/`current_namespaces` and converges `est_init_bo` ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)).
  - `term_can_suspend` checks `binaryFloatRep` expressions, `occursCountKind="parsed"` `minOccurs` validation check moved out of dead branch, and suspension replay depth carries `initial_max_replays` without shrinking per slice ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)).
- **`P1-37` & `P1-38` (Expressions & Static Validation):**
  - Added compile-time `parse_expr` validation for `escapeCharacter` / `escapeEscapeCharacter` expressions in [resolution/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/text.rs), namespace validation for `escapeCharacter` / `escapeEscapeCharacter` and `binaryFloatRep` in [resolution/calc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calc.rs) and [schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs).
  - Unified node-sequence EBV via `eval_expr_ebv` across `fn:boolean`, `fn:not`, `if/then/else`, `and`, and `or` in [expr/eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L250).

---

## 2. Verified TDML / Appendix A / Codebase Parity Exclusions

During verification against `dfdl-core` unit tests and official Apache Daffodil TDML suites, the following audit findings were confirmed intentional parity gates and preserved unchanged:

| ID | Behavior Preserved | Governing Test / Normative Basis |
|---|---|---|
| `P0-3` | Low-bit `fill_low_bits` in sub-byte `write_fill_padding` | 4 `dfdl-core` unparser tests + Daffodil parity (`review_exclusions_reassessment_20261209_053259.md`) |
| `P0-4` | `allows_zero_fraction` false on `#.###` patterns in `lax` mode | `delimiters_and_edges.rs:9410`, `numbers/tests.rs:1061-1068` |
| `P1-1` | Mid-block even-`eec` + `be` consumption in `escapeBlock` | DFDL Appendix A §31 (`binary_comprehensive.rs:866`, `delimiters_and_edges.rs:3956`) |
| `P1-6` | `match_own_terminator` excludes sequence separators from preemption | ADEXP schema annex tests |
| `P1-7` | Scientific `textNumberRoundingIncrement` applied to normalized mantissa | `TextNumberProps.tdml::textNumberRoundingIncrement3` (`8.6E-200` -> `9.0E-200`) |
| `P1-8` | `!ch.is_ascii_digit()` guard on trailing pad trimming | Safeguard against truncating significant digits (`1000`) |
| `P1-12` | 1-bit signed binary integer `{-1, 0, 1}` tunable handling | `ExplicitTests.tdml::outOfRangeLengthBinaryDecimal5/6` |
| `P1-17` | Explicit `'S'` fractional seconds 3-digit millisecond truncation | `SimpleTypes.tdml::timeBinBCD2` |
| `P1-18` | Leading whitespace skip on explicit calendar patterns (`Strict` + `None`) | `Aligned_Data.tdml::implicitAlignmentDateT2`/`TimeT`/`DateTimeT` |
| `P1-22` (SDE) | Omission of runtime `occursCountKind != Parsed` SDE in `unordered.rs` | `dfdl-schema` validates XSD; `dfdl-core` unit tests use `SchemaBuilder` defaults |
| `P1-31` | `i64`/`i32` checked arithmetic overflow errors | 14 unit tests in `expr/eval/tests/operators.rs` & `casts_and_edges.rs` |
| `P1-32` | `fn:ceiling`/`fn:floor`/`fn:round` error on `NaN` | `Functions.tdml::round_07`, `ceil_07`, `floor_07` |
| `P1-33` | `xs:integer('12.34')` decimal-string truncation | `Functions.tdml::integer_constructor_05`, `casts_and_edges.rs:1395-1400` |
| `P1-34` | `xs:dateTime(...)` truncation past 3 fractional digits | `Functions.tdml::xsDateTime_constructor_06` |
| `P1-35` | `dfdl:hexBinary` signed-width minimal byte buckets for `Int`/`Long` | `Functions.tdml::dfdlHexBinary_constructor_03`, `functions.rs:1179-1191` |
| `P2-5` | Unquoted `_` rejected as `disallowed_special` in `number_pattern.pest` | `TextNumberProps.tdml::pattern_neg1` |

---

## 3. Final Post-Edit Verification Results

1. **`#![no_std]` build (`cargo check -p dfdl-core --no-default-features`):** Passed cleanly (`0` errors, `0` warnings).
2. **Workspace Clippy (`cargo clippy --workspace --all-targets -- -D warnings`):** Passed cleanly (`0` warnings across all crates and test targets).
3. **Core Library Tests (`cargo test -p dfdl-core`):** **520 passed; 0 failed** unit tests + **4 passed; 0 failed** doc-tests.
4. **TDML & DFDLSchemas Suite (`cargo test --release -p dfdl-tests`):** **185 passed; 0 failed; 2 ignored** integration tests (full Apache Daffodil TDML suite + DFDLSchemas green).
5. **Other Workspace Crates (`cargo test --workspace --exclude dfdl-tests`):** `dfdl-benchmark` (16/16), `dfdl-example` (`integration_tests` 7/7, `test_adexp` 29/29, `test_stanag5602_simple` 9/9, unit tests 6/6) passed. *Note:* `dfdl-jit` had 1 pre-existing unrelated failure in `crates/dfdl-jit/src/lib.rs:1066` (`BadDispatch` test schema uses `{ xs:string(../tag) }` on a model group child directly under root element `'choice'`, outside our `crates/dfdl-core` scope).
6. **Graft Context Graph (`graft build`):** Rebuilt cleanly (`5182` nodes, `9899` edges across `273` files).

---

## 4. Deferred Low-Risk `P1`/`P2` Items

Remaining low-priority or XSD-compiler-coupled items intentionally deferred for targeted follow-ups if needed:
- **Static SDE tightening without breaking lenient unit builders:** `P1-2` (empty `eec` `ec+ec`), `P1-3`/`P1-4` (secondary `%ES;`/`%WSP*;`/`%#d...;` validation), `P1-5` missing-`outputNewLine` SDE, `P1-19` (`literalCharacter` fixed-length / missing `nilValue` SDE), `P1-36` (`PropertyKey::is_inheritable()` vs `to_resolved_properties` alignment).
- **Polish `P2` items:** `P2-1`..`P2-4`, `P2-7`..`P2-10`, `P2-13`, `P2-14`, `P2-16`, `P2-17`, `P2-23`, `P2-24` (optional XPath functions such as `fn:translate`/`fn:normalize-space`/`fn:string-join`, ICU4X quarter localization, non-ASCII XML QName support, `ValidationMode::Full` hidden-group scoping).
