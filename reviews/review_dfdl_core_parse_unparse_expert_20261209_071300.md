# DFDL 1.0 Expert Parse & Unparse Conformance Review — `dfdl-core`

**Date:** `2026-12-09T07:13:00+01:00`  
**Scope:** [`crates/dfdl-core/src/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src) — complete DFDL 1.0 parse & unparse normative surface (§4–§24) post Waves `PU1`–`PU41`  
**Baseline Verified Before Audit:** `cargo test -p dfdl-core` (486 lib tests + 4 doc-tests passed, 0 failed), `cargo clippy -p dfdl-core --all-targets -- -D warnings` (0 warnings), `cargo test -p dfdl-tests` (185 passed, 0 failed, 2 ignored, including `test_apache_daffodil_official_tdml_suite` and all `test_dfdlschema_*` suites).

---

## Executive Summary

| Domain | Normative Coverage (DFDL 1.0) | P0 | P1 | P2 | Total |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Domain 1** | Bitstream I/O, Encodings, Alignment, Framing & Lengths (§9, §11, §12, §13.1, §13.15, §13.17) | 2 | 6 | 1 | **9** |
| **Domain 2** | Parser Engine, PoU, Backtracking, Groups, Arrays & Statements (§7, §9, §14, §15, §16, §17) | 0 | 8 | 3 | **11** |
| **Domain 3** | Delimiters, Escape Schemes, Padding/Trimming, Patterns & Nils (§6, §12, §13.2, §13.9, §13.15, §14.2, §19) | 0 | 3 | 2 | **5** |
| **Domain 4** | Text Numbers, Zoned Numbers, Booleans, Strings, HexBinary & Facets (§5.2, §13.4–§13.6, §13.10, §13.14, §18.5, §23.5.3.2) | 0 | 4 | 4 | **8** |
| **Domain 5** | Binary Numbers, Booleans, Floats & Text/Binary Calendars (§13.7, §13.8, §13.10–§13.13) | 0 | 4 | 4 | **8** |
| **Domain 6** | Unparser Orchestration, Suspensions, OVC/IVC, Variables & Expressions (§7, §17, §18, §20, §23) | 0 | 8 | 4 | **12** |
| **Total** | | **2** | **33** | **18** | **53** |

> **Intentional TDML & Normative Parity Baselines Excluded from Findings:**
> - **`P1-6` (Wave PU36):** `dfdl:assert` with `failureType="recoverableError"` treats expression evaluation errors as Parse Error (§7.3.1 / `test_wave_pu13_pou_statements_and_backtracking`).
> - **`P1-21` (Wave PU39):** Single-quoted pattern affixes remain optional under `textNumberCheckPolicy="lax"` (`TextNumberProps.tdml::textNumberCheckPolicy_lax01`/`05`).
> - **`P2-6` (Wave PU38):** Under `separatorSuppressionPolicy="anyEmpty"`, required empty complex elements preserve prefix/infix separators (`empty_07`/`exists_07` TDML parity).
> - **`P1-25` Note (Wave PU39):** `xs:hexBinary` with `lengthKind="endOfParent"` uses `eff_units = Bits` per §12.3.8 (`SimpleTypes.tdml::hexBinary_bits_be_msbf`).
> - **`P1-34` Scoping (Wave PU41):** Choice branch matching skips only `is_hidden` terms, not visible non-hidden `inputValueCalc` elements (`TestLayersBomb.tdml` `root2` UPA parity).
> - **`P2-19` Parity (Wave PU41):** `inputValueCalc` elements are not facet-validated on unparse (`mil-std-2045` `test2045msghdr1_unparsed`, `test2045D1_operator_ind_on_unparsed` TDML parity).

---

## P0 Findings — Critical (2)

### 1. `P0-1` (Domain 1) — Nested sub-byte text `prefixLengthType` with `lengthUnits="bytes"` omits tail fill bits on unparse (and miscounts bits under `prefixIncludesPrefixLength="yes"`)
- **Locations:** `crates/dfdl-core/src/kernel/unparser/framing.rs:913-918, 1050-1060, 1160-1166`
- **DFDL 1.0 Sections:** §12.3.4 (`lengthKind="prefixed"`, `prefixLengthType`, `prefixIncludesPrefixLength`), §12.1.5 (`fillByte`)
- **Trigger & Observed vs Expected:**
  - Schema: Element with nested `prefixLengthType` where the outer prefix is a text integer in a sub-byte encoding (e.g., `X-DFDL-US-ASCII-6-BIT-PACKED`, 6 bits/char) with `lengthKind="prefixed"`, `lengthUnits="bytes"`, inner prefix 1-byte binary `xs:unsignedByte`, and payload length `12` (outer text `"12"` = 2 chars = 12 bits).
  - **Observed:** At `framing.rs:1054-1056`, `inner_len = (2 * 6).div_ceil(8) = 2` bytes (= 16 bits) is written into the inner prefix, but `framing.rs:1160-1166` writes only the 12 bits of `"12"` with **no trailing 4 fill bits** before emitting the payload. On parse (`checks.rs:1205-1226`), the parser reads `2` bytes = 16 bits, decodes `16 / 6 = 2` chars (12 bits), and calls `skip_bits(4)` — consuming the first 4 bits of the element payload and corrupting the rest of the stream. Additionally, if `prefixIncludesPrefixLength="yes"`, `framing.rs:915-917` computes `ob = 12` bits instead of `16` bits (causing a spurious SDE at `framing.rs:868` when `parent_units == Bytes`).
  - **Expected:** Unparser emits `advertised_bits - written_bits` (= 4) fill bits after `prefix_text` (matching `pad_sub_byte_prefixed_tail`) and counts `advertised_bits` (`written.div_ceil(8) * 8`) in `framing.rs:915-917`.
- **Surgical Fix:**
  - In `framing.rs:1160-1166`, after `write_prefix_text_segment(prefix_text, ...)`, when `desc.length_units == LengthUnits::Bytes` and `let Some(cb) = eff_enc.char_bits()`, compute `written = prefix_text.chars().count().saturating_mul(cb)` and `rem = written.div_ceil(8).saturating_mul(8).saturating_sub(written)`; if `rem > 0`, write `rem` bits via `write_fill_padding` using `desc.fill_byte` falling back to `self.eff_fill_byte_value(props)`.
  - In `framing.rs:915-918`, when `desc.length_units == LengthUnits::Bytes`, set `ob = c.saturating_mul(cb).div_ceil(8).saturating_mul(8)`.

### 2. `P0-2` (Domain 1) — Prefixed simple and nil unparsing lacks bit-offset convergence loop, causing silent `bitOrder` bitstream corruption or spurious RSDE
- **Locations:** `crates/dfdl-core/src/kernel/unparser/element/mod.rs:45-140`, `crates/dfdl-core/src/kernel/unparser/mod.rs:1938-2040` (compare `unparser/mod.rs:2468-2637`, `suspensions.rs:145-149`)
- **DFDL 1.0 Sections:** §11.2 (`dfdl:bitOrder` byte-boundary rule), §12.3.4 (`lengthKind="prefixed"`)
- **Trigger & Observed vs Expected:**
  - Schema: Prefixed simple (or nillable) element in an MSBF stream whose own `encoding` switches `bitOrder` to LSBF (e.g., `X-DFDL-5-BIT-PACKED-LSBF`), with a nested sub-byte text `prefixLengthType` (3-bit binary inner prefix + 5-bit MSBF text outer prefix) and 10-char value `"ABCDEFGHIJ"`.
  - **Observed:** `estimate_prefix_end_bit` (`unparser/mod.rs:2392-2400`) estimates 1 digit (5 bits) -> `content_start_bit = 0 + 3 + 5 = 8` (byte-aligned). `sub_writer` switches `bitOrder` to LSBF and encodes the payload. `write_prefix_length(10, props)` then emits `3 + 10 = 13` bits (`actual_start_bit = 13`, unaligned). Neither `element/mod.rs:123-138` nor `unparser/mod.rs:2025-2038` checks `actual_start_bit == content_start_bit`. `write_bit_chunk` (`suspensions.rs:145-149`) sees `!writer.is_byte_aligned()`, **silently skips `writer.set_bit_order(LSBF)`**, and writes LSBF-encoded bits into an MSBF writer (silent corruption instead of §11.2 RSDE). Conversely, with a 6-bit inner prefix + 5-bit outer text prefix, `content_start_bit = 11` spuriously fails with RSDE in `sub_writer` even though the actual 2-digit prefix ends on byte boundary bit `6 + 10 = 16`.
  - **Expected:** Same fixed-point re-evaluation as `unparse_complex_element_content` (`unparser/mod.rs:2468-2637`), so `sub_writer` validates `bitOrder` / manual MTA against the true post-prefix bit position, and `write_bit_chunk` never silently drops a `bitOrder` switch.
- **Surgical Fix:** Wrap the prefixed simple (`element/mod.rs:45-140`) and prefixed nil (`unparser/mod.rs:1938-2040`) paths in a bounded convergence loop (`MAX_PASSES = 4`) matching `unparse_complex_element_content`: checkpoint `self.writer` before `write_prefix_length`, verify `actual_start_bit == est_start_bit`, and if mismatched (or if initial pass hit a byte-boundary RSDE when `desc.nested.is_some()`), roll back and retry with `est_start_bit = actual_start_bit`.

---

## P1 Findings — Normative Conformance (33)

### Domain 1 — Bitstream I/O, Encodings, Alignment, Framing & Lengths (6)

1. **`P1-1` — Complex `nilKind="literalValue"` unparsing bypasses sub-byte encoding and emits 8-bit bytes instead of packed `cb`-bit code units (§11.1, §13.15)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:2887-2899` (`unparse_nil_payload`)
   - **Scenario:** Nillable complex element with `nilKind="literalValue"`, `nilValue="NIL"`, `encoding="X-DFDL-5-BIT-PACKED-LSBF"` (5 bits/char).
   - **Observed vs Expected:** Parser (`occurrence.rs:1619`) reads 3 × 5 = 15 packed bits via `match_literal_delimiter`. Unparser takes the `if is_complex` shortcut before reaching `unparse_sub_byte_text`, calling `encode_text_string("NIL", eff_enc)` and writing **24 bits** instead of **15 packed 5-bit code units**.
   - **Fix:** In `unparser/mod.rs:2890`, when `is_complex` and `let Some(cb) = self.eff_encoding_char_bits(props)`, emit `decoded` via `self.write_sub_byte_text(&decoded, &eff_enc, cb, props.encoding_error_policy_error)` (enforcing explicit bounds/overflow and writing `ElementUnused` fill bits via `write_fill_padding`).

2. **`P1-2` — Sub-byte delimiter matching (`match_sub_byte_on`) iterates raw UTF-8 bytes instead of Unicode chars and uses lossy decoding / ASCII-only case folding (§11, §12.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs:24-53, 108-123, 167-173`
   - **Scenario:** Delimited element or sequence with `encoding="X-DFDL-5-BIT-DFI-1661-DUI-001"` and `terminator="%#xA0;"` (`U+00A0`, code `0`, UTF-8 `[0xC2, 0xA0]`), or `X-DFDL-ISO-8859-1-8-BIT-PACKED-*` with `initiator="é"` (`U+00E9`, UTF-8 `[0xC3, 0xA9]`).
   - **Observed vs Expected:** `match_sub_byte_on` loops `for &b in expected_bytes` (2 UTF-8 bytes), reads **two** `cb`-bit code units, and compares them against `'Â'` and `'\u{00A0}'`, failing to match the single code unit written by the unparser. Unmapped codes decode lossily to `'\u{FFFD}'` instead of mismatching via `decode_sub_byte_char_strict`, and `ignore_case` uses `eq_ignore_ascii_case` (failing for Latin-1 `'É'`/`'é'`).
   - **Fix:** Iterate `core::str::from_utf8(expected_bytes)?.chars()`, decode stream code units with `decode_sub_byte_char_strict`, and apply Unicode lowercase folding when `ignore_case` is true. Use `decode_sub_byte_char_strict` in `match_delim_char_on:115` and `read_one_char_on:172` as well.

3. **`P1-3` — `prefixIncludesPrefixLength="yes"` with `lengthUnits="characters"` uses prefix's own char count under variable-width parent encoding even when prefix and parent encodings differ (§12.3.4)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:1299-1311, 1676-1699`; `crates/dfdl-core/src/kernel/unparser/framing.rs:893-900, 926-930, 944-962`
   - **Scenario:** Parent element has `encoding="UTF-16BE"`, `utf16Width="variable"`, `lengthKind="prefixed"`, `lengthUnits="characters"`, `prefixIncludesPrefixLength="yes"`, and a 2-byte `US-ASCII` or `UTF-8` text prefix (16 bits = 1 UTF-16 code unit). Or `UTF-8` parent with 2-char `UTF-16BE` fixed prefix.
   - **Observed vs Expected:** Unparser adds `actual_chars` (2) while parser subtracts `16 / 16 = 1` (US-ASCII) or `32 / 8 = 4` (UTF-16BE), or both subtract UTF-8 char count against a UTF-16BE variable-width parent. Prefix char counts only match parent character units when `eff_enc == *parent_encoding` (and `*nested_enc == *parent_enc` for nested prefixes).
   - **Fix:** In `checks.rs:1683` and `framing.rs:893-900, 926, 955`, gate using `total_consumed_chars` / `actual_chars` on `eff_enc == *parent_encoding` (and `*nested_enc == *parent_enc`); otherwise derive `prefix_units` from `total_consumed_bits` / `actual_bits` via `parent_cb` on both parse and unparse.

4. **`P1-4` — Text `prefixLengthType` with `textPadKind="none"` does not strip inherited `fillByte` during parsing (§12.3.4, §12.1.5, §13.2.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:1313-1339` (compare `unparser/framing.rs:1205-1207, 1290-1292, 1345-1347`)
   - **Scenario:** Default format defines `dfdl:fillByte="%#r00;"` or `"X"`; element uses an explicit-length text `prefixLengthType` (`length="4"`, `lengthUnits="bytes"`, `textPadKind="none"`) with `desc.fill_byte == None` and `props.fill_byte_defined == true`.
   - **Observed vs Expected:** Unparser falls back to `self.eff_fill_byte_value(props)` and pads `"5\0\0\0"` / `"5XXX"`, whereas parser only checks `desc.fill_byte` and fails with `Parse Error: Invalid text prefix length`.
   - **Fix:** In `checks.rs:1313-1316`, replace `desc.fill_byte` with `desc.fill_byte.or_else(|| props.fill_byte_defined.then_some(props.fill_byte))`.

5. **`P1-5` — Unparser erroneously evaluates dynamic `byteOrder` expressions on `Complex` elements when `representation="binary"` is in scope (§11.2)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:1567-1580` (compare `occurrence.rs:234-244`, `validation.rs:1576-1586, 1724-1734`)
   - **Scenario:** `<dfdl:format representation="binary" byteOrder="{ ../bo }"/>` with complex root `<root><bo>bigEndian</bo><n>1</n></root>`.
   - **Observed vs Expected:** Parser restricts `reads_byte_order` to `CompiledType::Simple(st)` (so `false` on `root`). Unparser checks `!matches!(el.type_ir, CompiledType::Simple(HexBinary | String))`, which is `true` for `CompiledType::Complex(_)`, causing `{ ../bo }` to evaluate at `root` itself and fail with a Path/Unparse Error.
   - **Fix:** Restrict `reads_byte_order` in `unparser/mod.rs:1569-1579` to `CompiledType::Simple(st) if !matches!(st, HexBinary | String)`.

6. **`P1-6` — `alignment="implicit"` on a complex element hardcodes 1-bit alignment instead of inheriting its model group's alignment (§12.1.1)**
   - **Location:** `crates/dfdl-core/src/schema/builder.rs:494-507, 531`; `crates/dfdl-core/src/schema/ir/properties.rs:387, 794-804`
   - **Scenario:** `<xs:element name="rec" dfdl:alignment="implicit" dfdl:initiator="REC:">` whose `<xs:complexType><xs:sequence dfdl:alignment="4" dfdl:alignmentUnits="bytes">` follows a 1-byte field (bit 8).
   - **Observed vs Expected:** `compute_term_implicit_alignment_bits` hardcodes `CompiledType::Complex(_) => 1`. Both parser and unparser read/write `REC:` at bit 8 instead of aligning to bit 32 before `rec`'s initiator/prefix.
   - **Fix:** In `SchemaBuilder::build` (`builder.rs:494-507`), resolve non-complex terms first, then resolve `CompiledType::Complex(mg_id)` elements with `is_alignment_implicit()` to `mg_id`'s `alignment_in_bits()` (following `GroupRef`). Widen `implicit_alignment_bits` in `ColdExtProperties` from `u8` to `usize`/`u32` so alignments `> 255` bits (e.g., 64 bytes = 512 bits) do not saturate at 255.

---

### Domain 2 — Parser Engine, PoU, Backtracking, Groups, Arrays & Statements (8)

7. **`P1-7` — Pattern `assert` / `discriminator` trims `testPattern`, breaking whitespace-only and space+`.` patterns (§7.3.1, §7.4.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/checks.rs:311, 336-371, 537-565`
   - **Scenario:** `<dfdl:assert testKind="pattern" testPattern=" "/>` on `" "` (or `testPattern=" ."` on `"X"`).
   - **Observed vs Expected:** `test_expr.trim()` turns `" "` into `""` (unconditionally returning `false` without running `evaluate_pattern_match`), and turns `" ."` into `"."` (matching `"X"` via the single-char `.` fast path).
   - **Fix:** Do not call `.trim()` on `assert_item.test_expr` or `disc_expr` for `TestKind::Pattern`; check `.is_empty()` and `== "." || == "^."` against the raw untrimmed pattern string.

8. **`P1-8` — `emptyValueDelimiterPolicy="none"|"terminator"` skips `dfdl:initiator` under enclosing `dfdl:initiatedContent="yes"` (§14.3.1, §15.1.1, §12.2)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:1905-1932`; `crates/dfdl-core/src/schema/builder.rs:604-656`
   - **Scenario:** `<xs:choice dfdl:initiatedContent="yes">` with Branch 1 `<xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:emptyValueDelimiterPolicy="none" dfdl:lengthKind="delimited"/>` and Branch 2 `initiator="B:"`. Input: `""` (or `",B:1"` in a comma-separated sequence).
   - **Observed vs Expected:** Unlike `nilValueDelimiterPolicy` (`occurrence.rs:438-450`), `occurrence.rs:1905` and `1912` do not check `!parent_initiated_content`. Branch 1 sets `skipped_all_delims_for_empty = true` (or `skipped_init_for_evdp_term = true`) and succeeds with `<a></a>` even though `"A:"` never matched.
   - **Fix:** Guard `occurrence.rs:1905` and `1912` with `&& !parent_initiated_content` (and check `emptyValueDelimiterPolicy` / `nilValueDelimiterPolicy` against `initiatedContent="yes"` in `validate_initiated_content_child` if appropriate).

9. **`P1-9` — `dfdl:initiatedContent="yes"` gaps: zero-representation `xs:choice` branches bypass initiator check, and `GroupRef` with `initiator=""` raises false Runtime SDE (§15.1.1, §14.3.1, §8.1)**
   - **Location:** `crates/dfdl-core/src/schema/builder.rs:1085-1089`; `crates/dfdl-core/src/kernel/parser/mod.rs:1078, 1565, 2100-2119`
   - **Scenario:** (a) `<xs:choice dfdl:initiatedContent="yes">` with Branch 2 `<xs:sequence/>` (or `<xs:sequence><xs:element name="x" dfdl:inputValueCalc="{ 1 }"/></xs:sequence>`) without `dfdl:initiator`; (b) `<xs:group ref="g"/>` inside `initiatedContent="yes"` when `dfdl:format` sets `initiator=""` on the ref while target `g` defines `dfdl:initiator="G:"`.
   - **Observed vs Expected:** (a) Because `term_has_representation` is `false`, `builder.rs:1086` and `mod.rs:1078,1565` skip the initiator check instead of raising SDE; (b) `parse_optional_prop_str` stores `Some(DfdlProp::Constant(""))` and `mod.rs:2100-2111` raises a false RSDE instead of delegating to `g`'s initiator.
   - **Fix:** (a) Remove `&& schema.term_has_representation(*branch_id)` for `TermKind::Choice` in `builder.rs:1085-1089`; (b) treat `Constant("")` on `GroupRef` in `mod.rs:2100-2119` as `eval_init = None` so `child_initiated_content = parent_initiated_content` delegates to `*target_id`.

10. **`P1-10` — `separatorSuppressionPolicy="never"` wrongly enforced on `occursCountKind="parsed"` optional elements (§14.2.2, §16.1.4)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:1252-1273`
    - **Scenario:** `<xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="never">` with Member 1 `opt` (`type="xs:int"`, `minOccurs="0"`, `maxOccurs="1"`, `occursCountKind="parsed"`) and Member 2 `b` (`type="xs:string"`). Input `"hello"`.
    - **Observed vs Expected:** Unlike lines `608` and `1367`, L1260-1272 lacks `occurs_count_kind == OccursCountKind::Implicit` and raises `Parse Error: Missing required separator...` when `opt` matches 0 times instead of letting `b` parse `"hello"`.
    - **Fix:** Add `&& term.properties.occurs_count_kind == OccursCountKind::Implicit` at `element/mod.rs:1261-1265`.

11. **`P1-11` — Early returns in `element/mod.rs` on `TrailingEmptyStrict` / `TreatAsAbsent` skip `builder.rollback(builder_cp)`, corrupting `InfosetBuilder` for enclosing §9.5.2 on-error discriminators (§9.3.1, §9.5.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:955-983, 1094-1102, 1160-1168`
    - **Scenario:** `<xs:choice>` Branch 1 = `trailingEmptyStrict` infix sequence with `<dfdl:discriminator test="{ ./hdr eq 'X' }"/>`, `<hdr>`, and optional complex `<optC><num/></optC>`. Input `"X,"`.
    - **Observed vs Expected:** `optC` pushes `StartElement("optC")`, fails internally, and L1164 returns `Err(TrailingEmptyStrict)` without `builder.rollback(builder_cp)`. Enclosing sequence's on-error discriminator evaluates `./hdr` from `/root/optC` instead of `/root` and fails, wrongly backtracking to Branch 2. Same gap occurs at L965, L982, and L1098.
    - **Fix:** Roll back `builder` (and restore `bo_cp`, `in_scope_delimiters`, `in_scope_terminators`, `enclosing_complex_elements`) before returning `Err(...)` at L965, L982, L1098, and L1164.

12. **`P1-12` — Unordered sequence `trailingEmptyStrict` check self-matches its own separator, and bounded complex elements / explicit-length choices leak `has_following_enclosing_sibling` (§14.2.3, §14.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/unordered.rs:526-544, 589-592`; `occurrence.rs:2486-2570`; `kernel/parser/mod.rs:1775-1796, 1871-1896`
    - **Scenario:** Outer unseparated sequence `[u (explicit length 4 or 7), tail (length 1)]` containing `<xs:sequence dfdl:sequenceKind="unordered" dfdl:separator=",">` with scalar `a` (`maxOccurs=1, initiator="A:"`). Inputs `"A:1,A:2X"` (7 bytes) or `"A:1,X"` (4 bytes, `trailingEmptyStrict`).
    - **Observed vs Expected:** Bounded complex elements and explicit-length choices fail to save/reset `has_following_enclosing_sibling = false`; in `unordered.rs:533-535`, `peek_any_in_scope_delimiter()` matches the sequence's own pushed `,` separator, so `allow_outer_sep` becomes `true` and bypasses `trailingEmptyStrict` and duplicate-scalar checks (`"A:1,A:2X"` and `"A:1,X"` silently succeed).
    - **Fix:** Save/reset `has_following_enclosing_sibling = false` across bounded complex elements and explicit-length choices; in `unordered.rs:533-535`, check only outer enclosing delimiters before the current sequence's separator (mirroring `mod.rs:1435-1438`).

13. **`P1-13` — `emptyElementParsePolicy="treatAsAbsent"` executes statements (`setVariable`/`discriminator`/`assert`) on the empty value before rejecting it, and `unordered.rs` discards discriminated zero-bit occurrences (§9.4.2.2, §9.5.2, §14.3)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:507-540, 573-576, 970-1002`; `crates/dfdl-core/src/kernel/parser/element/unordered.rs:356-373`
    - **Scenario:** Choice Branch 1 = required empty string `a` (`emptyElementParsePolicy="treatAsAbsent"`, `<dfdl:discriminator test="{ . eq '' }"/>`); optional discriminated empty occurrence in an unordered sequence.
    - **Observed vs Expected:** `parse_single_element_occurrence` pushes `a = ""`, runs `setVariable` and `{ . eq '' }` -> `true` (resolving the choice PoU), and only afterwards does `element/mod.rs:534` reject `a` as absent (stranding the choice without backtracking; L573-576 also omits `vmap`/`validation_errors`/`warnings` rollback on error). In `unordered.rs:356-373`, empty/zero-bit rollback lacks `&& !discriminated`.
    - **Fix:** Enforce `emptyElementParsePolicy == TreatAsAbsent` inside `parse_single_element_occurrence_inner` (`occurrence.rs`) before pushing empty value or executing statements; roll back `vmap`/`validation_errors`/`warnings` on `fast_res` error; require `!discriminated` in `unordered.rs:356-373`.

14. **`P1-14` — Non-fatal framing/MTA/dynamic-delimiter errors bypass §9.5.2 on-error expression discriminators, and `Sequence` leaks `eval_sep` on `in_scope_delimiters` if `terminator` evaluation fails (§9.5.2, §12.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:1061-1149, 1549-1607, 2101-2155`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:245-254, 1783, 1792`
    - **Scenario:** Sequence/Choice/GroupRef/Element with an on-error expression discriminator where dynamic initiator/separator/terminator evaluation or `alignmentKind="manual"` MTA fails; Sequence where dynamic `separator` succeeds and pushes to `in_scope_delimiters` (`mod.rs:1132`) before dynamic `terminator` expression fails (`mod.rs:1136`).
    - **Observed vs Expected:** Early `?` exits bypass the on-error discriminator block (`mod.rs:1530-1544`, `2083-2095`, `2227-2239`; `occurrence.rs:2752-2771`), and `mod.rs:1136` skips `in_scope_delimiters.pop()`, leaking `eval_sep`.
    - **Fix:** Evaluate `eval_term` before pushing `eval_sep` (or guard push/pop via closure), and move group/element framing/MTA/delimiter evaluation inside the protected closure before on-error discriminator handling.

---

### Domain 3 — Delimiters, Escape Schemes, Padding/Trimming, Pattern Length & Nils (3)

15. **`P1-15` — `EscapeBlock` with `escapeEscapeCharacter` (`eec != be`): round-trip data corruption on `<eec><be><active_delim>` and multi-`eec` trailing run mismatch (§13.2.1)**
    - **Location:** `crates/dfdl-core/src/schema/ir/escape.rs:316-348`; `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:617-668, 1240-1283, 1519-1554`
    - **Scenario:** Comma-separated `xs:string` with `escapeBlockStart="["`, `escapeBlockEnd="]"`, `escapeEscapeCharacter="#"` (or CSV `"\"..."\"` with `eec="\\"`), values `"a#],b"` (internal `eec` + `be` followed by active delimiter `,`) or `"a##"` (trailing multi-`eec` run).
    - **Observed vs Expected:** (1) Unparser (`escape.rs:331-338`) only doubles a lone trailing `eec` at end-of-string (`if rest == esc_prefix`), emitting `"[a##],b]"` for `"a#],b"`, which parser (`is_trailing_eec`) prematurely closes at `#],`, corrupting `"a#],b"` to `"a#"` + leftover `",b]"`. (2) `"a##"` unparses to `"[a###]"` (3 `#`s instead of `"[a####]"`), and parsing spec-conformant `"[a####]"` returns `"a###"` instead of `"a##"`.
    - **Fix:** In `escape.rs:316-348`, double all `n` `eec`s in a consecutive run whenever the suffix after the run is either empty (before closing `be`) or starts with `be` (before an internal `be`, keeping standalone `[a#b#]c]` unchanged and updating `schema/ir/tests.rs:196` if needed). In `read_payload.rs:617-668`, `1240-1283`, `1519-1554`, when `!be.starts_with(eec)`, collapse `n / 2` literal `eec`s across maximal runs before `be` (escaping `be` iff `n` is odd, without active-delimiter ambiguity), while preserving `be.starts_with(eec)` multi-`eec` handling (`escapeScheme.tdml::escBlkMultipleEEC`, `P2-7`).

16. **`P1-16` — Missing dynamic empty-terminator (`%ES;` / `%WSP*;`) Schema Definition Error validation in text `nilKind="literalValue"` and `nilKind="logicalValue"` parsing (§12.2, §12.3.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:626-645, 812-835, 873-889`
    - **Scenario:** Nillable delimited `xs:string` with `nilKind="literalValue"` or `"logicalValue"`, `nilValue="%ES;"`, and dynamic `dfdl:terminator="{ $t }"` evaluating to `"%ES;"` or `"%WSP*;"` on input `"abc"`.
    - **Observed vs Expected:** Unlike the binary nil, simple delimited, and complex delimited paths, none of L626-645, L812-835, or L873-889 validate `!delim_token_matches_empty(...)` (and L821/877 re-evaluate `terminator_prop` on every char/byte of the loop). The element silently matches empty nil and leaves `"abc"` unconsumed instead of raising `SchemaDefinition`.
    - **Fix:** Extract a shared `validate_delimited_terminator(length_kind, &term_str)` helper (matching L1500-1514), call it at L638, and hoist `terminator_prop` evaluation + validation once before the scan loops at L812 and L873.

17. **`P1-17` — Sequence separator Mandatory Text Alignment applied to empty-resolving separators (`%WSP*;`, `%ES;`, dynamic `""`) on unparse, and not rolled back on 0-bit match on parse (§12.1.4, §6.3.1.2, §14.2.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:4221-4234`; `crates/dfdl-core/src/kernel/parser/element/mod.rs:681-729, 889-923`
    - **Scenario:** `<xs:sequence dfdl:separator="%WSP*;" dfdl:encoding="UTF-8">` (or dynamic `{ $sep }` = `""` / `"%ES;"` / `"%WSP*;"`) over two 4-bit binary integers `<a>5</a><b>10</b>` (`alignment="1"`, `alignmentUnits="bits"`).
    - **Observed vs Expected:** `write_delimiter_with_mta` (`groups.rs:4227-4228`) unconditionally aligns/writes 4 spurious fill bits under `alignmentKind="automatic"` (`0x50 0xA0` instead of `0x5A`) or fails under `alignmentKind="manual"`. On parse, `element/mod.rs:681-729` and `889-923` apply MTA and do not roll back `pre_mta_cp` when `match_literal_delimiter` consumes 0 bits.
    - **Fix:** In `unparser/groups.rs:4221-4234`, resolve `first_alt` before `align_for_delimiter`/`ensure_bit_order` and return `Ok(())` immediately if `!delimiter_has_raw_byte_entity(first_alt) && decode_unparse_delimiter(first_alt, "\n").is_empty()`. In `parser/element/mod.rs:681-729` and `889-923`, checkpoint `pre_mta_cp` before `align_mandatory_text` and roll back if 0 bits were consumed by `sep`.

---

### Domain 4 — Text Numbers, Zoned Numbers, Booleans, Strings, HexBinary & Facets (4)

18. **`P1-18` — `dfdl:decimalSigned="no"` erroneously enforced on `textNumberRep="standard"` `xs:decimal` on parse and unparse (§13.5)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:1117-1123`; `crates/dfdl-core/src/kernel/unparser/element/validation.rs:287-312`
    - **Scenario:** Inherited `<dfdl:format decimalSigned="no"/>` with `<xs:element name="d" type="xs:decimal" representation="text" textNumberRep="standard" textNumberPattern="#,##0.##;-#,##0.##"/>`, value `"-12.34"` (or `"-0.00"`). *(Note: all `TestDecimalSigned.tdml` cases use `representation="binary"`; check existing unit test `suspensions_and_edge_cases.rs:23` which currently asserts `decimalSigned=no` rejects text standard `-5`.)*
    - **Observed vs Expected:** Per §13.5, `decimalSigned` applies to `xs:decimal` only for `representation="binary"` (`binaryNumberRep="binary" | "packed" | "ibm4690Packed"`) or `representation="text"` with `textNumberRep="zoned"`. Currently both `parse_scalar.rs:1117-1123` and `validation.rs:287-312` reject negative standard text decimals.
    - **Fix:** Remove `parse_scalar.rs:1117-1123` (zoned `decimalSigned="no"` is already checked in `zoned.rs:315-329`), gate `validation.rs:287` with `(props.representation == Representation::Binary || props.text_number_rep == TextNumberRep::Zoned)`, and update `suspensions_and_edge_cases.rs:23` to set `text_number_rep = TextNumberRep::Zoned` (or test `binary` + `zoned` vs `standard`).

19. **`P1-19` — `PatternPadPos::AfterSuffix` strips required suffix characters when pad character matches suffix tail (§13.6.1)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:833-843`
    - **Scenario:** `xs:int`, `representation="text"`, `lengthKind="delimited"`, `textNumberCheckPolicy="strict"`, `textNumberPattern="####'X'*X"` (or `"0000'AB'*B"`), unparsing `12` -> `"12XXX"` (or `1234` -> `"1234X"`), then re-parsing `"12XXX"`.
    - **Observed vs Expected:** Unlike `BeforePrefix` (`pattern.rs:793-805`), `AfterSuffix` calls `s.trim_end_matches(ch)` unconditionally before `s.strip_suffix(suf_clean.as_str())?`, stripping the required `'X'` suffix and failing to round-trip its own unparsed output.
    - **Fix:** Mirror `BeforePrefix`'s guarded strip loop in `pattern.rs:833-843`, stopping once stripping `ch` would leave fewer characters than `suf_clean` or break `ends_with(suf_clean)`.

20. **`P1-20` — Lax float/double `Infinity` fallback bypasses mandatory `textNumberPattern` affixes and negative subpattern rules (§13.6)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs:490-522`
    - **Scenario:** `xs:double`, `textNumberCheckPolicy="lax"`, `textStandardInfinityRep="Inf"`, `textNumberPattern="0.00;(0.00)"` on input `"-Inf"` (or `"USD 0.00"` / `"0.00%;-0.00%"` on bare `"Inf"`).
    - **Observed vs Expected:** Lines 391-449 correctly reject pattern-violating `Infinity`, then L490-522 fall back to `parse_flexible_float_with_props` without pattern validation, accepting `"-Inf"` / `"Inf"` despite mandatory affixes/parentheses. (`NaN` is rightly exempt at L384-390.)
    - **Fix:** Gate the `allow_fallback` `parse_flexible_float_with_props` block at `parse_scalar.rs:490-522` with `pattern_opt.is_none()`.

21. **`P1-21` — Lax two-subpattern parser accepts trailing `'-'` when negative subpattern uses accounting parentheses `(...)` (§13.6)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/pattern.rs:436-449`
    - **Scenario:** `xs:int`, `textNumberCheckPolicy="lax"`, `textNumberPattern="#,##0;(#,##0)"`, input `"123-"`.
    - **Observed vs Expected:** The `(None, Some(pos_inner))` arm (`L438`) only rejects `clean.starts_with('-')`, unlike `(None, None)` (`L464-476`), so `"123-"` falls into `strip_lax_outer_sign` and parses as `-123` (whereas `"-123"` is rejected).
    - **Fix:** Change `clean.starts_with('-')` at `pattern.rs:438` to `(clean.starts_with('-') || clean.ends_with('-'))`.

---

### Domain 5 — Binary Numbers, Binary Booleans, Floats & Text/Binary Calendars (4)

22. **`P1-22` — Implicit `xs:date` / `xs:dateTime` `ends_with("-00")` falsely rejects day `00` rollover and `-00:00` under `calendarCheckPolicy="lax"` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:2481-2487, 2579-2585`
    - **Scenario:** `xs:date` or `xs:dateTime`, `calendarPatternKind="implicit"`, `calendarCheckPolicy="lax"`, input `"2024-03-00"`, `"2024-03-00T12:00:00"`, or `"2024-01-15-00:00"`.
    - **Observed vs Expected:** `L2482` checks `clean.ends_with("-00")` before splitting day from `tz_part`, rejecting day `00` as `"Timezone '-00:00' is prohibited"` instead of rolling back to `"2024-02-29"`, and unconditionally rejects `-00:00` even under `Lax` (inconsistent with `normalize_timezone_suffix` at L1768-1774 and `xs:time` at L2699-2700).
    - **Fix:** Remove the premature `ends_with("-00*")` pre-checks at `L2482-2487` and `L2580-2582` so `normalize_timezone_suffix(tz_part, check_policy)` validates only the extracted timezone suffix.

23. **`P1-23` — ICU `'W'` (week-of-month) under `calendarCheckPolicy="strict"` accepts out-of-range months (`00`/`13`) and month-spilling `W=1`/`W=0` dates (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1440-1472`
    - **Scenario:** `xs:date`, `calendarPattern="yyyy-MM 'W'W E"`, `calendarCheckPolicy="strict"`: (a) `"2024-13 W1 Mon"` or `"2024-00 W1 Mon"`; (b) `calendarDaysInFirstWeek="4"` on `"2024-02 W1 Mon"` (whose Monday is Jan 29).
    - **Observed vs Expected:** (a) `checked_ymd_to_days` wraps `m_val = 13` / `0`, `wk >= 2` skips `wk == 1`, and L1470-1472 overwrites `(y, month, day)` with valid dates before validation; (b) `wk >= 2` skips month-spill check for `W=1`/`W=0`, returning `"2024-01-29"` instead of Parse Error.
    - **Fix:** At `L1444`, reject `!(1..=12).contains(&m_val)` under `Strict`; at `L1464-1469`, under `Strict`, reject `wm != m_val` whenever `target_dow.is_some() || wk != 1` (and clamp unspecified weekday `W=1` `< m1` to `m1`).

24. **`P1-24` — `calendarCheckPolicy="strict"` skips validating `w`/`W`/`F` when `day` is derived from `D`/`w`/`W`/`F` without explicit `'d'` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1374-1512, 1687-1717`
    - **Scenario:** `xs:date`, `calendarPattern="yyyy-DDD 'W'ww"` (or `"yyyy-DDD F"`), `calendarCheckPolicy="strict"`, input `"2024-001 W99"` (or `"2024-001 F9"`).
    - **Observed vs Expected:** `had_explicit_day` is `false` (no `'d'` in pattern), so `day_of_year` resolves `(y, m, d)` and L1687 `if had_explicit_day` skips checking `week_of_year`, `week_of_month`, and `dow_in_month`, silently returning `"2024-01-01"`.
    - **Fix:** Remove the `if had_explicit_day` guard at `L1687` so under `Strict` any parsed `week_of_year`, `week_of_month`, and `dow_in_month` are validated against the resolved `(res_y, res_m, res_d)`.

25. **`P1-25` — `util::decode_packed_decimal_with_signs` rejects valid `zero` sign code `'0'` and accepts zero-only sign code on non-zero values (§13.7.1.2)**
    - **Location:** `crates/dfdl-core/src/util.rs:426-455` (called by `read_prefix_length_desc` in `checks.rs:1465-1470`)
    - **Scenario:** `lengthKind="prefixed"` whose `prefixLengthType` uses `binaryNumberRep="packed"` and `binaryPackedSignCodes="C D F 0"` reading `[0x00]`, or `"C D F E"` reading `[0x1E]`.
    - **Observed vs Expected:** Line 441 passes `None` instead of `Some(sc)` so nibble `0` (`zero` sign code) fails; line 448 accepts `last == z` on non-zero `[0x1E]` without checking `base_digits == "0"`.
    - **Fix:** Pass `Some(sc)` at `util.rs:441` and change `L448` to `else if last == p || last == u || (base_digits == "0" && last == z)`.

---

### Domain 6 — Unparser Orchestration, Suspensions, OVC/IVC, Variables & Expressions (8)

26. **`P1-26` — `measure_element_content_core` and `seed_measurement_active_delimiters` set `current_path` which is immediately clobbered by `make_expr_context()` (§7.7, §7.8, §12.2, §23.2, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1561-1648, 1709-1718` (with `suspensions.rs:179-184, 280` and `framing.rs:532, 551`)
    - **Scenario:** Measuring `dfdl:contentLength`/`dfdl:valueLength` on `/root/child` with `dfdl:newVariableInstance` referencing `{ sibling }`, or on a delimited child beneath an ancestor with dynamic `dfdl:separator="{ sep }"` / `dfdl:terminator="{ term }"`.
    - **Observed vs Expected:** `execute_new_variable_instances` and `extract_delimiter_tokens` call `self.make_expr_context()`, which rebuilds `current_path` from `self.base_path` (`/root/child`) + `self.path_stack` (empty), overwriting `parent_path` / `anc_path`.
    - **Fix:** Temporarily set `unparser.base_path` (not just `current_path`) to `parent_path` around `execute_new_variable_instances` and to `anc_path` inside `seed_measurement_active_delimiters`, restoring `path.clone()` immediately after each.

27. **`P1-27` — `unparsed_start_bits` is not forwarded into `measure_element_content_core`, causing false suspension deadlocks on inner `contentLength`/`valueLength` references (§20, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1653-1708, 2017-2097`; `crates/dfdl-core/src/expr/eval/mod.rs:1115-1179`
    - **Scenario:** Sequence `[hdr (aligned complex), outerLen (OVC contentLength(../body)), body]` where `body` contains `{ dfdl:contentLength(../../hdr, 'bytes') }`.
    - **Observed vs Expected:** `measure_element_content_core` spawns a scratch `UnparserEngine` with an empty `unparsed_start_bits`, causing `../../hdr` inside `body` to see `start_bit_off_opt == None` and suspend forever until deadlock even though `<hdr>` was already unparsed.
    - **Fix:** Pass `ctx.unparsed_start_bits` into `measure_element_content_bits_ex`, `measure_element_content_chars_ex`, and `measure_element_content_core`; clone it into `unparser.unparsed_start_bits` and hash it in `hash_env_state` (`validation.rs:1410-1446`).

28. **`P1-28` — Dynamic `dfdl:separator` with `separatorPosition="postfix"` has no suspension handling and aborts on forward references (§14.2, §20)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1226-1230, 2183-2187, 2659-2665, 3074-3087, 3736-3738, 3969-3973, 4208-4214`
    - **Scenario:** Sequence with `separatorPosition="postfix"` and `dfdl:separator="{ ../sep }"` where `<sep>` is a later OVC element or `$dynSep` set by a later `setVariable`.
    - **Observed vs Expected:** `Prefix`/`Infix` sites catch `sep_is_dyn && is_suspendable_ovc_error(&err)`, but all `Postfix` emission sites propagate the error immediately via `?`, aborting unparsing instead of suspending and splicing the postfix separator after `<sep>` resolves.
    - **Fix:** Catch `sep_is_dyn && is_suspendable_ovc_error(&err)` at `Postfix` separator emission sites, rolling back to a post-element checkpoint and suspending a separator-only segment for replay.

29. **`P1-29` — Fixed-point replay rollback erroneously clears `rolled_back_pre_sep`, dropping the leading separator if a suppressed segment becomes non-empty (§14.2.3, §20)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:5050-5058` (`resolve_unordered_suspensions`), `groups.rs:5489-5497` (`resolve_and_splice_suspensions`)
    - **Scenario:** Segment `seg0` initially resolves to 0 bits (`suppress_pi = true`), rolling back to `seg0.pre_sep_cp` and setting `rolled_back_pre_sep = true`; next pass resolves `seg0` to `ovc_bits > 0` (`suppress_pi = false`).
    - **Observed vs Expected:** Lines 5056–5058 and 5495–5497 reset `rolled_back_pre_sep = false` even though the writer rolled back to `seg0.pre_sep_cp`, causing the next iteration to skip re-emitting the leading separator and silently drop it.
    - **Fix:** Remove `if rolled_back_pre_sep { rolled_back_pre_sep = false; }` at `groups.rs:5056-5058` and `groups.rs:5495-5497`.

30. **`P1-30` — Node-taking functions swallow retryable suspension errors from dynamic path predicates in `normalize_infoset_path` (§20, §23.2, §23.5.2, §23.5.3)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:326-330` (`fn:count`), `447-451` (`fn:exactly-one`), `707-711` (`dfdl:valueLength`/`dfdl:contentLength`), `1345-1349` (`dfdl:checkConstraints`); `navigation.rs:1486-1490` (`path_node_exists`)
    - **Scenario:** Evaluating `fn:count(../rec[../ovcIdx]/item)`, `fn:exists(...)`, `fn:empty(...)`, or `dfdl:valueLength(../rec[../ovcIdx], 'bytes')` before `../ovcIdx` has been resolved.
    - **Observed vs Expected:** `Err(_)` catches and discards `is_suspension_retryable() == true`, causing `fn:count` -> `0`, `fn:exists` -> `false`, `fn:empty` -> `true`, etc., instead of suspending.
    - **Fix:** Propagate retryable errors at all five sites: `Err(e) if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() => return Err(e)`.

31. **`P1-31` — `dfdl:contentLength` ignores `fillByte` padding on `lengthKind="implicit"` strings/hexBinary and `minLength`-padded `xs:hexBinary` (§12.3.1, §12.3.3, §13.7, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:1182-1239`
    - **Scenario:** `xs:string`/`xs:hexBinary` with `lengthKind="implicit"`, `<xs:maxLength value="10"/>`, `textPadKind="none"`, `fillByte="%SP;"`, value `"abc"` (3 bytes); or delimited/pattern `xs:hexBinary` with `<xs:minLength value="10"/>`, value `010203`.
    - **Observed vs Expected:** `should_measure` (`L1188-1195`) is `false`, so `dfdl:contentLength` skips `measure_element_content_bits_ex` and returns `3` instead of `10`.
    - **Fix:** Include `t.properties.length_kind == LengthKind::Implicit || element_will_pad_unparse(t)` in `should_measure` at `eval/mod.rs:1188-1195`.

32. **`P1-32` — `ExprAst::has_variable_or_property_ref` ignores path predicates, and `ExprAst::needs_infoset_doc` omits `dfdl:property` and 0-arg `fn:string()`/`fn:string-length()` (§7.7, §20, §23.2, §23.5.2, §23.5.3.2)**
    - **Location:** `crates/dfdl-core/src/expr/ast.rs:125-140, 199-220`
    - **Scenario:** (a) Forward OVC expression `{ ../items[$idx] }` where an intermediate `setVariable` overrides `$idx`; (b) parser dynamic property evaluation for `{ dfdl:property('length') }` when `dfdl:length="{ ../len }"` on a nested element, or 0-arg `{ fn:string() eq 'X' }`.
    - **Observed vs Expected:** (a) `has_variable_or_property_ref` returns `false` on `Self::Path(_)`, so `eval_ovc_for_path` eagerly reads `$idx`'s default and triggers `Cannot set variable after reading`; (b) `needs_infoset_doc` returns `false`, so parser passes `InfosetPath::root()` and `{ ../len }` navigates past root.
    - **Fix:** Recurse over `step.predicate_expr` ASTs inside `has_variable_or_property_ref`, and add `"property"` plus 0-arg `"string"` / `"string-length"` to `needs_infoset_doc`.

33. **`P1-33` — `has_value_independent_bit_width` treats variable-width-encoded `lengthKind="explicit"` `characters` OVCs as fixed bit-width and injects uncoerced `DfdlValue::Int(0)` (§12.3.2, §20, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:193-223, 1796-1800, 1811-1813`
    - **Scenario:** Complex `<body>` contains `<tag type="xs:string" lengthKind="explicit" length="2" lengthUnits="characters" encoding="UTF-8" outputValueCalc="{ $utf8Tag }"/>` (where `$utf8Tag` later evaluates to `"€€"`, 6 bytes), measured by an earlier `<len>` OVC `{ dfdl:contentLength(../body, 'bytes') }`.
    - **Observed vs Expected:** `has_value_independent_bit_width` returns `true` unconditionally for `Explicit` with constant length, substituting raw `DfdlValue::Int(0)` (2 ASCII bytes `"0 "`) during measurement instead of suspending, producing `2` bytes instead of `6` (or failing formatting on incompatible `hexBinary`/`date` or text pattern).
    - **Fix:** Require `length_units != Characters || !is_variable_width_for_props(eff_enc, props)` and type/pattern compatibility in `has_value_independent_bit_width`, and seed measurement placeholders from `DfdlSimpleType::default_primitive_value()` rather than raw `Int(0)`.

---

## P2 Findings — Edge Cases & Minor Divergences (18)

### Domain 1 (1)
1. **`P2-1` — Complex element explicit character-length scanning (`UTF-8` / `UTF-16` variable width) ignores `encodingErrorPolicy="error"` for malformed bytes in `ElementUnusedRegion` (§11.2.1, §12.3.7)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:2338-2408`
   - **Scenario:** Complex element `lengthKind="explicit"`, `length="3"`, `lengthUnits="characters"`, `encoding="UTF-8"` (or `UTF-16BE` variable-width), `encodingErrorPolicy="error"`, 1-char child `"a"` + 2 invalid bytes `[0xFF, 0xFE]` in `ElementUnusedRegion`; or truncated trailing odd byte under `UTF-16` `replace`.
   - **Fix:** Run `has_malformed_input` over scanned character bytes when `encoding_error_policy_error` is true, and handle trailing odd `UTF-16` byte at EOF under `"replace"` consistently with `read_payload.rs:358-375`.

### Domain 2 (3)
2. **`P2-2` — Element `dfdl:newVariableInstance` evaluates after left framing and against parent infoset path; `trailingSkip` executes after `setVariable`/expression statements (§9.5.1, §7.7, §23.2.5)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/mod.rs:744-772`; `occurrence.rs:182-196, 2723-2751`; `element/mod.rs:448-505, 551-570, 773-831, 864-883`; `unordered.rs:80-137, 156-173`
   - **Scenario:** Element with NVI where left framing fails before on-error discriminator, or where `trailingSkip` follows post-parse statements instead of preceding them. *(Note: DFDL 1.0 §7.8 places `newVariableInstance` on model groups; this extension also supports element-level NVI in IR.)*
   - **Fix:** Scope element NVI around left framing + content + right framing, resolve `builder.current_path_for_element(elem_name)` when applicable, and execute `trailingSkip` before post-parse statements.

3. **`P2-3` — Optional zero-representation complex element (`minOccurs="0"`, empty `<xs:sequence/>`) is unconditionally added to the infoset (§9.4.2.3)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/mod.rs:258-339`
   - **Scenario:** `<xs:element name="optEmpty" minOccurs="0" maxOccurs="1"><xs:complexType><xs:sequence/></xs:complexType></xs:element>` (no delimiters/skips/IVC) is added as `<optEmpty/>` whereas an equivalent sequence containing an optional absent child rolls back to absent.
   - **Fix:** In `element/mod.rs:320-323`, when `is_occurrence_pou && !discriminated && term.properties.input_value_calc_prop.is_none()`, roll back empty non-nilled complex elements (`e.children.is_empty()`).

4. **`P2-4` — `CompiledSchema::validate_term_exprs` omits static path/function checks for `choiceDispatchKey`, `newVariableInstance`, and dynamic format properties (§23.2, §23.3)**
   - **Location:** `crates/dfdl-core/src/schema/ir/schema.rs:814-987` (compare `694-750`)
   - **Scenario:** `<xs:choice dfdl:choiceDispatchKey="{ /root/arr }">` on unbounded array `arr` passes `validate_query_style_paths()` without SDE.
   - **Fix:** Validate `choice_dispatch_key_ast` / `choice_dispatch_key`, `new_variable_instances_compiled`, and remaining dynamic format `DfdlProp::Expression` ASTs in `validate_term_exprs`.

### Domain 3 (2)
5. **`P2-5` — Sub-byte delimited elements with `dfdl:escapeScheme` silently skip raw-byte (`%#rXX;`) pad trimming on parse (§13.2.1)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/text/read_payload.rs:174-180, 255-272, 1145-1451`
   - **Scenario:** 7-bit packed delimited string with `textTrimKind="padChar"`, `textStringPadCharacter="%#r20;"`, and `escapeBlock` or `escapeCharacter` (`"[abc]  ,"` or `"a/,b  ,"`). `pad_decoded` is empty when `pad_raw_byte.is_some()`, so `read_sub_byte_delimited_escaped` skips pad trimming.
   - **Fix:** Pass `pad_raw_byte: Option<u8>` into `read_sub_byte_delimited_escaped` and trim the masked `cb`-bit code matching `decode_trimmed_sub_byte_codes`.

6. **`P2-6` — `NilKind::LiteralCharacter` unparsing omits trailing `fillByte` for `lengthKind="implicit"` `xs:string` when `lengthUnits="bytes"`/`"bits"` has remainder bits/bytes (§13.15.2, §12.3.3)**
   - **Location:** `crates/dfdl-core/src/kernel/unparser/mod.rs:2759-2804`
   - **Scenario:** Nillable `xs:string`, `lengthKind="implicit"`, `lengthUnits="bytes"`, `<xs:maxLength value="5"/>`, `UTF-16BE` (or 7-bit packed `maxLength="3"` bytes = 24 bits), `nilKind="literalCharacter"`, `nilValue="-"`, `fillByte="%#r00;"`. `expected_bits` omits `props.implicit_string_length()`, dropping trailing fill byte/bits.
   - **Fix:** In `unparser/mod.rs:2769-2781`, compute `expected_bits` from `props.implicit_string_length()` when `length_kind == LengthKind::Implicit && eff_rep == Representation::Text`, mirroring `unparse_bounded_nil_bytes`.

### Domain 4 (4)
7. **`P2-7` — XSD `xs:totalDigits` facet undercounts values with `dec_pos <= 0` (`".005"`, `"5E-3"`, `"500E-5"`) (§5.2, XSD §4.3.11)**
   - **Location:** `crates/dfdl-core/src/schema/ir/properties.rs:2564-2572`
   - **Scenario:** `xs:totalDigits="2"` passes `DfdlValue::Decimal(".005")` and `"5E-3"` (`total = 1`) while correctly rejecting `"0.005"` (`total = 3`).
   - **Fix:** In `properties.rs:2564-2572`, compute `frac` first and return `(frac.max(1), frac)`.

8. **`P2-8` — `"-0"` string coercion and unparse validation fail for `xs:unsignedLong`/`Int`/`Short`/`Byte` (§5.1, §18.5)**
   - **Location:** `crates/dfdl-core/src/kernel/parser/element/coercion.rs:650-769`; `crates/dfdl-core/src/kernel/unparser/element/validation.rs:515-674`
   - **Scenario:** `xs:unsignedInt` with IVC `"{ '-0' }"` or unparsing `DfdlValue::String("-0")` fails while `Decimal("-0")`, text scalar `"-0"`, and `xs:nonNegativeInteger` succeed.
   - **Fix:** Canonicalize via `canonicalize_integer_lexical` in `coercion.rs:650-769` and normalize `-0+` strings to `"0"` in `validation.rs:536-673`.

9. **`P2-9` — `dfdl:property('textZonedSignStyle')` returns mis-cased enum names (§13.6, §23.5.3.2)**
   - **Location:** `crates/dfdl-core/src/schema/ir/properties.rs:1670-1679`
   - **Scenario:** `{ dfdl:property('textZonedSignStyle') }` returns `"asciiTranslatedEbcdic"` / `"asciiCaRealiaModified"` instead of `"asciiTranslatedEBCDIC"` / `"asciiCARealiaModified"`.
   - **Fix:** Correct the two string literals at `properties.rs:1673` and `:1676`.

10. **`P2-10` — `validate_zoned_encoding` does not reject `CP1252` (`windows-1252`) for `textZonedSignStyle="asciiTandemModified"` (§13.6.2, §13.7.2)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/numbers/zoned.rs:201-215`
    - **Scenario:** Schema with `textZonedSignStyle="asciiTandemModified"` and `encoding="windows-1252"` passes validation even though bytes `0x80..=0x89` are not mapped to `U+0080..=U+0089` in CP1252.
    - **Fix:** Add `EncodingKind::Cp1252` to the rejected match arm at `zoned.rs:203-206`.

### Domain 5 (4)
11. **`P2-11` — ICU `'K'`/`'h'` + `'a'` fails to add +12 on Lax rollover (`K=12 PM`, `h=13 PM`), and `'a'` before `'H'` wrongly overrides `'H'` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1523-1553`
    - **Fix:** Unconditionally add 12 for `'K'` on `is_pm`, map `12 -> 0` before adding 12 for `'h'` on `is_pm`, and track `ampm_after_hour` so `'a'` overrides `'H'` only when `'a'` follows `'H'`.

12. **`P2-12` — `calendarCheckPolicy="strict"` fails to detect conflict between `'S'` (`.000`) and `'A'` (milliseconds-in-day) (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:1230-1240, 1586-1599`
    - **Scenario:** Pattern `"HH:mm:ss.SSS A"` on `"01:00:00.000 3600123"` ignores `.000` because `frac_str.is_empty()` is treated as absent `'S'`.
    - **Fix:** Track `has_frac_sec: bool` on `'S'` and compare `f_ms = 0` against `'A'` when `has_frac_sec` under `Strict`.

13. **`P2-13` — Implicit `xs:dateTime` under `calendarCheckPolicy="lax"` accepts `-HHMM`/`-HH` timezone before `'T'` (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/parse.rs:2602-2612`
    - **Scenario:** Input `"2024-01-15-0500T12:00:00"` emits invalid infoset `"2024-01-15-05:00T12:00:00"`.
    - **Fix:** Validate `date_no_lead` splits into exactly 3 hyphen-delimited parts (`y`, `m`, `d`).

14. **`P2-14` — `calendarObserveDST` inaccuracies for `America/Scoresbysund` (`base < -60` under EU DST) and `Australia/Lord_Howe` (+30m DST) (§13.11)**
    - **Location:** `crates/dfdl-core/src/kernel/parser/calendar/format.rs:111, 189, 417-430, 469-473`
    - **Fix:** Wrap `(base / 60) + 1 < 0` to previous Saturday UTC day/hour in `eu_dst`, and use a `+30` min DST delta for `Australia/Lord_Howe`.

### Domain 6 (4)
15. **`P2-15` — Unparse date validation (`is_valid_xs_date_core`) mishandles XSD 1.0 year `0000` & BCE leap years, and `parse_datetime_components` mishandles BCE `T24:00:00` rollover (§5.1, §23.5.2.3)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/element/validation.rs:1216-1256`; `crates/dfdl-core/src/expr/eval/helpers.rs:655-668`
    - **Fix:** Delegate `validation.rs:913-936` directly to `infoset::value::{is_valid_xsd_date, is_valid_xsd_time, is_valid_xsd_datetime}`; apply the `0`-less XSD 1.0 year adjustment in `helpers.rs:660-665`.

16. **`P2-16` — `dfdl:valueLength` returns `0` instead of `2` on `ElementState::Empty` `generateEscapeBlock="always"` strings, and includes `fillByte` padding on nilled explicit-length complex elements (§13.2.1, §13.15, §23.5.3.1)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:955-963`; `navigation.rs:314`; `validation.rs:1735-1745`
    - **Fix:** Exempt `escapeBlock` + `generateEscapeBlock="always"` from `ElementState::Empty => 0`; strip explicit length properties to `Delimited` for `NilKind::LiteralValue` complex `valueLength` measurement in `validation.rs:1736-1744`.

17. **`P2-17` — `fn:not(path)` misclassifies empty complex elements (`<c/>`) and empty `xs:hexBinary` elements (`<h/>`) (§23.5.2.1, XPath 2.0 §2.4.3)**
    - **Location:** `crates/dfdl-core/src/expr/eval/mod.rs:403-426`
    - **Fix:** Check `ctx.schema` in the `ElementState::Empty if elem.children.is_empty()` arm so `CompiledType::Complex(_)` yields `ebv = true` (`fn:not` -> `false`) and `DfdlSimpleType::HexBinary` raises `FORG0006`.

18. **`P2-18` — Uncaught suspensions in `run_suppressed_element_side_effects` and missing separators on hidden multi-occurrence `parsed`/`expression` elements (§7.7, §14.2, §14.5, §20)**
    - **Location:** `crates/dfdl-core/src/kernel/unparser/groups.rs:1940-1970, 2510-2517, 3590-3597`
    - **Fix:** Catch `can_suspend && is_suspendable_ovc_error(&err)` around `run_suppressed_element_side_effects` and suspend cleanly; gate the `occursCountKind` early `None` return at `groups.rs:1940` on `!m_term.properties.is_hidden`.

---

## Verified Clean Sub-Areas Across `dfdl-core`

- **Domain 1:** Bitstream reader/writer (`io/`), core byte/UTF-8/16/32/EBCDIC/ISO-8859/sub-byte codecs (`encoding/`), implicit Table 14 simple-type alignments, sequence/choice/layer framing order, `bitOrder` byte-boundary enforcement on normal elements/groups.
- **Domain 2:** Nested PoU discriminator cascade (`checks.rs:605`), `occursCountKind="fixed"|"expression"|"stopValue"` core parsing, `choiceDispatchKey`/`choiceBranchKey`/`choiceBranchKeyRanges`/`choiceLengthKind="explicit"`, `hiddenGroupRef`, `dfdl:floating` rejection, leftover data & validation modes.
- **Domain 3:** `pattern.rs` & `lengthKind="pattern"`, delimiter compilation & multi-byte/sub-byte `%WSP*;`/`%WSP+;`/`%NL;` matching (except `P1-2` / `P1-17`), `documentFinalTerminatorCanBeMissing`, padding/trimming/`truncateSpecifiedLengthString`, `EscapeCharacter` escaping/unescaping, `useNilForDefault`, `nilValueDelimiterPolicy`, unparser separator suppression policies.
- **Domain 4:** Text booleans, non-base-10 formatting/parsing (`textStandardBase`), all 8 rounding modes & big-digit rounding increments, dual grouping & strict separators, zoned overpunch sign tables, `xs:hexBinary`, remaining XSD facets.
- **Domain 5:** Binary integers (arbitrary bit width, BE/LE, MSBF/LSBF, `binaryDecimalVirtualPoint`, `packed`/`bcd`/`ibm4690Packed`), IEEE & IBM390 floats, binary booleans (`empty trueRep` one's complement), all binary calendar representations (`binarySeconds`, `binaryMilliseconds`, `packed`, `bcd`, `ibm4690Packed`).
- **Domain 6:** XPath 2.0 grammar & precedence (including nested `(: ... :)` comments), variable lifecycle state machine (`VariableMap`), exact 38-digit decimal arithmetic & UTC calendar comparison, built-in `fn:`/`xs:`/`dfdl:`/`dfdlx:`/`math:` functions, suspension chunk splicing (`write_bit_chunk`).

---

## Suggested Remediation Wave Plan

| Wave | Scope | Finding IDs |
| :--- | :--- | :--- |
| **`PU42`** | Domain 1 — Bitstream I/O, Prefixed Lengths, Sub-byte Delimiters/Nils & Complex Alignment | `P0-1`, `P0-2`, `P1-1`–`P1-6`, `P2-1` |
| **`PU43`** | Domain 2 — Pattern Asserts, InitiatedContent, Separator Policies & Parser PoU Rollback | `P1-7`–`P1-14`, `P2-2`–`P2-4` |
| **`PU44`** | Domain 3 — EscapeBlock/EEC Round-Trip, Dynamic Empty Terminators, Separator MTA & Nils | `P1-15`–`P1-17`, `P2-5`, `P2-6` |
| **`PU45`** | Domain 4 — Standard Text `decimalSigned`, Pattern Affixes/Signs, Unsigned `-0` & `totalDigits` | `P1-18`–`P1-21`, `P2-7`–`P2-10` |
| **`PU46`** | Domain 5 — Text/ICU Calendar Rollover, Strict Checks, Packed Sign Codes & TZ DST | `P1-22`–`P1-25`, `P2-11`–`P2-14` |
| **`PU47`** | Domain 6 — Unparser Measurement Context, Postfix/Replay Suspensions & XPath Edge Cases | `P1-26`–`P1-33`, `P2-15`–`P2-18` |
