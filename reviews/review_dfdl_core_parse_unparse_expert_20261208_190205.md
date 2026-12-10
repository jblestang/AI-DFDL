# OGF DFDL v1.0 Parse & Unparse Expert Review — `crates/dfdl-core`

- **Review Date:** `2026-12-08 19:02:05 +01:00`
- **Scope:** `crates/dfdl-core/` only (post-Waves `PU24`–`PU29`; Apache Daffodil TDML suite baseline verified at `4619/4619` non-XFailed cases passing, `0` failed, `68` upstream XFailed)
- **Standard:** OGF DFDL v1.0 Specification (`GFD-P-R.240`, §§5–7, 9, 11–18, 20, 23)

## Executive Summary

Across all six OGF DFDL v1.0 parse/unparse domains in `crates/dfdl-core/`, this audit identified **64 remaining specification non-conformances**: **`6 P0`**, **`36 P1`**, and **`22 P2`**. All findings were verified directly against the current implementation on disk and cross-checked against existing Apache Daffodil TDML expectations so that intentional TDML-parity behaviors (3 tradeoffs + 2 TDML-conformant exclusions documented separately below) are not misclassified as regressions.

| Domain | Scope (OGF DFDL v1.0) | P0 | P1 | P2 | Total |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Domain 1** | I/O, Encodings, Framing, Alignment, Prefix/Explicit Lengths, Padding (§11, §12, §12.1, §12.3, §13.2) | 4 | 3 | 2 | **9** |
| **Domain 2** | Parser Orchestration, PoUs, Statements, Groups, Arrays, IVC, Variables, Validation (§7, §9, §14–§17, §20) | 0 | 8 | 3 | **11** |
| **Domain 3** | Delimiters, Scanning, Entities, Escape Schemes, Pattern Length, Nils & Empty Rep (§6.3, §9.4, §12.2, §12.3.5, §13.2.1, §13.15) | 1 | 6 | 3 | **10** |
| **Domain 4** | Text Numbers (Standard & Zoned), Text Booleans, `xs:hexBinary`, Simple Type Coercion (§5.1, §13.4–§13.10, §13.16) | 1 | 5 | 4 | **10** |
| **Domain 5** | Binary Numbers, Binary Booleans, Text & Binary Calendars (§13.7–§13.14) | 0 | 8 | 5 | **13** |
| **Domain 6** | Unparser Orchestration, Suspensions, OVC, Defaulting, `contentLength`/`valueLength`, Expressions (§9.4, §14–§18, §23) | 0 | 6 | 5 | **11** |
| **Total** | **`crates/dfdl-core/`** | **6** | **36** | **22** | **64** |

---

## `P0` Findings — Silent Data Corruption / Wrong Output

### `P0-1` (Domain 1) — Text `prefixLengthType` trimming strips trailing `'0'` digits and rejects all-zero prefixes (`"000"`)
- **Spec:** OGF DFDL v1.0 §12.3.4 (`dfdl:prefixLengthType`), §13.2 (`dfdl:textTrimKind`, `dfdl:textNumberJustification`, `dfdl:textNumberPadCharacter`)
- **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:1246-1274`
- **Code Proof:**
  ```rust
  let trimmed = s.trim_matches(|c: char| c.is_whitespace() || pad_char == Some(c));
  let radix = desc.text_standard_base.unwrap_or(10);
  let parsed_v = if radix == 10 {
      trimmed.parse::<i64>()
  } else {
      i64::from_str_radix(trimmed, radix)
  };
  ```
- **Failure Scenario:** For a 3-char right-justified zero-padded prefix (`length="3"`, `textTrimKind="padChar"`, `textNumberPadCharacter="0"`, `textNumberJustification="right"`), unparsing 10 bytes emits `"010"`. On parse, `trim_matches` strips both leading and trailing `'0'`, parsing `"1"` instead of `10` (same silent corruption for `20` → `2`, `100` → `1`). For 0 bytes (`"000"`), `trimmed` becomes `""` and fails with `Parse Error: Invalid text prefix length ''`. Arbitrary Unicode whitespace is also stripped regardless of `textTrimKind` / `pad_char`.
- **Recommended Fix:** Trim directionally according to the prefix type's `textTrimKind` + `textNumberJustification`, do not strip arbitrary whitespace unless it matches the pad char, and preserve a single `"0"` when all characters are `'0'` and `'0'` is the pad character.

### `P0-2` (Domain 1) — `truncateSpecifiedLengthString="yes"` runs after `escapeScheme` expansion and `check_unmappable_text`
- **Spec:** OGF DFDL v1.0 §13.2.1 (`dfdl:truncateSpecifiedLengthString`), §13.2.2 (`dfdl:escapeScheme`), §13.4, §11.2 (`dfdl:encodingErrorPolicy`)
- **Location:** `crates/dfdl-core/src/kernel/unparser/element/text.rs:350-369, 575-606, 696-726, 853-882`
- **Code Proof:**
  ```rust
  if matches!(val, DfdlValue::String(_)) {
      if let Some(ref scheme) = props.escape_scheme {
          let use_active_delims =
              props.length_kind == crate::schema::ir::LengthKind::Delimited;
          s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
              &s, scheme, use_active_delims,
          )?);
      }
  }
  ...
  check_unmappable_text(&s, &eff_encoding, props.encoding_error_policy_error)?;
  self.write_padded_text_with_trunc(s, val, props, true, allow_truncate)
  ```
- **Failure Scenario:**
  1. `xs:string` with `lengthKind="explicit"`, `length="5"`, `truncateSpecifiedLengthString="yes"`, `escapeKind="escapeBlock"`, `escapeBlockStart="["`, `escapeBlockEnd="]"`, `generateEscapeBlock="always"`, value `"abcdefgh"`: `apply_escape_scheme_with_delims` emits `"[abcdefgh]"`, then truncation slices to `"[abcd"`, chopping off `"]"` and producing an unclosed escape block.
  2. With `escapeCharacter="\"` on `"ab,cd"` (`length="3"`), escaping gives `"ab\,cd"`, and post-escape truncation emits `"ab\"` (dangling escape char).
  3. With `encoding="US-ASCII"`, `encodingErrorPolicy="error"`, `length="3"`, `truncateSpecifiedLengthString="yes"`, value `"abc€"`, `check_unmappable_text` fails on `'€'` even though truncation would discard it.
- **Recommended Fix:** Perform specified-length truncation of `xs:string` before `check_unmappable_text`, and when an `escapeScheme` is active, truncate the logical string / compute the longest prefix whose escaped form fits within the target length rather than slicing escape markup.

### `P0-3` (Domain 1) — `prefixIncludesPrefixLength="yes"` miscalculates UTF-8 multi-byte text prefix wire length on unparse
- **Spec:** OGF DFDL v1.0 §12.3.4 (`dfdl:prefixIncludesPrefixLength`)
- **Location:** `crates/dfdl-core/src/kernel/unparser/framing.rs:769-839` (cf. `crates/dfdl-core/src/kernel/parser/element/checks.rs:1175-1201, 1470-1521`)
- **Code Proof:**
  ```rust
  let prefix_bits = desc.prefix_bits_for_encoding(&eff_enc);
  let parent_cb = crate::encoding::encoding_char_width_bits(parent_enc);
  ...
  let prefix_units = units_from_bits(prefix_bits)?;
  (val_len as u64).saturating_add(prefix_units as u64)
  ```
- **Failure Scenario:** For UTF-8 text prefixes padded with multi-byte characters (`textNumberPadCharacter="€"`, 3 bytes, or `"é"`, 2 bytes), `prefix_bits_for_encoding` assumes 1 byte/char (`8` bits) instead of measuring actual encoded prefix bytes/characters. Unparsing `"abcde"` (5 bytes) with a 3-char `"€"`-padded prefix writes `"€€8"` (7 bytes) for `8` total instead of `5 + 7 = 12`; the parser subtracts 7 and silently truncates `"abcde"` to `"a"` (or throws negative-length RSDE on `"ab"`). Symmetrically, when parent `lengthUnits="characters"`, unparser adds byte width instead of character count and parser overreads.
- **Recommended Fix:** For non-nested text prefixes under variable-width encodings (UTF-8 / UTF-16 `variable`), measure the actual encoded prefix byte/character length via the same fixed-point loop used for nested prefixes (`framing.rs:810-831`).

### `P0-4` (Domain 1) — Raw-byte pad character (`%#rXX;`) with multi-byte encodings corrupts output on unparse and slices inside code units on parse
- **Spec:** OGF DFDL v1.0 §13.2 (`dfdl:textStringPadCharacter` / `dfdl:textNumberPadCharacter`), §6.3.1.3
- **Location:** `crates/dfdl-core/src/kernel/unparser/element/text.rs:432-444, 544-555, 611-624`; `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:971-994`
- **Code Proof:**
  ```rust
  // text.rs:544-554
  } else if let Some(rb) = pad_raw_byte {
      let encoded = crate::encoding::encode_text_string(&s, &eff_encoding);
      let padded_bytes = self.build_justified_bytes(&encoded, &[rb], pad_count, justification, pad_head, props)?;
      self.writer.write_bytes(&padded_bytes)?;
  }
  ```
- **Failure Scenario:** Unparsing `UTF-16BE`, `length="4"`, `lengthUnits="characters"`, `textStringPadCharacter="%#r20;"`, value `"AB"` appends single raw bytes `[0x20, 0x20]` (`6` bytes total, decoding as `U+2020`). On parse, `textTrimKind="padChar"`, `textStringPadCharacter="%#r00;"` on UTF-16BE `[0x00, 0x00, 0x00, 0x41]` strips the high `0x00` byte of `'A'`, leaving an odd `[0x41]` byte.
- **Recommended Fix:** Reject raw-byte `%#rXX;` pad characters with `SchemaDefinition` error on non-single-byte encodings per §13.2, and ensure any raw-byte trimming respects encoding code-unit alignment.

### `P0-5` (Domain 3) — `%WSP*;` / `%WSP+;` in bitstream delimiter scanning never backtracks for subsequent whitespace-matching tokens
- **Spec:** OGF DFDL v1.0 §6.3.1.2 (Table 2: `%WSP;`, `%WSP*;`, `%WSP+;`, `%NL;`), §12.2
- **Location:** `crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs:465-476, 560-624, 652-703`
- **Code Proof:**
  ```rust
  DelimToken::WSPStar => {
      while Self::consume_one_wsp_on(reader, delim_encoding) {}
  }
  DelimToken::WSPPlus => {
      if !Self::consume_one_wsp_on(reader, delim_encoding) {
          return Err(DFDLError::new_static(DFDLErrorKind::Parse, "Delimiter mismatch in bitstream"));
      }
      while Self::consume_one_wsp_on(reader, delim_encoding) {}
  }
  ```
- **Failure Scenario:** `consume_one_wsp_on` consumes `\r`, `\n`, `' '`, `\t`, `\u{0085}`, `\u{2028}` greedily with no backtracking across remaining tokens (unlike `match_delim_tokens_prefix_inner` at `delimiters/mod.rs:451-487`). Parsing `"hello  \r\n"` or `"hello\n"` with `terminator="%WSP*;%NL;"`, or `"a   b"` with `separator="%WSP*;%SP;"`, or `"abc \t\n"` with `terminator="%WSP+;%LF;"` consumes the trailing newline/space inside `WSPStar`/`WSPPlus` and fails the following token with `Delimiter mismatch in bitstream`.
- **Recommended Fix:** When `WSPStar`/`WSPPlus` is followed by remaining tokens in `match_single_delim_tokens_on` and `match_compiled_tokens_on`, record checkpoints at each whitespace boundary and backtrack from longest (`k = wsp_count`) down to `0` (`WSPStar`) or `1` (`WSPPlus`).

### `P0-6` (Domain 4) — Scientific notation with zero-integer pattern (`.05E0` / `.00E0` + explicit increment) corrupts unparsed numeric values
- **Spec:** OGF DFDL v1.0 §13.6.1 (`textNumberPattern`), §13.6.3 (`textNumberRounding`, `textNumberRoundingIncrement`)
- **Location:** `crates/dfdl-core/src/kernel/parser/numbers/mod.rs:1397-1431`; `crates/dfdl-core/src/kernel/parser/rounding.rs:414-421`
- **Code Proof:**
  ```rust
  let applied_inc = if let Some((i, f)) = increment
      .as_deref()
      .and_then(|inc| round_to_increment(&m_int, &m_frac, inc, rounding.mode, is_negative))
  {
      m_int = i;
      m_frac = f;
      true
  } else { false };
  ...
  while m_int.len() > max_int {
      let shift = if max_int == 0 { m_int.len() } ...;
      effective_exp = effective_exp.saturating_add(shift as i64);
      ...
  ```
- **Failure Scenario:** With `textNumberPattern=".05E0"` (or `".00E0"` + `textNumberRounding="explicit"` + `textNumberRoundingIncrement="0.05"`), `max_int == 0`. Unparsing `0.15` passes `m_int = ""`, `m_frac = "15"` to `round_to_increment`, which normalizes empty `m_int` to `"0"`. `m_int == "0"` (`len == 1 > 0`) triggers the `while m_int.len() > max_int` carry loop, bumping `effective_exp` to `1`, shifting `"0"` into `m_frac` (`"015"`), and rounding to `".02E1"` (`0.2` instead of `0.15` — silent corruption).
- **Recommended Fix:** When `max_int == 0` (`allow_zero_int_sci`) and `m_int == "0"` after `round_to_increment` (no carry occurred), clear `m_int` before the carry loop.

---

## `P1` Findings — Specification Non-Conformance / Wrong Error Kind

### Domain 1 — I/O, Encodings, Framing & Lengths

1. **`P1-1` — `textPadKind="none"` with `lengthKind="explicit"|"implicit"` and `lengthUnits="characters"` errors instead of filling `ElementUnusedRegion` with `fillByte` for fixed-width encodings (§12.3.7.2.4, §13.2.1)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/element/text.rs:532-544`
   - **Scenario:** Unparsing `"AB"` into an `xs:string` with `encoding="US-ASCII"`, `lengthKind="explicit"`, `length="5"`, `lengthUnits="characters"`, `textPadKind="none"`, `fillByte="%#r20;"` fails with `Unparse Error: textPadKind is 'none' and string length (2) is shorter than explicit character length (5)` instead of writing `"AB   "` (while the truncation path at `L646-655` and the `bytes`/sub-byte paths already fill unused space with `fillByte`).
   - **Fix:** When `textPadKind == None` and `char_count < target_len` on a fixed-width encoding, write the remaining `(target_len - char_count) * fill_unit_bytes(&eff_encoding)` bytes using `eff_fill_byte_value(props)?`; error only on variable-width encodings where unused region byte count is indeterminate.

2. **`P1-2` — Parse/Unparse asymmetry on complex elements with `lengthKind="explicit"|"prefixed"` and `lengthUnits="characters"` under variable-width encodings (§12.3.7, §12.3.7.3)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:1483-1514` (cf. `unparser/mod.rs:1300-1325` and `kernel/parser/element/occurrence.rs:2250-2341`)
   - **Scenario:** Parse implements UTF-8 / UTF-16 `variable` character scanning for complex elements (`occurrence.rs:2255-2327`), and `count_payload_length_units` (`unparser/mod.rs:1300-1325`) counts UTF-8 / UTF-16 `variable` characters accurately, yet `unparser/mod.rs:1483-1514` unconditionally rejects `lengthKind="prefixed"` and `lengthKind="explicit"` with `SchemaDefinition` error on complex variable-width elements (even when content character count matches explicit length). Note: §12.3.7.3 disallows complex variable-width `characters` when an indeterminate `ElementUnusedRegion` would be needed; align parse and unparse semantics cleanly under §12.3.7.3 (never unconditionally breaking `Prefixed`, and handling exact-length vs unused-region consistently).
   - **Fix:** Remove the unconditional SDE for `Prefixed`, and align `Explicit` complex variable-width `characters` handling between parse (`occurrence.rs`) and unparse (`unparser/mod.rs`) per §12.3.7.3.

3. **`P1-3` — Sub-byte `-MSBF` / `-LSBF` encodings collapse into single `EncodingKind` variants, dropping explicit bit-order semantics (§11.1, §11.2)**
   - **Location:** `crates/dfdl-core/src/encoding/mod.rs:204-262, 394-396`
   - **Scenario:** Encodings such as `X-DFDL-HEX-MSBF` vs `X-DFDL-HEX-LSBF`, `X-DFDL-OCTAL-{MSBF,LSBF}`, `X-DFDL-BASE4-{MSBF,LSBF}`, `X-DFDL-BITS-{MSBF,LSBF}`, `X-DFDL-5-BIT-PACKED-{MSBF,LSBF}`, and `X-DFDL-ISO-8859-1-8-BIT-PACKED-{MSB,LSB}-FIRST` parse to the same enum variant, erasing the inherent bit-order constraint (`is_inherently_msbf` only recognizes `Icao` and `Packed6BitMsbf`) and skipping bit-order compatibility checks/switching.
   - **Fix:** Preserve explicit `-MSBF` / `-LSBF` metadata or variants in `EncodingKind` and enforce bit-order compatibility/selection identically to `Packed6BitMsbf`.

---

### Domain 2 — Parser Orchestration, PoUs, Statements, Groups, Arrays & Validation

4. **`P1-4` — `evaluate_asserts` escalates runtime missing-element `ExpressionError` into fatal `SchemaDefinition`, breaking PoU backtracking (§7.3.1, §9.3.1, §23.3)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:645-661`
   - **Scenario:** Inside an `xs:choice` branch, an optional sibling `opt` (`minOccurs="0"`) does not occur, and a following element evaluates `<dfdl:assert test="{ ../opt eq . }"/>`. `evaluate_asserts` converts the `"does not exist"` `ExpressionError` into fatal `DFDLErrorKind::SchemaDefinition`, aborting the parse instead of backtracking the PoU. **Important:** Distinguish already-past optional schema elements (backtrackable Processing Error) from forward references or nonexistent schema paths (such as `assert.tdml::assertExpressionRefFail`, which must remain `SchemaDefinition`).
   - **Fix:** Only treat missing-node `ExpressionError` in `evaluate_asserts` as fatal `SchemaDefinition` when the target path is a forward reference / invalid schema path; convert runtime absent optional/prior nodes to backtrackable `DFDLErrorKind::Parse`.

5. **`P1-5` — `TermKind::GroupRef` ignores `dfdl:initiator` and `dfdl:terminator` declared on the group reference (and breaks `dfdl:initiatedContent="yes"`) (§14.1, §15.1.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:2138-2169`
   - **Scenario:** `<xs:group ref="myGroup" dfdl:initiator="[" dfdl:terminator="]"/>` (including as a branch inside `<xs:choice dfdl:initiatedContent="yes">`) skips `term.properties.initiator_prop` and `terminator_prop`, fails to invoke `on_initiator_matched`, and forwards `parent_initiated_content = true` into the target group.
   - **Fix:** Evaluate/consume `term.properties.initiator_prop` (calling `on_initiator_matched` and passing `false` for `parent_initiated_content` into `*target_id`), push/pop `term.properties.terminator_prop`, and consume the `GroupRef` terminator after `*target_id`.

6. **`P1-6` — `parse_sequence_members` allows omitting postfix separators on interior zero-length group members under `trailingEmpty` and `trailingEmptyStrict` (§14.2.2, §14.2.3)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:2614-2647`
   - **Scenario:** In `(a, <xs:sequence><xs:element name="opt" type="xs:int" minOccurs="0"/></xs:sequence>, c)` with `separator=","`, `separatorPosition="postfix"`, `separatorSuppressionPolicy="trailingEmptyStrict"`, invalid input `"hello,world,"` has member 1 consume 0 bits (`member_consumed_zero == true`), fails `peek_literal_delimiter(",")` at `"world,"`, and silently skips the interior postfix separator instead of raising a Parse Error.
   - **Fix:** Under `TrailingEmpty` and `TrailingEmptyStrict`, permit omitting a zero-length group member's postfix separator only when at the trailing end of the group (EOF, enclosing terminator, or remaining members trailing-empty).

7. **`P1-7` — Element framing failures skip §9.5.2 on-error expression discriminators, and failed child groups in `parse_sequence_members` destroy partial infoset before enclosing on-error discriminators run (§9.5.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:418-455, 502-513, 710-748, 782-793`; `crates/dfdl-core/src/kernel/parser/mod.rs:2552-2562`
   - **Scenario:** (1) An element with `leadingSkip="4"` and `<dfdl:discriminator test="{ ../tag eq 1 }"/>` failing `leadingSkip` at EOF never reaches `occurrence.rs:2672-2691`, so the discriminator never evaluates. (2) A choice-branch outer sequence with `<dfdl:discriminator test="{ fn:exists(header) }"/>` loses `header` when `parse_sequence_members` rolls back `builder` immediately on nested sequence failure (`mod.rs:2554`) before the outer sequence runs its on-error discriminator (`mod.rs:1536`).
   - **Fix:** Evaluate on-error expression discriminators on element framing failures (`mod.rs:1039-1051` pattern), and defer inner `builder` rollback past enclosing sequence on-error discriminators.

8. **`P1-8` — Discriminated element occurrence error in `parse_element_with_separators_inner` returns without rolling back builder/delimiters/state (§9.3.1, §9.5.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:979-983`
   - **Scenario:** A complex element inside `initiatedContent="yes"` matches its initiator (setting `is_discriminated = true`), pushes `StartElement`, fails on a child, and returns `Err` without rolling back `builder_cp`, `reader_cp`, `vmap_cp`, `validation_errors`, `warnings`, `in_scope_delimiters`, `in_scope_terminators`, or `enclosing_complex_elements`, corrupting `builder.current_path()` for enclosing on-error discriminators.
   - **Fix:** Roll back all checkpoints in the `if is_discriminated` branch (matching Choice `parser/mod.rs:2021-2036` and Unordered `unordered.rs:338-348`).

9. **`P1-9` — `xs:float` range facets (`minInclusive`/`maxInclusive`/`minExclusive`/`maxExclusive`) widen `f32` to `f64` and compare against `f64` bounds (§20, XSD 1.0 §3.2.4)**
   - **Location:** `crates/dfdl-core/src/schema/ir/properties.rs:2043, 2083-2106`
   - **Scenario:** Parsing `0.1_f32` against `<xs:maxInclusive value="0.1"/>` widens `0.1_f32 as f64` (`0.10000000149011612`) > `"0.1".parse::<f64>()` (`0.1`), emitting a false Validation Error (`0.7_f32` likewise fails `minInclusive="0.7"`).
   - **Fix:** When validating `DfdlValue::Float(f)`, parse bounds as `f32` (including `INF`/`+INF`/`-INF`/`NaN`) and compare directly in `f32`.

10. **`P1-10` — Missing `xs:choice` Schema Definition Error checks (`choiceDispatchKey`, duplicate/missing `choiceBranchKey`, `initiatedContent="yes"`, missing `choiceLength`) (§15.1.1, §15.1.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:1619-1623, 1700-1735, 1802`; `crates/dfdl-core/src/schema/builder.rs:713-722`; `crates/dfdl-core/src/expr/properties/resolution/calc.rs:299-308`
    - **Scenario:** Duplicate `choiceBranchKey` values, missing branch keys under `choiceDispatchKey`, coexisting `choiceDispatchKey` + `initiatedContent="yes"`, missing `choiceLength` when `choiceLengthKind="explicit"`, and unbraced literal `choiceDispatchKey="1"` all execute/fallback instead of raising SDE.
    - **Fix:** Enforce these invariants in `validate_schema_ir` (`schema/builder.rs`) and use `PropertySyntax::parse` in `calc.rs:299-308`.

11. **`P1-11` — Missing `dfdl:occursCountKind` Schema Definition Error checks (`fixed`, `expression`, `stopValue`) (§16.1.1, §16.1.3, §16.1.5)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:197-206, 220, 352, 1382-1427`; `crates/dfdl-core/src/schema/builder.rs:639-644`
    - **Scenario:** `occursCountKind="fixed"` with `maxOccurs="unbounded"` or `minOccurs != maxOccurs`, `occursCountKind="expression"` without `dfdl:occursCount`, and `occursCountKind="stopValue"` on complex elements or with empty/type-invalid `occursStopValue` fail to raise SDE.
    - **Fix:** Enforce `OccursCountKind::Fixed`, `Expression`, and `StopValue` structural/type SDE checks in `validate_schema_ir`.

---

### Domain 3 — Delimiters, Scanning, Entities, Escape Schemes & Nils

12. **`P1-12` — Overlapping multi-character delimiters corrupt data on round-trip under `escapeCharacter` + `escapeCharacterPolicy="delimiters"` (§13.2.1)**
    - **Location:** `crates/dfdl-core/src/schema/ir/escape.rs:199-209` vs `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:807-848, 1660-1700`
    - **Scenario:** With `terminator="::"`, `escapeCharacter="/"`, `escapeCharacterPolicy="delimiters"`, unparsing `"a:::b"` produces `"a/:/::b::"`; parsing sees `'/'` followed by `":/"` (not starting with `"::"`), fails delimiter match, and keeps `'/'` in the infoset (`"a/:::b"`).
    - **Fix:** Align `Delimiters`-policy unparse and parse handling across overlapping multi-character delimiter matches (e.g., advance across the full matched delimiter `best_len` on unparse when escaping or evaluate overlapping chains consistently on parse).

13. **`P1-13` — Bounded-length (`explicit`/`implicit`/`prefixed`/`pattern`) text elements with `escapeCharacter` leak enclosing `in_scope_delimiters` into parse unescaping (§13.2.1, §12.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:1578-1594` (cf. `crates/dfdl-core/src/kernel/unparser/element/text.rs:350-359`)
    - **Scenario:** Inside a comma-separated sequence, an `xs:string` with `lengthKind="explicit"`, `length="5"`, `escapeCharacter="/"`, `escapeCharacterPolicy="delimiters"` unparses `"a/,bc"` literally as `"a/,bc"`, while parsing strips `'/'` because `unescape_bounded_text` collects outer `in_scope_delimiters`.
    - **Fix:** Pass an empty delimiter slice `&[]` to `unescape_escape_character_text` inside `unescape_bounded_text`.

14. **`P1-14` — Static `dfdl:terminator` containing `%ES;` or standalone `%WSP*;` on `lengthKind="delimited"` (and `%ES;` in `initiator`/`terminator`) is not rejected as SDE (§6.3.1.3, §12.2)**
    - **Location:** `crates/dfdl-core/src/expr/properties/entities.rs:253-258, 341-348`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:1428-1443, 1733-1749, 2367-2383`
    - **Scenario:** Static `Constant` terminators bypass `delim_token_matches_empty` (only dynamic expressions are checked), and `entities.rs` only rejects `%ES;` on `separator`, allowing `<xs:element dfdl:lengthKind="delimited" dfdl:terminator="%WSP*;"/>` or `dfdl:terminator=", %ES;"` to match zero bytes and emit empty elements instead of raising SDE.
    - **Fix:** Reject standalone `%ES;` in `initiator`, `terminator`, and `separator` (plus repeated `%WSP*;%WSP*;` in `separator`) in `entities.rs`, and apply `delim_token_matches_empty` to static `Constant` terminators on `LengthKind::Delimited`.

15. **`P1-15` — Mixing raw byte entities (`%#rXX;`) with characters/character entities in a single DFDL string literal is not rejected as SDE, and raw-byte delimiters break escape-scheme matching under non-ISO-8859-1 encodings (§6.3.1.4)**
    - **Location:** `crates/dfdl-core/src/expr/properties/entities.rs:274-300`; `crates/dfdl-core/src/kernel/parser/delimiters/mod.rs:343-357`; `crates/dfdl-core/src/schema/ir/escape.rs:68`
    - **Scenario:** (1) `dfdl:terminator="END%#r00;"` compiles without raising SDE. (2) Under `encoding="EBCDIC-CP-US"`, `separator="%#r6B;"`, `escapeCharacter="/"`, `match_unparse_delim_at` compares `raw_b == 0x6B` against Unicode `'k'` (`U+006B`) rather than encoded EBCDIC bytes, escaping `'k'` instead of `','`.
    - **Fix:** Enforce in `entities.rs` that any literal alternative containing `%#rXX;` contains *only* `%#rXX;` byte entities; evaluate raw-byte delimiter matching during unparse escaping against bytes encoded in the element's effective encoding.

16. **`P1-16` — `is_empty_infoset_element` misclassifies padded fixed-length `%ES;` nils as empty and mishandles `%WSP*;` and `xs:hexBinary` `logicalValue` nils (§9.4.2.2, §13.15, §14.2.3)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1343-1375, 1400-1402`
    - **Scenario:** A trailing optional padded `%ES;` nilled element emits 4 pad bytes (`"    "`) yet returns `true` for empty and wrongly suppresses its separator (because `element_will_pad_unparse` at `L1400` runs after the nil early return). Conversely, `%WSP*;` nils (0 bytes) return `false`, and `NilKind::LogicalValue` on `xs:hexBinary` with `%ES;` returns `false`.
    - **Fix:** Check `Self::element_will_pad_unparse(term)` (and non-zero fixed binary nil length) before returning `true` for nils; treat `%WSP*;` nil unparse output as empty; include `HexBinary` in `NilKind::LogicalValue`.

17. **`P1-17` — Unparser payload dispatch ignores `elem.nil_attribute == Some(true)` when `elem.state` is not `ElementState::Nil` (§9.4.2.2, §13.15)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:1766-1767, 1817-2182`
    - **Scenario:** `InfosetElement::complex(qname).with_nil_attribute(Some(true))` triggers `is_nil == true` for `nilValueDelimiterPolicy` (`L1766`), then enters `ElementState::NoValue` (`L1965`) instead of `unparse_nil_payload`, failing with missing-child errors (or unparsing `""` on simple elements).
    - **Fix:** Dispatch nil payload on `if is_nil { ... } else { match &elem.state { ... } }` (matching `L1766` and `groups.rs:1343`) and reject non-empty content on nilled elements.

---

### Domain 4 — Text Numbers, Text Booleans, HexBinary & Coercion

18. **`P1-18` — `textNumberCheckPolicy="strict"` fails to reject decimal points absent from pattern and trailing decimal points (`"12."` / `"1.E2"`) for float/double/decimal/integer (§13.6.1, §13.6.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/mod.rs:945-1005`; `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:1174-1290`; `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:1036-1052, 1137-1173`
    - **Scenario:** Under `textNumberCheckPolicy="strict"`: (1) `xs:double`/`xs:float` with `textNumberPattern="###0"` parses `"12.34"`; (2) `xs:float`/`xs:double`/`xs:decimal` with `textNumberPattern="0.00"` parses `"12."`; (3) `xs:decimal` with `"#,##0"` parses `"1,234.56"`; (4) `xs:integer` with `"0.0E0"` expands `"1.E2"` to `"100"` before `parse_scalar.rs:1156` checks `frac_part == Some("")`.
    - **Fix:** Enforce `pat_has_decimal` and reject empty fraction parts (unless pattern mantissa ends with `.`) uniformly inside `parse_strict_float` and `normalize_text_number_with_opts` (when `strict == true`, prior to exponent expansion).

19. **`P1-19` — `validate_unparse_value` returns early for `textStandardBase != 10`, bypassing integer range and lexical validation (§13.6, §5.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:331-364`; `crates/dfdl-core/src/kernel/unparser/element/text.rs:78-138`
    - **Scenario:** Early `return Ok(())` at `validation.rs:363` allows unparsing `DfdlValue::Int(500)` into `xs:byte` with `textStandardBase="16"` (`"1f4"` instead of `Unparse` error), `DfdlValue::Decimal("12.34")` fails with `SchemaDefinition` at `text.rs:123` instead of `Unparse`, and `DfdlValue::String("xyz")` writes `"xyz"` verbatim.
    - **Fix:** Remove the early `return Ok(())` at `validation.rs:363` and return `DFDLErrorKind::Unparse` for fractional decimals in `text.rs:122`.

20. **`P1-20` — Lax text-number normalization deletes arbitrary internal whitespace inside digits when `textTrimKind="none"` and `textPadKind="padChar"` with space pad character (§13.6)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:1248-1266`; `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:184-192`
    - **Scenario:** With default `textNumberCheckPolicy="lax"`, `textTrimKind="none"`, `textPadKind="padChar"`, `textNumberPadCharacter=" "`, inputs `"1 2 3"` and `"12.3 4"` have all interior spaces stripped across integer and fractional digits, silently parsing as `123` and `12.34`.
    - **Fix:** Remove interior whitespace stripping from `pattern.rs:1248-1266` (leading/trailing whitespace is already handled).

21. **`P1-21` — `textStandardZeroRep` double-trims `val_str` without the all-zero preservation guard, breaking `textStandardZeroRep="0"` when `textNumberPadCharacter="0"` (§13.6)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:42-64, 536-561`
    - **Scenario:** With `xs:int`, `length="4"`, `textTrimKind="padChar"`, `textNumberJustification="right"`, `textNumberPadCharacter="0"`, `textNumberPattern="$###"`, `textStandardZeroRep="0"`, input `"0000"` trims to `val_str = "0"` via the zero-pad guard (`L42-64`), then `L539` re-trims `'0'` without that guard to `""`, missing `"0"` in `textStandardZeroRep` and failing on missing `"$"` prefix.
    - **Fix:** Match `zero_reps` against `val_str` (already guarded) and `raw_val_str`, or preserve `"0"` when re-trimming `zero_candidate`.

22. **`P1-22` — Zoned numbers (`textNumberRep="zoned"`) do not enforce required `+` on signed types and do not validate single-byte ASCII/EBCDIC encoding (§13.6.2)**
    - **Location:** `crates/dfdl-core/src/expr/properties/resolution/number_text.rs:635-656`; `crates/dfdl-core/src/kernel/parser/numbers/zoned.rs:223-241, 342-348, 383-397, 535-546`; `crates/dfdl-core/src/kernel/parser/text/zoned.rs:7-30`; `crates/dfdl-core/src/kernel/unparser/element/text.rs:172-198`
    - **Scenario:** Signed zoned types (`xs:int`, `xs:decimal` with `decimalSigned="yes"`) with `textNumberPattern="0000"` (missing `+`) are accepted instead of raising SDE (and unparse negative values with `Unparse` error instead of SDE). Pairing `textNumberRep="zoned"` with `UTF-16BE`/`UTF-32BE` or `asciiTandemModified` with `UTF-8` (`\u{80}..=\u{89}` encoded as 2 UTF-8 bytes) is not rejected as SDE.
    - **Fix:** Raise `SchemaDefinition` when a signed zoned element's pattern lacks leading/trailing `+`, and reject multi-byte/sub-byte encodings for zoned numbers (and UTF-8/US-ASCII for `asciiTandemModified`).

---

### Domain 5 — Binary Numbers, Binary Booleans & Calendars

23. **`P1-23` — `calendarCheckPolicy="lax"` silently skips unmatched literal punctuation and escaped quotes (`''`) in `calendarPattern` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:633-640, 1164-1173`
    - **Scenario:** Under default `calendarCheckPolicy="lax"`, `"123045"` parses against `"HH:mm:ss"`, `"2024-0501"` matches `"yyyy-MM-dd"`, and `"20240501"` matches `"yyyy''MM''dd"`.
    - **Fix:** Return `None` whenever a non-whitespace literal character or `''` fails to match `text`, retaining only `ch.is_whitespace()` leniency in `Lax` mode.

24. **`P1-24` — `calendarCheckPolicy="lax"` silently skips missing/unmatched pattern fields (`E`, `e`, `c`, `G`, `S`) (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:716-723, 748-750, 935-942, 1081-1092, 1130-1145`
    - **Scenario:** Under `calendarCheckPolicy="lax"`, `"2024-05-01"` matches `"EEEE yyyy-MM-dd"` and `"yyyy-MM-dd G"`, and `"12:34:56."` matches `"HH:mm:ss.SSS"`.
    - **Fix:** Return `None` unconditionally when required pattern field tokens (`E`, `e`/`c`, `G`, `S`) fail to match.

25. **`P1-25` — Hour-in-day pattern symbol `'k'` (`1..=24`) accepts `0` in `calendarCheckPolicy="strict"` (§13.11 Table 46)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:970-975`
    - **Scenario:** Parsing `"00:30:00"` with `calendarPattern="kk:mm:ss"` and `calendarCheckPolicy="strict"` checks `!(0..=24).contains(&h_val)` and succeeds as `"00:30:00"` instead of failing with Parse Error.
    - **Fix:** Change `!(0..=24).contains(&h_val)` to `!(1..=24).contains(&h_val)`.

26. **`P1-26` — `binaryCalendarRep="bcd"` and `"ibm4690Packed"` drop `dfdl:calendarTimeZone` during parsing (§13.11, §13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/binary.rs:134-139`
    - **Scenario:** `default_tz` is only read when `cal_rep == BinaryCalendarRep::Packed`, so `bcd` and `ibm4690Packed` omit `calendarTimeZone` in the infoset and skip its validation check (unlike unparse at `unparser/element/binary.rs:1059-1062`).
    - **Fix:** Pass `props.calendar_time_zone_str()` uniformly for `Packed`, `Bcd`, and `Ibm4690Packed`.

27. **`P1-27` — `binarySeconds` unparse rounds pre-epoch fractional seconds toward zero, and `binarySeconds`/`binaryMilliseconds` parse omits UTC timezone when `binaryCalendarEpoch` has no timezone (§13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/binary.rs:1402-1413`; `crates/dfdl-core/src/kernel/parser/calendar/binary.rs:280-299, 374-399`
    - **Scenario:** Unparsing `"1969-12-31T23:59:59.500+00:00"` (`diff_ms = -500`) computes `-500 / 1000 = 0` (`1970-01-01T00:00:00`). Parsing `0` seconds with zoneless epoch `"1970-01-01T00:00:00"` emits zoneless `"1970-01-01T00:00:00"` instead of UTC `+00:00`.
    - **Fix:** Use `diff_ms.div_euclid(1000)` on unparse and default empty epoch `tz_str` to `"+00:00"` in `parse_binary_seconds_or_millis`.

28. **`P1-28` — `calendarCenturyStart` (`yy`/`YY` windowing) hardcodes the 1900/2000 boundary instead of the 100-year window containing the current year (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:787-794`
    - **Scenario:** With `calendarCenturyStart="20"` in year 2026, the 100-year window containing 2026 is `2020..=2119` (`"25"` → `2025`, `"05"` → `2105`), whereas `L789-793` maps `"25"` → `1925` and `"05"` → `2005` (`1920..=2019`).
    - **Fix:** Anchor the window containing the current year (`cur_century + cs` if `cs <= cur_y % 100`, else `cur_century - 100 + cs`), with an optional reference year override on `CalendarParseOpts` for deterministic `no_std` tests.

29. **`P1-29` — Binary unparser fails to reject `lengthKind="pattern"` on binary numbers, floats, booleans, and packed/BCD calendars (§12.3.5 Table 26, §13.7–§13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/binary.rs:138-173, 1139-1165`
    - **Scenario:** While parse rejects `LengthKind::Pattern` for non-`HexBinary` binary simple types (`checks.rs:1777-1791`), `unparse_binary_value_for_type` and `unparse_binary_calendar_val` only reject `Delimited | EndOfParent` and silently emit bytes for `LengthKind::Pattern`.
    - **Fix:** Reject `LengthKind::Pattern` with `DFDLErrorKind::SchemaDefinition` for all non-`HexBinary` binary simple types.

30. **`P1-30` — Static invalid explicit lengths for `packed`/`bcd`/`ibm4690Packed` numbers & calendars and binary `xs:decimal`/`xs:integer` report `Parse`/`Unparse` instead of `SchemaDefinition` (§12.3.7.2, §13.7, §13.13)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:166-180, 496-512, 585-598, 1300-1328`; `crates/dfdl-core/src/kernel/unparser/element/binary.rs:219-265, 1184-1192, 1466-1474`
    - **Scenario:** Static invalid explicit lengths (non-multiple-of-4 bits, `packed < 8` bits, or `0`-length binary `xs:decimal`) return `Parse`/`Unparse` instead of `SchemaDefinition` (inconsistent with `xs:int` and `binarySeconds`).
    - **Fix:** Thread `rt_len_err_kind` (`SchemaDefinition` for static length, `Parse`/`Unparse` for runtime expression/prefixed lengths) into `read_nibble_bytes`, `write_nibble_packed_bytes`, packed/BCD calendar checks, and binary `Decimal`/`Integer` length checks.

---

### Domain 6 — Unparser Orchestration, Suspensions & Expressions

31. **`P1-31` — `dfdl:contentLength(., ...)` / `dfdl:valueLength(., ...)` unconditionally rejects self-references on elements with dynamic `dfdl:length` or `truncateSpecifiedLengthString="yes"` (§23.5.3.1, §9.5)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:786-815`
    - **Scenario:** `<xs:element name="data" dfdl:length="{ ../len }">` with `<dfdl:assert test="{ dfdl:contentLength(., 'bytes') eq ../len }"/>` or `<dfdl:setVariable value="{ dfdl:valueLength(., 'characters') }"/>` fails even after `data` is parsed (`elem.location.is_some()`). `find_term_by_name(clean_name)` can also match an unrelated element in another scope.
    - **Fix:** Track explicitly on `ExprContext` whether a `dfdl:length` expression is currently being evaluated (or check `!is_completed`), and resolve terms with `find_term_by_path(&norm)`.

32. **`P1-32` — `occursCountKind="expression"` raises fatal Unparse Error when `count < minOccurs`, and `occursCountKind="parsed"` skips validation when `count == 0 < minOccurs` (§16.1.3, §16.1.4, §16.2)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:756-761, 799-836`; `crates/dfdl-core/src/kernel/unparser/groups.rs:1763-1769, 2052-2119, 3588-3602`
    - **Scenario:** Unparsing an array with `minOccurs="2"` and `occursCountKind="expression"` when `count = 0` or `1` aborts with fatal `Unparse` error even under `ValidationMode::Off`, instead of recording a `Validation` error when validation is enabled. Conversely, `occursCountKind="parsed"` with `0 < minOccurs` records no `Validation` error.
    - **Fix:** Under `Expression`, record `Validation` error (when `validation_mode != Off`) instead of `Unparse` error for `< minOccurs`; under `Parsed`, record `Validation` error when `children_count == 0 && min_occurs > 0`.

33. **`P1-33` — `dfdl:valueLength` ignores escape characters/blocks during parsing, includes explicit padding on `Nil` text elements during unparsing, and mismatches units under `truncateSpecifiedLengthString="yes"` + `lengthUnits="bits"` (§23.5.3.1, §13.2, §13.15)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:972-981`; `crates/dfdl-core/src/expr/eval/navigation.rs:322-337`; `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1699-1782`
    - **Scenario:** (1) On parse, `"a\,b"` (`escapeCharacter="\"`) measures `dfdl:valueLength(., 'characters')` as `3` instead of `4` because `elem.location.is_some()` bypasses `apply_escape_scheme_for_elem`. (2) On unparse, a fixed-length padded `Nil` text element passes `&term.properties` instead of `eff_props` to `unparse_nil_payload`, including padding in `valueLength`. (3) Under `truncateSpecifiedLengthString="yes"` + `lengthUnits="bits"`, `cur_len` counts characters against a byte-converted `tl = l / 8`, skipping truncation for multi-byte UTF-8.
    - **Fix:** Track physical trimmed value-region length on `InfosetElement` during parse (or re-apply escape scheme); pass `eff_props` at `validation.rs:1776`; compare encoded bytes/bits against `tl` for `LengthUnits::Bits` at `validation.rs:1739`.

34. **`P1-34` — `dfdl:contentLength` / `dfdl:valueLength` returns static explicit bit length for absent optional binary elements instead of an error (§23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:1251-1270`
    - **Scenario:** When an optional (`minOccurs="0"`) binary element with `lengthKind="explicit"`, `length="5"`, `lengthUnits="bits"` is absent from the infoset, `dfdl:contentLength(../optBits, 'bits')` silently returns `5` instead of raising an Expression/Processing Error.
    - **Fix:** Restrict static fallback length lookup to present/required OVC unparse targets; raise node-does-not-exist error when absent.

35. **`P1-35` — On-demand OVC evaluation (`eval_ovc_for_path`) drops target array `occursIndex` context and ignores braced `DfdlProp::Constant` expressions (§17, §23.5.3.2)**
    - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:886-907`
    - **Scenario:** Scalar `A` referencing `{ ../B[2] }` where `B` has `outputValueCalc="{ dfdl:occursIndex() }"` evaluates `B`'s OVC using `A`'s `occurs_index` / `in_array_context = false`, and `DfdlProp::Constant("{ ... }")` is returned as literal text.
    - **Fix:** Derive `sub_ctx.occurs_index` and `in_array_context` from `norm` predicates and parse braced `PropertySyntax::Expression` strings just like `unparser/mod.rs:1678-1686`.

36. **`P1-36` — Choice unparse branch selection bugs (`inputValueCalc` blocks sibling match, hidden nillable emptyability mismatch, fallback to branch 0) (§15.1.3, §13.17, §14.5)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:277-295`; `crates/dfdl-core/src/kernel/unparser/mod.rs:589-609, 1049-1076`
    - **Scenario:** (1) `<xs:sequence><xs:element name="ivc" dfdl:inputValueCalc="{ 1 }"/><xs:element name="body" .../></xs:sequence>` stops scanning in `branch_can_be_empty_visited` because `ivc` returns `false`. (2) Hidden required nillable simple element with `useNilForDefault="no"` and no default is treated as emptyable at `groups.rs:292`, then fails at `unparser/mod.rs:601`. (3) When no child matches and no branch is emptyable/defaultable, `unparser/mod.rs:1075` falls back to branch 0 instead of raising an `Unparse Error`.
    - **Fix:** Return `true` for `inputValueCalc` in `branch_can_be_empty_visited`; require `use_nil_for_default()` (remove hidden override) at `groups.rs:292`; return an `Unparse Error` when no choice branch matches or can default.

---

## `P2` Findings — Edge Cases & Minor Spec Deviations

1. **`P2-1` (Domain 1) — Numeric all-zero raw-byte pad preservation hardcodes ASCII `b'0'` (`0x30`), breaking EBCDIC and sub-byte encodings (§13.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:987-989`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:1207-1212`
   - **Scenario:** Under `encoding="IBM037"` with `textNumberPadCharacter="%#rF0;"`, input `[0xF0; 4]` strips all `0xF0` bytes and leaves `[]` because `rb == b'0'` checks `0x30`.
   - **Fix:** Decode `[rb]` in `eff_enc` and check whether it equals `"0"`, preserving `vec![rb]`.

2. **`P2-2` (Domain 1) — `unparse_simple_payload_with_trunc` dispatches `xs:string` to binary unparser if `props.representation == Representation::Binary` (§13.1, §13.7)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/element/mod.rs:165-181`
   - **Scenario:** Direct IR without schema-compiler normalization routes `DfdlSimpleType::String` with inherited `Representation::Binary` into `unparse_binary_value_for_type`, bypassing text encoding/escaping/padding.
   - **Fix:** Route `simple_type == Some(DfdlSimpleType::String)` (or `DfdlValue::String(_)`) to text unparsing symmetrically with `HexBinary`.

3. **`P2-3` (Domain 2) — `dfdl:inputValueCalc` missing Schema Definition Error checks (coexistence with `outputValueCalc`, complex type, `initiatedContent="yes"` parent) (§17.1, §15.1.1)**
   - **Location:** `crates/dfdl-core/src/expr/properties/resolution/calc.rs:203-204, 261-262`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:344-352, 372-378`; `crates/dfdl-core/src/kernel/parser/element/mod.rs:224-280`
   - **Fix:** Reject `inputValueCalc` + `outputValueCalc`, `inputValueCalc` on complex elements, and IVC branch directly inside `initiatedContent="yes"` choice with SDE.

4. **`P2-4` (Domain 2) — Unordered sequence (`sequenceKind="unordered"`) missing §14.3.2 structural checks, separator alignment/`bitOrder` on group members, and reordering for group-member children (§14.3.2, §12.1.4, §11.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/unordered.rs:206-213, 373-411, 646-651`
   - **Fix:** Enforce §14.3.2 restrictions in `validate_schema_ir`, or apply MTA/`bitOrder`/`is_empty_only_delimiter` and collect descendant element names for reordering on group members.

5. **`P2-5` (Domain 2) — Single-member infix separated sequence keeps its infix separator in `in_scope_delimiters` for a lone scalar element (§12.2, §14.2.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:2413-2425`
   - **Scenario:** `seq.members.len() > 1` leaves `,` active for a lone required scalar `a`, failing on `"a,b"` with leftover data instead of parsing `"a,b"`.
   - **Fix:** Remove the `seq.members.len() > 1` guard so any final scalar drops its infix separator.

6. **`P2-6` (Domain 3) — Missing SDE validation for nillable complex elements (`nilKind`/`nilValue`) and mismatched `emptyValueDelimiterPolicy`/`nilValueDelimiterPolicy` (§13.15, §12.3.1)**
   - **Location:** `crates/dfdl-core/src/expr/properties/resolution/nil.rs:108-185`; `crates/dfdl-core/src/expr/properties/resolution/framing.rs:436-454`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:487-492, 646-650, 793-839`
   - **Fix:** Require `nilKind="literalValue"` and `nilValue="%ES;"` on nillable complex elements, and validate non-empty `initiator`/`terminator` for `Initiator`/`Terminator`/`Both` delimiter policies.

7. **`P2-7` (Domain 3) — `emptyValueDelimiterPolicy="terminator"` does not honor `documentFinalTerminatorCanBeMissing="yes"` when peeking for the empty terminator (§12.2, §12.3.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:1842-1855`
   - **Fix:** Check `self.peek_literal_delimiter(t) || self.can_omit_document_final_terminator(&term.properties)` at `L1845`.

8. **`P2-8` (Domain 3) — `apply_escape_scheme_for_elem` (`dfdl:valueLength`/`contentLength`) does not split whitespace-separated delimiter alternatives and misses ancestor delimiters (§13.2.1, §23.5.2.3)**
   - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:132-157`; `crates/dfdl-core/src/schema/ir/escape.rs:63-80`
   - **Fix:** Split delimiters via `split_delimiter_alternatives`, walk enclosing delimiters up to any bounded-length ancestor, and pair each with its owning `ignore_case`.

9. **`P2-9` (Domain 4) — Simple type coercion emits non-canonical `"-0"` for `xs:decimal` from `-0.0` floats and rejects valid XSD `"-0"` lexical form for `xs:nonNegativeInteger` (§5.1, XSD 1.0 §3.2.3 & §3.3.20)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/coercion.rs:353-370, 863-879`; `crates/dfdl-core/src/kernel/unparser/element/validation.rs:882-896`
   - **Fix:** Map `-0.0` float/double to `DfdlValue::Decimal("0".into())`; accept and normalize `"-0+"` to `"0"` for `NonNegativeInteger`.

10. **`P2-10` (Domain 4) — `textNumberCheckPolicy="strict"` accepts leading `'+'` when `textNumberPattern` is omitted (`None`) (§13.6.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/mod.rs:502-508, 889-895`; `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:1099-1102`
    - **Fix:** Reject leading `'+'` in the `pattern.is_none()` strict branches to match the default pattern `#,##0.###`.

11. **`P2-11` (Domain 4) — `textStandardExponentRep=""` fails to parse mantissas ending with a decimal separator (`"1.+03"` for `"0.E+00"`), breaking round-trip (§13.6, §13.6.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:977-989` (vs `numbers/mod.rs:1454-1470`)
    - **Fix:** Allow the character immediately preceding the exponent sign in `exp.is_empty()` to be an ASCII digit or the decimal separator when the prefix contains at least one digit.

12. **`P2-12` (Domain 4) — Delimited `xs:hexBinary` silently discards trailing non-byte-multiple bits at EOF (§13.16, §12.3.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/binary.rs:956-961, 982-987`
    - **Fix:** Propagate `read_binary_bits(8)?` errors rather than `let Ok(b) = ... else { break }` so incomplete trailing bits fail with Parse Error.

13. **`P2-13` (Domain 5) — Implicit `xs:time` / `xs:dateTime` parser in `lax` mode silently drops extra `:NN` / `.NNN` segments and retains non-canonical `.000` / trailing fractional zeros (§13.11, XSD 1.0 §3.2.7.2 / §3.2.8.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:2618-2627, 2648-2670, 2694-2727`
    - **Fix:** Reject `time_parts.len() > 3` and multiple `.` segments regardless of `check_policy`; strip trailing fractional zeros and omit `.` when all zeros.

14. **`P2-14` (Domain 5) — Narrow and 2-letter ICU calendar pattern widths (`MMMMM`/`LLLLL`, `EEEEE`/`eeeee`/`ccccc`, `EEEEEE`/`eeeeee`/`cccccc`, `GGGGG`) are not implemented (§13.11 Table 46)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:629-668, 723-827, 894-920`; `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:338-474, 1059-1080`
    - **Fix:** Add `count == 5` (narrow) and `count == 6` (2-letter short weekday) formatting and parse tables.

15. **`P2-15` (Domain 5) — `validate_calendar_time_zone` / `parse_tz_offset_minutes` rejects valid IANA/Olson zones outside a ~45-entry allowlist, and EU DST uses a fixed `02:00` local hour across European zones (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:38-101, 267-276, 331-340`
    - **Fix:** Support full IANA zone rules and compute EU DST transitions at `01:00 UTC` rather than fixed `02:00` local time.

16. **`P2-16` (Domain 5) — Text calendar unparse omits `props.in_scope_namespaces` when evaluating dynamic `dfdl:calendarLanguage` expressions (§13.11, §23)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/text.rs:300-306`
    - **Fix:** Evaluate with `self.eval_runtime_dfdl_prop(prop, &props.in_scope_namespaces)` symmetrically with `unparser/element/binary.rs:971`.

17. **`P2-17` (Domain 5) — `validate_binary_calendar_pattern` accepts disallowed ICU letter `'r'` and does not enforce `xs:date` / `xs:time` symbol compatibility (§13.11 Table 46, §13.13)**
    - **Location:** `crates/dfdl-core/src/expr/properties/resolution/calendar.rs:240-280`
    - **Fix:** Remove `'r'` and delegate symbol compatibility checks to `validate_calendar_pattern(pat, Some(simple_type))`.

18. **`P2-18` (Domain 6) — Arity check gaps on `fn:exists`, `fn:empty`, and `fn:count` (§23.5.1)**
    - **Location:** `crates/dfdl-core/src/expr/eval/functions.rs:544`; `crates/dfdl-core/src/expr/eval/mod.rs:316-330`
    - **Fix:** Set `expected_fn_arity` to `Some((1, 1))` and enforce `args.len() == 1` in `eval_expr_fn_call`.

19. **`P2-19` (Domain 6) — Indexing allowed on scalar elements (`minOccurs="1" maxOccurs="1"`) when default format sets `occursCountKind="parsed"|"expression"|"stopValue"` (§16.1, §23.2)**
    - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:1021-1029`
    - **Fix:** Require `elem.max_occurs.is_none() || elem.max_occurs > Some(1)` (checking `min_occurs != 1 || max_occurs != Some(1)` rather than consulting `occurs_count_kind` on scalar `(1, Some(1))`).

20. **`P2-20` (Domain 6) — Referencing the value of a `Nil` element marks the error suspension-retryable (misreporting deadlocks) (§13.15, §17, §23.2)**
    - **Location:** `crates/dfdl-core/src/expr/eval/navigation.rs:1477-1502`
    - **Fix:** Handle `ElementState::Nil` without `.into_suspension_retryable()`.

21. **`P2-21` (Domain 6) — Static namespace & subset validation gaps (`check_prefix` exempts undeclared `xs`/`xsd`, prefix-literal `fn:trace` check, non-subset `0x` hex literals & `fn:matches`/`fn:replace`) (§23.1, §23.2, §23.5.1)**
    - **Location:** `crates/dfdl-core/src/expr/mod.rs:201, 260-267`; `crates/dfdl-core/src/expr/dfdl_expression.pest:34-35`; `crates/dfdl-core/src/expr/parser.rs:250-265`; `crates/dfdl-core/src/expr/eval/functions.rs:1253-1265, 1981-2000`
    - **Fix:** Remove `xs`/`xsd`/`xmlns` exemptions in `check_prefix`, resolve `fn:trace` via `FN_NS` URI, and enforce strict DFDL v1.0 subset gating where appropriate.

22. **`P2-22` (Domain 6) — `execute_set_variables_after_ovc` permits writing to an already-`Read` variable when the value matches (§7.8.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/suspensions.rs:241-253`
    - **Fix:** Enforce single-assignment via replay snapshot/rollback (`prepare_suspended_seg_vmap` / `apply_seg0_var_updates`) rather than idempotency bypass on `VariableState::Read`.

---

## Intentional Apache Daffodil TDML Parity Tradeoffs (Not Defects)

The following behaviors diverge from a narrow reading of OGF DFDL v1.0 / XPath 2.0 text **intentionally** to maintain 100% pass rate on the Apache Daffodil TDML suite and must be preserved unless Daffodil compatibility is explicitly changed:

1. **`textStandardDecimalSeparator` single-character enforcement** (`crates/dfdl-core/src/expr/properties/resolution/number_text.rs:488-495`): Rejects whitespace-separated lists per Daffodil erratum `DFDL-13-053R` (`TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1/2` and `expr/properties/tests.rs:95-106`).
2. **`fn:ceiling(NaN)`, `fn:floor(NaN)`, and `fn:round(NaN)` raising Processing Error** (`crates/dfdl-core/src/expr/eval/functions.rs:1139-1240`): Explicitly asserted by `Functions.tdml::round_07` (`<tdml:error>Parse Error</tdml:error><tdml:error>NaN</tdml:error>`).
3. **`dfdl:hexBinary(xs:int / xs:long)` minimal signed byte width** (`crates/dfdl-core/src/expr/eval/functions.rs:2264-2276`): Required by `Functions.tdml::dfdlInt_constructor_13` (`dfdl:int(dfdl:hexBinary(dfdl:int(127)))` expecting `SDE: 0x7F cannot be cast to dfdl:int`) and `dfdlInt_constructor_14` (`fn:concat('x', xs:string(dfdl:hexBinary(dfdl:int(125))))` → `125`).

Additionally, two Daffodil-aligned behaviors were audited and confirmed conformant with `Functions.tdml`:
- `dfdl:testBit` / `dfdl:setBits` using 1-based LSB-first integer arguments (`Functions.tdml::testBit_1`, `testBit_4`, `setBits*` and `DFDL-23-130R` unit tests).
- `dfdl:byte`/`dfdl:short`/`dfdl:int`/`dfdl:long` `'x...'` hex string unsigned magnitude range checking (`Functions.tdml::dfdlShort06` `'x8000'`, `dfdlInt06` `'x80000000'`, `dfdlLong06` `'x8000000000000000'` all expecting invalid range error).

---

## Recommended 6-Wave Remediation Plan (`PU30`–`PU35`)

| Wave | Domain | Finding IDs |
| :---: | :--- | :--- |
| **`PU30`** | Domain 1 — I/O, Encodings, Framing & Lengths | `P0-1`, `P0-2`, `P0-3`, `P0-4`, `P1-1`, `P1-2`, `P1-3`, `P2-1`, `P2-2` |
| **`PU31`** | Domain 2 — Parser Orchestration, PoUs, Groups & Validation | `P1-4`, `P1-5`, `P1-6`, `P1-7`, `P1-8`, `P1-9`, `P1-10`, `P1-11`, `P2-3`, `P2-4`, `P2-5` |
| **`PU32`** | Domain 3 — Delimiters, Scanning, Entities, Escape Schemes & Nils | `P0-5`, `P1-12`, `P1-13`, `P1-14`, `P1-15`, `P1-16`, `P1-17`, `P2-6`, `P2-7`, `P2-8` |
| **`PU33`** | Domain 4 — Text Numbers, Zoned, Booleans, HexBinary & Coercion | `P0-6`, `P1-18`, `P1-19`, `P1-20`, `P1-21`, `P1-22`, `P2-9`, `P2-10`, `P2-11`, `P2-12` |
| **`PU34`** | Domain 5 — Binary Numbers, Binary Booleans & Calendars | `P1-23`, `P1-24`, `P1-25`, `P1-26`, `P1-27`, `P1-28`, `P1-29`, `P1-30`, `P2-13`, `P2-14`, `P2-15`, `P2-16`, `P2-17` |
| **`PU35`** | Domain 6 — Unparser Orchestration, Suspensions & Expressions | `P1-31`, `P1-32`, `P1-33`, `P1-34`, `P1-35`, `P1-36`, `P2-18`, `P2-19`, `P2-20`, `P2-21`, `P2-22` |
