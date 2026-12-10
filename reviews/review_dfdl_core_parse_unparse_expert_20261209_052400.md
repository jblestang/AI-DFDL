# DFDL Expert Conformance Review — `crates/dfdl-core` (Parse & Unparse)

- **Date:** 2026-12-09 05:24:00 +01:00
- **Scope:** `crates/dfdl-core/` only (everything related to parse & unparse in OGF DFDL v1.0, post-Waves `PU30`–`PU35`)
- **Normative Baseline:** OGF DFDL v1.0 Specification (§2, §5–§7, §9–§18, §23), W3C XSD 1.0, W3C XPath 2.0 / F&O, ICU `DecimalFormat` & `SimpleDateFormat`
- **TDML Parity Baseline:** Excludes the 14 documented intentional Apache Daffodil / DFDLSchemas TDML parity behaviors (listed at the end so they are not re-counted as defects)

---

## Executive Summary

| Domain | Scope (`crates/dfdl-core/src/`) | P0 | P1 | P2 | Total |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Domain 1** | Bitstream I/O, Encodings, BitOrder/ByteOrder, Framing, Alignment, Length Kinds & Layers | 1 | 5 | 3 | **9** |
| **Domain 2** | Parser Engine, PoU, Backtracking, Statements, Groups, Choices, Arrays & Empty Rep | 2 | 9 | 2 | **13** |
| **Domain 3** | Delimiters, Escape Schemes, Nils, Trimming, Padding & Empty/Separator Policies | 0 | 5 | 3 | **8** |
| **Domain 4** | Text Numbers, Zoned Numbers, Text Booleans, Strings, HexBinary, Rounding & Facets | 0 | 6 | 3 | **9** |
| **Domain 5** | Binary Numbers, Binary Booleans, Packed/BCD/IBM4690, IEEE/IBM Floats & Calendars | 0 | 5 | 2 | **7** |
| **Domain 6** | Unparser Orchestration, Suspensions, OVC/IVC, Variables & DFDL XPath 2.0 Expressions | 1 | 6 | 8 | **15** |
| **Total** | **All Parse & Unparse Subsystems in `dfdl-core`** | **4** | **36** | **21** | **61** |

*(Cross-domain overlap on dynamic `dfdl:separator` double-evaluation in `unparse_sequence_members` was deduplicated into `P1-15`.)*

---

## P0 Findings — Critical (4)

1. **`P0-1` (Domain 1) — Unparse prefixed-length text checks `is_sub_byte()` instead of `char_bits().is_some()`, breaking 8-bit bit-oriented encodings (`Packed8BitMsbf`, `Packed8BitLsbf`, `Packed8BitReverse`) (§11.1, §11.2, §12.3.4)**
   - **Location:** `crates/dfdl-core/src/encoding/mod.rs:529-531`; `crates/dfdl-core/src/kernel/unparser/framing.rs:705, 765, 890, 996, 1025, 1148` (contrast parse `crates/dfdl-core/src/kernel/parser/element/checks.rs:1142-1175`)
   - **Scenario:** An element with `lengthKind="prefixed"` whose `prefixLengthType` uses `X-DFDL-ISO-8859-1-8-BIT-PACKED-LSB-FIRST` (`char_bits() == Some(8)`, `required_bit_order() == Some(LSBF)`, `is_sub_byte() == false`) following a 3-bit MSBF field skips `write_sub_byte_text` and `ensure_bit_order(LSBF)` on unparse, silently emitting raw MSBF bytes at an unaligned bit offset instead of switching bit order / raising the §11.2 byte-boundary RSDE.
   - **Fix:** Replace `eff_enc.is_sub_byte()` with `eff_enc.char_bits().is_some()` (or `if let Some(cb) = eff_enc.char_bits()`) in `write_prefix_text_segment`, `measure_prefix_text_wire_len`, and `write_prefix_length_desc`.

2. **`P0-2` (Domain 2) — `occursCountKind="stopValue"` is not ignored on scalar elements (`minOccurs="1" maxOccurs="1"`) (§16.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:245, 364-375, 421-425`
   - **Scenario:** Under an inherited `<dfdl:format dfdl:occursCountKind="stopValue"/>`, a scalar `<xs:element name="hdr" type="xs:string"/>` (`minOccurs="1" maxOccurs="1"`, no `occursStopValue`) passes `validate_schema_ir`, but runtime parsing treats it as an unbounded stop-value array (`max_occurs = usize::MAX`, `is_stop_value = true`, `min_occurs = 0`) and fails with `"Parse Error: Stop value not found for element 'hdr'"`.
   - **Fix:** Exempt `is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1)` for `OccursCountKind::StopValue` identically to `OccursCountKind::Parsed` (`max_occurs = 1`, `is_stop_value = false`, `min_occurs = 1`).

3. **`P0-3` (Domain 2) — `InfosetBuilder::current_path_for_element` drops namespace (`Unprefixed`) and array index predicate (`None`), breaking `./child` and `.` statements on repeating complex and qualified elements (§7.3, §7.4, §7.7.3, §23.2)**
   - **Location:** `crates/dfdl-core/src/infoset/tree/mod.rs:502-518`; `crates/dfdl-core/src/infoset/tree/query.rs:312-363, 422-446`; callers `crates/dfdl-core/src/kernel/parser/element/checks.rs:403, 614`, `crates/dfdl-core/src/kernel/parser/mod.rs:674`
   - **Scenario:** (1) On repeating complex element `rec[2]` with `<dfdl:assert test="{ ./v gt 0 }"/>`, `current_path_for_element(Some("rec"))` returns `/root/rec` without `[2]`, causing `./v` to abort with fatal SDE `"Path step 'rec' ambiguous: matched 2 elements"`. (2) On qualified `<tns:rec>` with no default `xmlns`, `StepTarget::Unprefixed("rec")` fails to match `<tns:rec>` under all `unqualifiedPathStepPolicy` modes, raising a fatal RSDE (`does not exist`).
   - **Fix:** For post-parse statement evaluation, construct the final `PathStep` from `self.last_child_element()` (using `StepTarget::Clark` when `namespace.is_some()` and setting `index_predicate: Some(occ_count)` when multiple matching siblings exist).

4. **`P0-4` (Domain 6) — Eager forward OVC evaluation (`eval_ovc_for_path`) bypasses intervening `dfdl:setVariable` / `dfdl:newVariableInstance` and permanently poisons `VariableState::Defined -> Read` (§7.7.1, §7.8, §17)**
   - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:944-1023` (call sites `navigation.rs:1488, 1543, 1595, 1621`; `expr/eval/mod.rs:910`; `unparser/element/validation.rs:1714`)
   - **Scenario:** In a sequence `[a (OVC="{ ../c + 1 }"), b (setVariable v=20), c (OVC="{ $v }")]` with default `v=10`, unparsing `a` calls `eval_ovc_for_path("../c")` on the live `ctx.variable_map`, reads stale default `10`, flips `$v` from `Defined` to `Read`, emits wrong `a = 11` (instead of `21`), and makes `b`'s `setVariable` fail with a spurious SDE (`State was: VariableRead`). Same mis-evaluation when `c` lies inside an unentered `newVariableInstance` scope.
   - **Fix:** In `eval_ovc_for_path`, when `ctx.unparsed_start_bits.is_some()` (live unparse) and the target is not yet in `ctx.ovc_values`, return `None` (forcing standard OVC suspension) whenever the target OVC AST references any variable or `dfdl:property`, or when the target/intervening scopes declare `new_variable_instances_compiled`.

---

## P1 Findings — High (36)

### Domain 1 — Bitstream I/O, Encodings, Framing, Length Kinds & Layers (5)

1. **`P1-1` — `lengthKind="pattern"` ignores `encodingErrorPolicy="error"` on regex non-match or 0-length match (§11.2.1, §12.3.5)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:902-928` (contrast `evaluate_pattern_match` at `checks.rs:88-103, 147-166`)
   - **Scenario:** With `lengthKind="pattern"`, `lengthPattern="[a-z]+"` (or `"[a-z]*"`), `encoding="UTF-8"`, `encodingErrorPolicy="error"`, and malformed input `[0xFF, b'a']`, regex returns `None`/`Some(0)` and `checks.rs:902-928` silently returns `Ok(Some(0))` instead of raising `DFDLErrorKind::Parse`.
   - **Fix:** Mirror `evaluate_pattern_match`: on `None` or `Some(0)` with non-empty input and `encoding_error_policy_error`, inspect character 0 (`first_sub_byte_unmapped == Some(0)` or `has_malformed_input(&bytes[..first_char_end], &eff_encoding)`) and return `DFDLErrorKind::Parse`.

2. **`P1-2` — `evaluate_pattern_match` (pattern asserts/discriminators) ignores `encoding.required_bit_order()` for bit-oriented encodings (§11.1, §11.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:49-76` (contrast `checks.rs:777-786, 834-836`)
   - **Scenario:** Pattern discriminator `testPattern="AB"` with `encoding="X-DFDL-HEX-LSBF"` on `[0xBA]` reads nibbles in MSBF order (`"BA"` instead of `"AB"`), picking the wrong choice branch and skipping §11.2 byte-boundary RSDE enforcement.
   - **Fix:** Call `self.ensure_bit_order(bo)?` when `encoding.required_bit_order()` differs from `prev_bo` and restore `prev_bo` after rollback.

3. **`P1-3` — `read_prefix_length_desc` ignores `desc.text_number_pattern` on parse (parse/unparse asymmetry) (§12.3.4, §13.6)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:1321-1348` (contrast unparse `crates/dfdl-core/src/kernel/unparser/framing.rs:728-752`)
   - **Scenario:** A text `prefixLengthType` with `textNumberPattern="L000"` or `"#,##0"` unparses `"L005"` / `"1,000"`, but parse calls `trimmed.parse::<i64>()` directly and fails with `Parse Error: Invalid text prefix length`.
   - **Fix:** When `radix == 10` and `desc.text_number_pattern` is `Some(pat)`, parse via `numbers::parse_strict_int_i64` / `parse_lax_decimal_int_i64` before falling back.

4. **`P1-4` — `enclosing_complex_elements` records static `term.properties.encoding` instead of dynamic `self.eff_encoding(&term.properties)` (§11.2, §18.5)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:2253-2266`; consumer `crates/dfdl-core/src/expr/eval/mod.rs:748-793`
   - **Scenario:** A complex element with dynamic `encoding="{ ../enc }"` evaluating to `UTF-16BE` (static default `UTF-8`) and `lengthKind="prefixed"` (`8` bytes) causes `dfdl:contentLength(.., 'characters')` inside a child to return `8` instead of `4`.
   - **Fix:** Push `self.eff_encoding(&term.properties)` at `occurrence.rs:2263`.

5. **`P1-5` — Layer unparse sub-engine fails to propagate `sequence_depth`, `measuring_length`, and `suppress_stop_value_side_effects` (§12, Layers)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:964-984` (contrast `unparser/mod.rs:1902-1903, 2408-2409`, `element/mod.rs:81-82`)
   - **Scenario:** A layered sequence nested inside an outer sequence containing an OVC element referencing a later sibling aborts with a false `"Circular dependency / suspension deadlock"` because `sub_unparser.sequence_depth` resets to `0`; measuring `contentLength`/`valueLength` over a layered sequence fails because `measuring_length` resets to `false`.
   - **Fix:** Copy `measuring_length`, `sequence_depth`, and `suppress_stop_value_side_effects` onto `sub_unparser` at `unparser/mod.rs:968-983`.

### Domain 2 — Parser Engine, PoU, Backtracking, Statements, Groups, Choices & Arrays (9)

6. **`P1-6` — `evaluate_asserts` propagates non-fatal expression errors instead of recording a recoverable error when `failureType="recoverableError"` (§7.3.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:645-670`
   - **Scenario:** `<dfdl:assert failureType="recoverableError" test="{ (1 div .) gt 0 }"/>` on `"0"` (or missing optional node) hits `?` at line 663 and aborts/backtracks the parse instead of recording a `DFDLErrorKind::Validation` diagnostic and continuing.
   - **Fix:** Under `FailureType::RecoverableError`, catch non-fatal `Err(e)` from `eval_expr` / `eval_xpath_ebv`, push a `DFDLErrorKind::Validation` error into `self.validation_errors`, and continue.

7. **`P1-7` — `occursCountKind="stopValue"` with `maxOccurs="unbounded"` breaks at EOF before matching `%ES;` stop value (§16.1.5)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:1021-1030` (contradicts `at_es_stop_eof` at `588-591`)
   - **Scenario:** Delimited `stopValue="%ES;"` unbounded array with `terminator=","`, `documentFinalTerminatorCanBeMissing="yes"` on `"a,"` breaks after item 1 because `L1022` omits `!is_stop_value`, failing at `L1255` with `"Stop value not found"`.
   - **Fix:** Guard the EOF break disjunct at `element/mod.rs:1022` with `!is_stop_value && (...)`.

8. **`P1-8` — `maxOccursBounds` tunable checked before parsing next speculative occurrence or stop value, rejecting valid arrays of length `== bound` (§16.1, §14.3.2, §2.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:615-624`; `crates/dfdl-core/src/kernel/parser/element/unordered.rs:288-296`
   - **Scenario:** `max_occurs_bounds = Some(3)` on `"1,2,3,STOP"` (`stopValue="STOP"`) or `"1,2,3;"` (`parsed`) or unordered `"a,a,a,b"` errors at `count == 3` before reading the stop value / terminator / sibling `b`.
   - **Fix:** For speculative/stop-value occurrences, enforce `count >= bound` only after a non-stop `(bound + 1)`-th occurrence actually succeeds (keeping the pre-loop check only for deterministic `Fixed`/`Expression` counts).

9. **`P1-9` — `self.current_props` is not updated for element members of ordered or unordered sequences, breaking `dfdl:property()` in element property expressions (§23.5.2.3)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:2563-2580`; `crates/dfdl-core/src/kernel/parser/element/unordered.rs:313-324`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:138-214`
   - **Scenario:** Element inside a sequence calling `dfdl:property('byteOrder')` inside its own `initiator`, `terminator`, `encoding`, etc. reads the enclosing sequence's properties instead of its own because `parse_element_with_separators` bypasses `parse_term_inner_with_parent:949`.
   - **Fix:** Save and restore `self.current_props = Some(&term.properties)` in `parse_element_with_separators`, `parse_single_unordered_element_occurrence`, and `parse_single_element_occurrence_with_stop`.

10. **`P1-10` — `separatorSuppressionPolicy="trailingEmpty"` over-consumes trailing separators (double-counted slots + stealing shared outer separator) (§14.2.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:1449-1477, 2580-2595, 2846-2863`; `crates/dfdl-core/src/kernel/parser/element/mod.rs:1000-1016`
    - **Scenario:** (1) Infix `,` `trailingEmpty` sequence `(a[1..1], b[0..1])` accepts illegal `"hello,,"` (3 slots) because `b` leaves the 1st `,` consumed while returning `count = 0`, and `mod.rs:2853` computes `tail_slots = 1 - 0 = 1` and consumes the 2nd `,`. (2) Nested infix `,` `trailingEmpty` sequence inside outer infix `,` sequence steals the outer separator before sibling `c` because `mod.rs:1449` omits `!outer_shares_sep` (present at `L1440` for `TrailingEmptyStrict`).
    - **Fix:** Return `(occurrences_parsed, slots_processed)` from `parse_element_with_separators` to compute `tail_slots = max.saturating_sub(slots_processed)`, and guard `mod.rs:1449` with `&& !outer_shares_sep`.

11. **`P1-11` — `emptyElementParsePolicy="treatAsAbsent"` fails to suppress `dfdl:useNilForDefault="yes"` on empty simple elements (§9.4.2.2, §13.2.1, §13.15)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:2107-2114, 2135-2142`; `crates/dfdl-core/src/kernel/parser/element/mod.rs:512-515, 949-955`
    - **Scenario:** A nillable simple element with `useNilForDefault="yes"` and `emptyElementParsePolicy="treatAsAbsent"` emits `xsi:nil="true"` on empty input instead of treating the element as absent (unlike `elem.default_value` right below).
    - **Fix:** Add `&& term.properties.empty_element_parse_policy != EmptyElementParsePolicy::TreatAsAbsent` to both `use_nil_for_default` checks in `occurrence.rs`.

12. **`P1-12` — `choiceLengthKind="explicit"` pre-check bypasses branch pattern discriminators / `initiatedContent` and miscomputes character length for dynamic `encoding` (§15.1.1, §15.1.2, §9.5.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:1771-1804, 1903-1937`
    - **Scenario:** (1) Branch 1 with `discriminator testKind="pattern"` (or `initiatedContent="yes"`) and `length="10"` inside `choiceLength="4"` is skipped before running its discriminator/initiator, wrongly backtracking to Branch 2. (2) Dynamic `encoding="{ ../enc }"` (runtime ASCII, static UTF-16BE) with `length="4" lengthUnits="characters"` is falsely rejected as `64 > 32` bits.
    - **Fix:** Restrict or remove the static pre-check whenever a branch has pattern statements, `initiatedContent`, dynamic `encoding_prop`, or variable-width encoding, relying on the runtime `bit_limit` and post-parse check.

13. **`P1-13` — Missing `dfdl:initiatedContent="yes"` SDE validation in `validate_schema_ir` and nillable runtime bypass (§14.3.1, §15.1.1)**
    - **Location:** `crates/dfdl-core/src/schema/builder.rs:930-939, 981-996`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:417-1720, 1907-1920`; `crates/dfdl-core/src/kernel/parser/element/mod.rs:385-407`
    - **Scenario:** A nillable branch/member (`nilValue="NIL"`, `nilValueDelimiterPolicy="none"`) inside an `initiatedContent="yes"` group with no `dfdl:initiator` silently succeeds on `"NIL"` instead of raising SDE.
    - **Fix:** Validate in `validate_schema_ir` that every represented direct member/branch of an `initiatedContent="yes"` group defines a non-empty `initiator_prop`, and check `parent_initiated_content` in `occurrence.rs` before the nillable short-circuit.

14. **`P1-14` — Premature variable rollback on mandatory (`count < min_occurs`) element failure in separated sequences breaks enclosing §9.5.2 on-error discriminators (§9.5.2, §7.7.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:1202-1209` vs `1242-1250` (contrast `kernel/parser/mod.rs:2683-2689`)
    - **Scenario:** In a choice branch with `<xs:sequence dfdl:separator=",">` and `<dfdl:discriminator test="{ $seen eq 1 }"/>`, a mandatory complex element executes `setVariable seen=1` on child 1 and fails on child 2; `element/mod.rs:1204` rolls back `variable_map` before the branch's §9.5.2 discriminator runs, causing erroneous backtracking.
    - **Fix:** Roll back `variable_map` at `element/mod.rs:1202-1209` only when `is_occurrence_pou || is_stop_value`; on mandatory failure (`count < min_occurs`), defer variable rollback to the enclosing PoU.

### Domain 3 — Delimiters, Escape Schemes, Nils, Trimming, Padding & Empty/Separator Policies (5)

15. **`P1-15` — Dynamic `dfdl:separator` expression is double-parsed as expression syntax during unparse and skips entity validation after suspension (§6.3.1, §14.2, §23.1)** *(deduplicated with Domain 6)*
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1499-1580, 4069-4089`; `crates/dfdl-core/src/kernel/unparser/framing.rs:216-275, 397-408`
    - **Scenario:** `dfdl:separator="{ '{' }"` crashes with spurious SDE (`UnterminatedExpression`), `dfdl:separator="{ '{1}' }"` re-evaluates to `"1"`, `dfdl:separator="{ '{{' }"` strips a `{`, and suspended dynamic `"{ '%WSP*;' }"` bypasses `validate_dfdl_property_entities_evaluated`.
    - **Fix:** Validate evaluated dynamic separators once via `validate_dfdl_property_entities_evaluated("separator", &evaluated)?`, track `sep_is_evaluated: bool` in `SequenceUnparseArgs`, and write already-evaluated delimiters via a direct helper that skips `PropertySyntax::parse`.

16. **`P1-16` — Absent optional `occursCountKind="parsed"` element (`minOccurs="0"`) emits phantom separator on unparse (§14.2.3, §16.1.3)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1793-1857, 1968-2095`
    - **Scenario:** In an infix `,` `trailingEmpty`/`trailingEmptyStrict` sequence `[a(1..1), b(0..1, parsed), c(1..1)]`, infoset `<a>1</a><c>3</c>` (`b` absent) fails the `el.min_occurs > 0` check at `L1799`, falls through `emit_omitted_implicit_slots` (`Ok(false)`), and emits a bogus separator (`"1,,3"` instead of `"1,3"`).
    - **Fix:** Drop `&& el.min_occurs > 0` from the outer `OccursCountKind::Parsed` guard at `groups.rs:1795-1812` (keeping `if el.min_occurs > 0` inside for the validation diagnostic) so any non-hidden, non-OVC `Parsed` element with `children_count == 0` `continue`s without emitting a separator.

17. **`P1-17` — `TermKind::GroupRef` does not push its own `dfdl:terminator` onto `active_delimiters` during unparse (§12.2, §13.2.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:1170` (contrast `unparser/mod.rs:1109-1142` for `Choice` and `kernel/parser/mod.rs:2225-2237`)
    - **Scenario:** `<xs:group ref="G" dfdl:terminator=";"/>` containing a delimited string with an escape scheme fails to escape `;` on unparse (`"a;b;"`), breaking round-trip parse and bypassing escape/terminator conflict SDE checks.
    - **Fix:** Save `self.active_delimiters.len()`, push `GroupRef`'s terminator tokens before recursing into `*target_id`, and truncate afterward (mirroring `TermKind::Choice`).

18. **`P1-18` — `unparse_bounded_nil_bytes` miscomputes target byte length for `lengthKind="implicit"` and `lengthKind="delimited"|"pattern"|"endOfParent"` (§12.3.3, §13.2.1, §13.15)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:2856-2863, 2875-2914`
    - **Scenario:** (1) `xs:string` with `lengthKind="implicit"`, `lengthUnits="bytes"`, `maxLength="4"`, `encoding="UTF-16BE"` pads nil to `8` bytes instead of `4`. (2) Text `lengthKind="delimited"` element with `minLength="4"` / `textOutputMinLength="4"`, `encoding="UTF-16BE"`, `lengthUnits="bytes"` pads nil to `4` bytes instead of `4` characters (`8` bytes).
    - **Fix:** Honor `props.length_units` for `LengthKind::Implicit` (`L2856-2863`), and measure `min_len` in characters (`min_len * char_width`) for text `Delimited | Pattern | EndOfParent` (`L2902-2910`).

19. **`P1-19` — Delimiter visibility across bounded ancestors and literal `{...}` delimiters mishandled in `seed_measurement_active_delimiters` and `apply_escape_scheme_for_elem` (§12.2, §6.3.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1463-1466, 1512-1566`; `crates/dfdl-core/src/expr/eval/navigation.rs:133-232`
    - **Scenario:** (1) `seed_measurement_active_delimiters` fails to clear `active_delimiters` at bounded complex (`Explicit`/`Prefixed`/`Pattern`) and `choiceLengthKind="explicit"` ancestors, causing `valueLength`/`contentLength` to over-escape outer delimiters. (2) `navigation.rs:141-153` calls `is_expression` on already-unescaped `DfdlProp::Constant("{hello}")` (from `dfdl:terminator="{{hello}"`), misclassifying it as an expression. (3) `navigation.rs:185-229` fails to stop at `choiceLengthKind="explicit"` and wrongly stops at `LengthKind::EndOfParent`.
    - **Fix:** Clear `active_delimiters` at bounded complex and explicit-length choice ancestors in `validation.rs`; pass `Option<&DfdlProp<String>>` in `navigation.rs`, stop at `choiceLengthKind="explicit"`, and allow `LengthKind::EndOfParent` to inherit outer delimiters.

### Domain 4 — Text Numbers, Zoned Numbers, Text Booleans, Strings, HexBinary & Facets (6)

20. **`P1-20` — Zoned text number parsing ignores `textNumberCheckPolicy` (rejects lax positive overpunch on unsigned types; accepts strict unpunched digits on signed EBCDIC/`asciiTranslatedEBCDIC`) (§13.6.2, §13.6.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/zoned.rs:223-337`; `crates/dfdl-core/src/kernel/parser/text/zoned.rs:24-45`
    - **Scenario:** (1) `xs:unsignedInt` with `textNumberCheckPolicy="lax"`, `textNumberPattern="0000+"`, `textZonedSignStyle="asciiTranslatedEBCDIC"` fails on valid `"012A"` (`+121`). (2) Signed `xs:int` with `textNumberCheckPolicy="strict"` accepts unpunched `"1234"` instead of raising Parse Error.
    - **Fix:** Pass `props.text_number_check_policy` to `parse_zoned_number`: reject `saw_overpunch_sign` on unsigned only under `Strict`, and require `saw_overpunch_sign` on signed EBCDIC/`asciiTranslatedEBCDIC` under `Strict`.

21. **`P1-21` — Lax text number parsing treats all single-quoted pattern affixes (`'USD'`, `'#'`, `'+'`, `''`) as optional (§13.6.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:333-351` (`affix_is_lax_optional`)
    - **Scenario:** Under `textNumberCheckPolicy="lax"` with `textNumberPattern="'USD'0"`, `"0'kg'"`, `"'+'"0`, or `"''0"`, input `"42"` (missing mandatory literal affix) spuriously parses as `42`.
    - **Fix:** In `affix_is_lax_optional`, return `false` for `''` regardless of `in_quote`, and return `false` for any non-whitespace char inside `'...'`.

22. **`P1-22` — Lax text number parsing trims outer whitespace before affix matching, breaking patterns whose affixes start/end with whitespace (§13.6.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:1075, 1094-1099`; `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:367, 392-399`
    - **Scenario:** Under `textNumberCheckPolicy="lax"`, `textTrimKind="none"`, `textNumberPattern="  $0"`, valid input `"  $42"` (or `"  $Infinity"`) fails because `s.trim()` strips `"  "` before affix matching.
    - **Fix:** When pattern affixes contain whitespace under lax mode, attempt `resolve_pattern_affixes_and_sign` on the untrimmed slice first before falling back to `clean.trim()` (preserving `WhiteSpace.tdml::whiteSpaceDuringLax` parity).

23. **`P1-23` — `validate_unparse_value` silently accepts non-XSD float strings (`"Infinity"`, `"inf"`, `"nan"`) and incompatible `DfdlValue` variants for `xs:float`, `xs:double`, and `xs:hexBinary` (§5.1, §13.6, §13.14)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:675-834` (called via `unparser/mod.rs:1976-2003`)
    - **Scenario:** `DfdlValue::String("Infinity")` passes Rust's `str::parse::<f64>()` and bypasses `textStandardInfinityRep`; `DfdlValue::Boolean(true)` or `Date(...)` for `xs:float`/`xs:double`/`xs:hexBinary` returns `Ok(())`.
    - **Fix:** Require `is_valid_xsd_float_lexical(trimmed)` for string floats/doubles and add explicit `else` rejection arms (`DFDLErrorKind::Unparse`) for incompatible `DfdlValue` variants on `Float`, `Double`, and `HexBinary`.

24. **`P1-24` — Double-parsing of `textStandardDecimalSeparator` / `textStandardGroupingSeparator` raises spurious SDE for literal `'{'` (`"{{"` or `"%#x7B;"`) (§13.6, §23.4)**
    - **Location:** `crates/dfdl-core/src/expr/properties/resolution/number_text.rs:451-503, 713-722, 739-741`
    - **Scenario:** `dfdl:textStandardDecimalSeparator="{{"` or `"%#x7B;"` decodes to `"{"`, then `DfdlProp::parse_str("{")` parses it a second time and aborts with `Unterminated DFDL expression`.
    - **Fix:** Return `DFDLResult<DfdlProp<String>>` directly from `resolve_single_char_sep` via a single `DfdlProp::parse_with` call.

25. **`P1-25` — `xs:hexBinary` with `lengthKind="endOfParent"` and byte/character `lengthUnits` silently drops trailing `<8` bits instead of raising a Parse Error (§13.4, §13.14, §12.3.8)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:982-988, 998-1001`
    - **Scenario:** After a 5-bit field in a 1-byte parent, an `endOfParent` `xs:hexBinary` (`lengthUnits="bytes"`) swallows `read_binary_bits(8)`'s error via `while let Ok(b)` and silently drops the 3 remaining bits (inconsistent with the adjacent `Delimited` branch at `L1003-1006`).
    - **Fix:** Replace both `while let Ok(b) = self.read_binary_bits(8)` loops with `while !self.reader.is_eof() { let b = self.read_binary_bits(8)? as u8; try_push(&mut bytes, b)?; }`.

### Domain 5 — Binary Numbers, Binary Booleans, Floats & Text/Binary Calendars (5)

26. **`P1-26` — `LengthKind::EndOfParent` misclassified as static `SchemaDefinition` instead of runtime `Parse` Error on packed/BCD/IBM4690 numbers & binary calendars (§2.3, §12.3.8, §13.7, §13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:165-177, 542-548`
    - **Scenario:** Packed/BCD/IBM4690 element with `lengthKind="endOfParent"` inside a parent leaving 5 bits (or 4 bits for `packed`, or 0 bits for packed calendar) raises a non-backtrackable `SchemaDefinition` error instead of a backtrackable `Parse` error.
    - **Fix:** Include `props.length_kind == LengthKind::EndOfParent` in `runtime_or_prefixed_len` at `binary.rs:165-167` and `542-543`.

27. **`P1-27` — Unparsing malformed or out-of-range calendar infoset values silently fabricates `1970-01-01T00:00:00` or corrupt digits instead of returning `Unparse` Error (§13.11, §13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:546-645`; `crates/dfdl-core/src/kernel/unparser/element/binary.rs:1054-1071`
    - **Scenario:** Unparsing `Date("not-a-date")` emits `"1970-01-01"`, `Date("2024-02-30")` / `Time("25:99:99")` emits invalid calendar values, `Time("12:30:00+99:00")` drops `+99:00`, and BCD `"HHmmss"` on `"12:XX:45"` writes `0x00 0x12 0x45`.
    - **Fix:** Validate date/time component syntax, Gregorian/clock bounds (preserving `24:00:00[.0*]`), and timezone suffixes in `format_calendar_with_pattern_opts` (returning `DFDLErrorKind::Unparse` on failure), and guard the `"HHmmss"` fast-path in `collect_binary_calendar_digits` on valid numeric `HH`/`MM`/`SS` bounds.

28. **`P1-28` — Explicit US `* Standard Time` names erroneously apply DST (`DstRule::Us`), and `* Daylight Time` names are unrecognized (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:72-84`; `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1734-1745, 2114-2124`
    - **Scenario:** Parsing `"2023-07-15T12:00:00 Eastern Standard Time"` with `calendarObserveDST="yes"` produces `-04:00` (EDT) instead of `-05:00` (EST), and `"2023-07-15T12:00:00 Eastern Daylight Time"` fails with Parse Error.
    - **Fix:** Map `"Eastern/Central/Mountain/Pacific Standard Time"` to `DstRule::None`, add `"* Daylight Time"` entries (`-240/-300/-360/-420`, `DstRule::None`), and add them to `MULTI_WORD_TZS`.

29. **`P1-29` — `validate_calendar_time_zone` / `parse_tz_offset_minutes` accepts malformed offsets (`"UTCZ"`, `"GMTZ"`, `"+005"`, `"+005:00"`) that fail inconsistently at parse time (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:250-295, 474-483`; `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1720-1733, 1837-1856, 2433-2436`
    - **Scenario:** `calendarTimeZone="UTCZ"` or `"+005"` passes `validate_calendar_time_zone` but fails in `normalize_calendar_tz_for_date_at`, turning valid input into a `Parse Error` under `explicit` or late `SDE` under `implicit`.
    - **Fix:** In `parse_tz_offset_minutes`, accept `"Z"` only when no `"UTC"`/`"GMT"` prefix was stripped, require `1..=2` hour digits, and align `validate_calendar_time_zone` with `normalize_calendar_tz_for_date_at` (verifying `SimpleTypes.tdml` `-00:00` expectations if tightened).

30. **`P1-30` — `parse_binary_value` missing `LengthKind::Pattern` guard for binary numbers, booleans, floats, and packed/BCD/IBM4690 calendars when `encoding` is dynamic (§12.3.5, §13.7–§13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:412-433, 1242, 1284-1310` (contrast unparse `unparser/element/binary.rs:174-183, 1128-1133`)
    - **Scenario:** With `lengthKind="pattern"` and dynamic `encoding="{ ../enc }"`, `validate_schema_ir` skips its static check and `parse_binary_value` silently parses binary numbers/booleans/floats/packed calendars instead of raising SDE.
    - **Fix:** Add an upfront `LengthKind::Pattern && !matches!(simple_type, String | HexBinary)` `SchemaDefinition` guard in `parse_binary_value`.

### Domain 6 — Unparser Orchestration, Suspensions, OVC/IVC, Variables & DFDL XPath 2.0 Expressions (6)

31. **`P1-31` — Leading dynamic separator suspension bundles the following element into the same suspension, deadlocking when that element sets the separator's variable (§14.2, §17)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:978-1070, 1973-2015, 2431-2472, 3499-3538, 3735-3783, 3905-4010, 4446-4455`
    - **Scenario:** In `<xs:sequence dfdl:separator="{ $s }" dfdl:separatorPosition="infix">` with `[a="1", b="2" (setVariable s=","), c="3"]` (`$s` Undefined), the separator before `b` suspends and captures `b` inside the suspended segment, preventing `b`'s `setVariable` from running during tail capture and triggering a false suspension deadlock.
    - **Fix:** Emit a separator-only suspended segment when `write_sequence_separator` suspends and begin tail capture at the current element (`idx`/`m_idx`) so `b` executes in the tail and resolves `$s`.

32. **`P1-32` — `dfdl:valueLength` on explicit-length binary `xs:hexBinary` with `dfdl:outputValueCalc` includes unused `fillByte` padding (§23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:1185-1244`; `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1729-1820`
    - **Scenario:** Binary `xs:hexBinary` with `lengthKind="explicit"`, `length="10"`, `lengthUnits="bytes"`, `outputValueCalc="{ xs:hexBinary('AABB') }"` returns `10` instead of `2` for `dfdl:valueLength(..., 'bytes')` because `validation.rs:1730` only strips padding for `Representation::Text`.
    - **Fix:** When `!include_element_unused && st == DfdlSimpleType::HexBinary` in `measure_element_content_core`, measure unpadded `HexBinary` bytes directly (or clear explicit length before serializing).

33. **`P1-33` — `measure_element_content_core` omits `dfdl:newVariableInstance` on measured elements, and `unparsed_start_bits` stores pre-prefix offset for `lengthKind="prefixed"` complex elements (§7.8, §12.3.4, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1643-1697`; `crates/dfdl-core/src/kernel/unparser/mod.rs:1817-1818, 1948-1960, 2510-2532`
    - **Scenario:** (1) `dfdl:contentLength(../body, 'bytes')` on a complex element declaring `<dfdl:newVariableInstance>` fails to bind that variable scope when measuring children. (2) A 4-bit-prefixed complex element containing a byte-aligned `xs:int` records bit `0` instead of bit `4` in `unparsed_start_bits`, causing `dfdl:contentLength(../e, 'bits')` to miss the 4 alignment fill bits (`32` instead of `36`).
    - **Fix:** Execute (and pop) `execute_new_variable_instances(term)` in `measure_element_content_core`, and update `self.unparsed_start_bits` to post-prefix `actual_start_bit` at `unparser/mod.rs:2513` (and `1948-1960`).

34. **`P1-34` — `branch_matches_element_visited` stops at leading `dfdl:hiddenGroupRef` or IVC-only nested sequences during Choice unparse dispatch (§14.5, §15.1.3)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:202-265, 273-327`
    - **Scenario:** A `<xs:choice>` branch whose sequence begins with a `dfdl:hiddenGroupRef` (containing e.g. `occursCountKind="expression"` or IVC) or an IVC-only nested sequence stops scanning before reaching the first real infoset child, failing unparse with `Unparse Error: Found next element ..., expected one of branches`.
    - **Fix:** Skip hidden group members (`term.properties.is_hidden`) and IVC-only sequences in `branch_matches_element_visited` while preserving `branch_can_be_empty_visited` semantics for non-hidden empty choice branches.

35. **`P1-35` — Required hidden simple `xs:string`/`xs:hexBinary` arrays (`minOccurs > 1`) without default/OVC silently emit empty values, and `ElementState::NoValue`/`Absent` ignores `default`/`fixed` for `xs:string`/`xs:hexBinary` (§9.4.2.2, §14.5)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1876-1895`; `crates/dfdl-core/src/kernel/unparser/mod.rs:2119-2142`
    - **Scenario:** (1) Hidden `xs:string` with `minOccurs="2" maxOccurs="2"` and no default/OVC/nil-default silently emits `""` instead of `Unparse Error` (inconsistent with `minOccurs="1"` at `mod.rs:601-608`). (2) `xs:string`/`xs:hexBinary` with `default="ABC"` entering `mod.rs:2124` in `NoValue`/`Absent` emits `""`/`[]` before checking `eff_default`.
    - **Fix:** Error in `groups.rs:1889-1892` for required hidden simple arrays without default/OVC/nil-default; check `eff_default` before empty-string/hexBinary fallback for `NoValue | Absent` at `mod.rs:2124-2133`.

36. **`P1-36` — `lookup_path_map` and `count_ovc_matches` fall back to `norm_str` and `strip_path_namespaces`, violating `unqualifiedPathStepPolicy="defaultNamespace"` and explicit namespace prefixes on OVC / `unparsed_start_bits` lookups (§23.2)**
    - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:800-827, 1353-1397`
    - **Scenario:** With unqualified `"/root/x"` in `ovc_values`, `../x` under `DefaultNamespace` (`xmlns="urn:ns2"`) or explicitly prefixed `../ns2:x` under any policy falls through to `norm_str`/`strip_path_namespaces` and erroneously matches `"/root/x"`.
    - **Fix:** Remove the `strip_path_namespaces` fallback from `lookup_path_map` and `count_ovc_matches`, and restrict the `norm_str` fallback to non-`DefaultNamespace` unprefixed paths without Clark qualifiers.

---

## P2 Findings — Medium (21)

1. **`P2-1` (Domain 1) — `Packed8BitReverseEncoding::encode_text_string` uses uninverted `b'?'` (`0x3F`, decoding as `'À'`) instead of `sub_byte_replacement_code()` (`0`) (§11.2.1)**
   - **Location:** `crates/dfdl-core/src/encoding/sub_byte/packed_8bit_reverse.rs:45-55` vs `98-102`
   - **Fix:** Align `encode_text_string` to use `self.sub_byte_replacement_code() as u8` consistently with `write_sub_byte_text`.

2. **`P2-2` (Domain 1) — `BitReader::read_bytes` is non-atomic on EOF when unaligned without `bit_limit` (§11)**
   - **Location:** `crates/dfdl-core/src/io/bitstream.rs:439-463`
   - **Fix:** Guard `if total_bits > self.available_bits()` before consuming bytes in the unaligned loop so failed reads leave reader state unchanged.

3. **`P2-3` (Domain 1) — Layer parse `BitReader` uses static `term.properties.byte_order` instead of `self.eff_byte_order(&term.properties)` (§11.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:1301` (contrast unparse `unparser/mod.rs:958`)
   - **Fix:** Pass `self.eff_byte_order(&term.properties)` to the layer sub-reader.

4. **`P2-4` (Domain 2) — Unordered sequence does not check that required non-element group members (`Sequence`/`Choice`/`GroupRef`) occurred (§14.3, §9.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/unordered.rs:571-576, 654-715`
   - **Fix:** Require `counts[idx] >= 1` for non-element members where `self.schema.term_requires_representation(member_id)` is `true`.

5. **`P2-5` (Domain 2) — `schema/builder.rs` `occursStopValue` validation accepts DFDL expressions `{...}` and permits `%ES;` on non-string/non-hexBinary types (§16.1.5)**
   - **Location:** `crates/dfdl-core/src/schema/builder.rs:714-749`
   - **Fix:** Reject `PropertySyntax::Expression(_)` as `SchemaDefinition` at `L718`, and restrict `%ES;` at `L725` to `DfdlSimpleType::String | DfdlSimpleType::HexBinary`.

6. **`P2-6` (Domain 3) — `separatorSuppressionPolicy="anyEmpty"` suppresses required zero-length complex elements only for `postfix`, not `prefix`/`infix` (§14.2.3 Table 52)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:2519-2541, 3578-3600, 4347-4361`
   - **Fix:** Apply `!is_required || allow_req_complex_any_empty` uniformly across `Prefix`, `Infix`, and `Postfix` for `AnyEmpty`.

7. **`P2-7` (Domain 3) — `delim_starts_with_char` compares `%#rXX;` against Unicode code points instead of encoded bytes (§6.3.1.4, §13.2.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/delimiters/mod.rs:658-716`; callers `text/read_payload.rs:1745-1773`, `unparser/mod.rs:1592`
   - **Fix:** Pass `encoding: &EncodingKind` into `delim_starts_with_char` and compare `DelimToken::RawByte` against the first encoded wire byte of `ch` in `encoding`.

8. **`P2-8` (Domain 3) — Whitespace-only `dfdl:nilValue` under `nilKind="literalValue"` is not rejected as a Schema Definition Error (§6.3.2, §13.15 Table 49)**
   - **Location:** `crates/dfdl-core/src/expr/properties/resolution/nil.rs:131-138`
   - **Fix:** Check `nil_value.as_deref().is_some_and(|s| s.trim().is_empty())` at `nil.rs:133` (matching `L20` and `L62`).

9. **`P2-9` (Domain 4) — `coerce_and_validate_ivc_value` produces non-canonical `xs:decimal`/`xs:integer`/`xs:nonNegativeInteger` values (`"+0042"`, `"-0"`, `".5"`) and skips `min_exclusive="0"` for float-to-integer coercion (§18.5, §5.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/coercion.rs:380-386, 454-465, 845-899, 1004-1025`
   - **Fix:** Canonicalize integer/decimal lexical forms (strip `+`, redundant leading zeros, and `-0` sign) and enforce `props.facets.min_exclusive == Some("0")` in `coerce_float_to_integer_decimal`.

10. **`P2-10` (Domain 4) — Unparse explicit-length facet warning skips `xs:maxLength` whenever `xs:minLength` is also defined (§12.3.2, §5.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/text.rs:578-601`
    - **Fix:** Evaluate `min_length` and `max_length` warnings independently instead of mutually exclusive `else if let Some(...)`.

11. **`P2-11` (Domain 4) — `format_text_number` omits explicit `textNumberRoundingIncrement` when `pattern` is `None`, and misdetects zero-magnitude when `textStandardExponentRep` contains a non-zero digit (§13.6)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/mod.rs:1134-1159, 1668-1676`
    - **Fix:** Compute `body_is_zero` only over the mantissa portion before `exponent_rep`, and apply `round_to_increment` in the `pattern == None` arm when `rounding.explicit`.

12. **`P2-12` (Domain 5) — Static `length="4"` bits for `binaryNumberRep="packed"` reads from stream before checking `l < 8`, emitting `Parse Error (InsufficientBits)` instead of `SchemaDefinition` on empty/short input (§13.7.1.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:599-618`
    - **Fix:** Check `eff_units == LengthUnits::Bits && dynamic_len.is_some_and(|l| l > 0 && l < 8)` before `self.read_nibble_bytes(...)` (preserving `l == 0` for `packed.tdml::zeroLengthPackedCharset`).

13. **`P2-13` (Domain 5) — Strict implicit `xs:date`/`xs:time`/`xs:dateTime` accepts whitespace before/after timezone suffix (`"2024-01-15 Z"`, `"12:00:00 +05:00"`, `"2024-01-15Z "`) even with `textTrimKind="none"` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:2155-2177, 2506-2517, 2700-2714`
    - **Fix:** Reject leading whitespace in `tz_part`/`tz_suffix` under `CalendarCheckPolicy::Strict`, and also reject trailing whitespace under `strict_no_trim`.

14. **`P2-14` (Domain 6) — XPath 2.0 comments `(: ... :)` are rejected by the DFDL expression grammar (§23.1, XPath 2.0 §2.6)**
    - **Location:** `crates/dfdl-core/src/expr/dfdl_expression.pest:1-63`
    - **Fix:** Add a nestable silent `COMMENT = _{ "(:" ~ (COMMENT | !":)" ~ ANY)* ~ ":)" }` rule in `dfdl_expression.pest`.

15. **`P2-15` (Domain 6) — `xs:date(xs:dateTime(...))` and `xs:time(xs:dateTime(...))` fail to normalize `24:00:00` midnight rollover (§23.5, XPath F&O §17.1.5)**
    - **Location:** `crates/dfdl-core/src/expr/eval/functions.rs:1597-1607, 1731-1739`
    - **Fix:** Normalize `24:00:00` (zero fraction) to next-day `00:00:00` when casting `xs:dateTime` to `xs:date` / `xs:time`.

16. **`P2-16` (Domain 6) — `self::pfx:name` and `parent::pfx:name` ignore namespace URI mismatches in `normalize_infoset_path` (§23.2)**
    - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:1045-1086`
    - **Fix:** Compare resolved namespace URIs alongside `local_name()` on `self::` and `parent::` axis steps.

17. **`P2-17` (Domain 6) — `ExactDecimal::checked_div` overflows `u128` for 38-digit decimals (`rem > u128::MAX / 10`) and silently degrades to `f64` (§23.3)**
    - **Location:** `crates/dfdl-core/src/expr/eval/operators.rs:295, 413-417`
    - **Fix:** Use a 256-bit `mul10_divmod_u128` helper in `checked_div` when `rem > u128::MAX / 10`.

18. **`P2-18` (Domain 6) — `run_suppressed_element_side_effects` evaluates `newVariableInstance`/`setVariable` in the parent's namespace/property scope and skips validation for `ElementState::Empty` (§7.7, §7.8, §14.2.3, §23.5.4)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:445-497`
    - **Fix:** Save/restore `self.current_namespaces` and `self.current_props` to `term.properties` around statement execution, and validate `ElementState::Empty` for `String`/`HexBinary`.

19. **`P2-19` (Domain 6) — Unparsing `dfdl:inputValueCalc` elements skips facet/`fixed` validation when `validation_mode != Off` (§9.5, §17)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:1431-1490`
    - **Fix:** Invoke `self.validate_unparse_facets_and_fixed(term, &term.properties, &coerced, &elem.name, is_nil)` after `validate_unparse_value` at `mod.rs:1482`.

20. **`P2-20` (Domain 6) — Direct `<xs:choice>` branch elements with `dfdl:outputValueCalc` fail to synthesize when `children_count < minOccurs` in `unparse_term_internal` (§9.4.2.2, §15.1.3, §17)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:816-821, 917-928`
    - **Fix:** Allow `output_value_calc_prop.is_some()` at `mod.rs:818` and synthesize an OVC placeholder element at `mod.rs:924`.

21. **`P2-21` (Domain 6) — `eval_expr` leaks `ctx.depth` on early `?` error returns (internal invariant)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:214-279`
    - **Fix:** Always decrement `ctx.depth` before propagating `?` errors (or use a drop guard).

---

## Intentional Apache Daffodil / DFDLSchemas TDML Parity Exclusions (Preserved, Not Counted Above)

The following 14 documented tradeoffs are intentionally preserved for 100% conformance on the Apache Daffodil TDML & DFDLSchemas suites (`4619/4619` non-XFailed TDML cases, `185/185` `dfdl-tests`):
1. Possessive `%WSP*;`/`%WSP+;` delimiter matching (`DelimitedTests.tdml::delimsCheck`).
2. Complex variable-width `lengthUnits="characters"` Runtime SDE (`variableWidthComplexType`).
3. Missing-node `ExpressionError` on `ProcessingError` asserts raised as fatal SDE (`discriminator.tdml::assertSDENotPE1`).
4. Non-base-10 narrow integer range bypass (`TextStandardBase.tdml::non_base_10_unparse_out_of_range`).
5. Lax whitespace stripping when `trim_kind == None` and `pad` is whitespace (`WhiteSpace.tdml::whiteSpaceDuringLax`).
6. Calendar `'k'` `0..=24` accepted in `strict` mode (`SimpleTypes.tdml::timeFormatting7`).
7. Binary calendar `default_tz` output scoped to `Packed` (`SimpleTypes.tdml`, `TestFakeTDL.tdml`).
8. Zoneless `binaryCalendarEpoch` remains zoneless (`SimpleTypes.tdml`).
9. Fixed `1900+cs`/`2000` `calendarCenturyStart` window (`SimpleTypes.tdml::dateCalendarCenturyStart`).
10. Static `0`-bit `LengthUnits::Bits` packed parse raising `Parse Error` (`packed.tdml::zeroLengthPackedCharset`).
11. `OccursCountKind::Expression` with `0 < minOccurs` raising `Unparse Error` (`UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01`).
12. Parse-time `dfdl:valueLength` `elem.location.is_some()` branch (`Functions.tdml::valueLength_3`).
13. `seq.members.len() > 1 &&` on infix separator removal (`Facets.tdml::scalarElementsExtra`).
14. `execute_set_variables_after_ovc` idempotent write to already-`Read` variables with matching coerced value (`test_dfdlschema_pcap`).
*(Plus previously verified encoding/framing parity choices: end-of-document trailing partial-byte zero-padding, sub-byte low-bit `fillByte`, UTF-8 2-byte overlong collapse to single `U+FFFD`, negative prefix length RSDE, and power-of-2 byte alignment / `dfdlx:alignmentKind="manual"`.)*

---

## Suggested Remediation Wave Plan (`PU36`–`PU41`)

| Wave | Domain | Finding IDs |
| :--- | :--- | :--- |
| **`PU36`** | Domain 1 — I/O, Encodings, Framing, Length Kinds & Layers | `P0-1`, `P1-1`..`P1-5`, `P2-1`..`P2-3` |
| **`PU37`** | Domain 2 — Parser Engine, PoU, Statements, Groups, Choices & Arrays | `P0-2`, `P0-3`, `P1-6`..`P1-14`, `P2-4`, `P2-5` |
| **`PU38`** | Domain 3 — Delimiters, Escape Schemes, Nils, Trimming & Separator Policies | `P1-15`..`P1-19`, `P2-6`..`P2-8` |
| **`PU39`** | Domain 4 — Text Numbers, Zoned Numbers, Strings, HexBinary & Facets | `P1-20`..`P1-25`, `P2-9`..`P2-11` |
| **`PU40`** | Domain 5 — Binary Numbers, Booleans, Floats & Calendars | `P1-26`..`P1-30`, `P2-12`, `P2-13` |
| **`PU41`** | Domain 6 — Unparser Orchestration, Suspensions, OVC/IVC, Variables & Expressions | `P0-4`, `P1-31`..`P1-36`, `P2-14`..`P2-21` |
