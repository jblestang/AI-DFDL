# Post-Fix Review: DFDL v1.0 Parse/Unparse Conformance Waves PU12–PU17

- **Review Date**: 2026-12-05
- **Source Audit**: [review_dfdl_core_parse_unparse_expert_20261205_092504.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_dfdl_core_parse_unparse_expert_20261205_092504.md)
- **Scope**: Sequential remediation across Waves `PU12`–`PU17` in `crates/dfdl-core` (with zero edits to `crates/dfdl-schema` and zero new entries added to `UPSTREAM_TDML_DEFECTS`).

---

## 1. Wave Completion Summary

- **Waves PU12, PU13, PU14**: Completed and verified against all 4 workspace/TDML gates with 0 warnings and 0 failures. Preserved TDML-governed `assert`/`discriminator` RSDE and `NumSeq_13a` empty sequence rules (`P0-2`/`P0-3`), as well as `TextTrimKind::PadChar` justification mapping (`P1-14`).
- **Wave PU15** (`P0-10..P0-11`, `P1-24..P1-31`, `P2-14..P2-16`): Fixed text numbers, zoned digits, patterns, and runtime number property validation in [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs), [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs), [numbers/zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs), [text/parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs), and [properties/entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs). Added `test_wave_pu15_text_numbers_patterns_zoned` in [numbers/tests.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/tests.rs).
- **Wave PU16** (`P0-12..P0-13`, `P1-32..P1-40`, `P2-18..P2-21`): Fixed IBM 390 `f32` overflow handling in [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs), binary number/calendar parsing and unparsing in [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs), [element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs), and [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs), plus ICU/XSD calendar formatting/parsing and timezone validation in [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs) and [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs). Added `test_wave_pu16_calendars` and `test_wave_pu16_binary_numbers_and_calendars`.
- **Wave PU17** (`P0-14..P0-15`, `P1-41..P1-53`, `P2-22..P2-25`):
  - **Expressions, Types & Path Resolution**:
    - Marked `DFDLErrorKind::TypeError` fatal in [error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs) (`P1-47`).
    - Stripped `'+'` on unary `-Decimal`, promoted `Float` vs `Decimal`/int comparisons to `f32` in [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs), and expanded scientific-notation doubles in `xs:decimal(...)`, validated numeric args in `fn:substring`, trimmed XML whitespace in `xs:boolean`, accepted integer `Decimal` in `dfdl:testBit`/`dfdl:setBits`, and compiled `DfdlRegex::new(&p)` in `fn:matches` in [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs) (`P1-48`, `P2-25`).
    - Updated [dfdl_expression.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest), [expr/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs), and [kernel/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/mod.rs) to allow `then(`/etc. without space before `(` and parse bare `true`/`false`/`not` as child paths (`P1-49`).
    - Fixed shadowed namespace lookups (`iter().rev()`) and non-terminal out-of-range predicate handling (`fn:count(arr[5]/child)`) in [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs) and [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs) (`P2-22`, `P2-24`), plus `!ctx.is_parsing`, `find_term_by_path`, and coercion in `eval_ovc_for_path` (`P1-44`).
    - Added `fn:not(path)` forward OVC suspension and `term_content_depends_on_bit_offset` suspension on forward `dfdl:contentLength`/`dfdl:valueLength` in [expr/eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs) (`P0-15`, `P1-45`).
  - **Unparser & Suspensions**:
    - Fixed `measure_element_content_core` in [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs) to shift only sub-byte `start_bit_offset % 8` bits (`P0-14`) and omit padding when measuring `dfdl:valueLength` on text simple elements while preserving `xs:string` truncation (`P1-42`).
    - Propagated `unparsed_start_bits` across content start, sub-unparsers, tail captures, and replays in [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs), and [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs) (`P0-15`), plus checkpoint/rollback on simple & nil prefixed sub-engines (`P2-23`).
    - Added `is_empty_element_content_unparse` OVC evaluation before `emit_initiator` (`P1-46`), `useNilForDefault` strictness (`P1-50`), partial OVC array synthesis on ordered sequences (`P1-51`), array-only uncapped `occursCountKind="parsed"` Choice branches (`P1-52`), non-empty non-represented IVC sub-group separator omission (`P1-41`), speculative tail `Read` variable state restoration & `!seg0_var_updates.is_empty()` replay (`P1-43`), and required-slot postfix separator preservation (`P1-53`).
  - Added Wave PU17 unit tests: `test_wave_pu17_unparser_suspensions_and_lengths` ([suspensions_and_edge_cases.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/suspensions_and_edge_cases.rs)) and `test_wave_pu17_expr_types_grammar_and_paths` ([casts_and_edges.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/tests/casts_and_edges.rs)).

---

## 2. TDML-Governed & Contract Preservations

1. **`P0-2` / `P0-3` / `P1-41` (`DelimitedTests.tdml::NumSeq_13a`)**: Zero-member empty statement-carrier sequences (`term_is_empty_statement_sequence`) continue to emit separators in separated sequences per Daffodil TDML expectations, while non-empty sequences/groups with no wire representation (such as IVC-only sequences) skip separators.
2. **`P1-14` (`SimpleTypes-padding`)**: Preserved `TextTrimKind::PadChar` justification mapping.
3. **`P1-28` (`zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit`)**: Preserved rejection of EBCDIC `0xA0..=0xA9` (`'y'`) in zoned digits.
4. **`P2-17` (`TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1`/`OneOnly2`)**: Preserved single-character enforcement on `textStandardDecimalSeparator` (`DFDL-13-053R`).
5. **`P0-13` (`outputValueCalc2.tdml::ovcIgnoreOVCElem`/`ovcAllowMissingOVCElem`)**: Preserved `allow_unsigned_ovc`.
6. **`P1-36` / `P2-18` / `P2-21` (`SimpleTypes.tdml`, `timeFormatting7`, `timeZoneFormats9`)**: Preserved `k=0` (`0..=24`), `'S'` millisecond truncation, `GMT±` in `'Z'`, and `calendarCenturyStart`.
7. **`P1-45` (`Functions.tdml::not_04`, `not_05`, `not_07`, `not_08`)**: Preserved `ElementState::Nil => false` and `_ => true` while suspending forward OVC references in `fn:not(path)`.
8. **`P1-49` (`dfdl-schema::test_parse_default_value_expressions_and_literals`)**: Kept `bool_literal` removed from [dfdl_expression.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest) while handling standalone `{ true }` / `{ false }` fallback in [expr/eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs) only when no infoset document, builder, schema, or OVC context is attached.
9. **`P1-52` (`SequenceGroup.tdml::nestedGroupRefs5`)**: `occursCountKind="parsed"` Choice branch capping applies only to scalar branches (`maxOccurs == Some(1)`), leaving array Choice branches uncapped.
10. **`P2-25` (`error_match.rs:222`)**: Kept `DFDLErrorKind::TypeError` and [functions.rs:1354](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1354) error behavior intact.

---

## 3. Final Verification Results (`task-35955`)

All commands ran after the final edit and completed with **exit code 0**:

- **`graft build`**: Rebuilt index — `4892 nodes, 8804 edges, 267 cards`.
- **`cargo check --no-default-features`**: Passed (`0` warnings, `0` errors).
- **`cargo clippy --workspace --all-targets -- -D warnings`**: Passed (`0` warnings).
- **`cargo test --workspace --exclude dfdl-tests`**: All crates passed (`0` failures):
  - `dfdl-benchmark`: 16 passed
  - `dfdl-core`: 428 passed
  - `dfdl-dump`: 11 passed (2 ignored)
  - `dfdl-example`: 6 lib + 7 integration + 29 ADEXP + 9 STANAG 5602 = 51 passed
  - `dfdl-jit`: 15 lib + 1 `test_dump_assembly` + 2 `test_faketdl_comparison` = 18 passed
  - `dfdl-layers`: 10 passed
  - `dfdl-payload-generator`: 20 integration tests passed
  - `dfdl-regex`: 18 passed
  - `dfdl-schema`: 188 passed
  - `dfdl-xml`: 9 lib + 4 integration = 13 passed
- **`cargo test -p dfdl-tests --release`**: `185 passed; 0 failed; 2 ignored` (including `test_apache_daffodil_official_tdml_suite ... ok`).
