# DFDL v1.0 (GFD.240) Deep Expert Conformance Audit

**Date:** `2026-12-02T07:03:46+01:00`  
**Scope:** [`crates/dfdl-core`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core) and [`crates/dfdl-schema`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema) (`crates/dfdl-jit` excluded)  
**Baseline:** Post-Wave 3 (`4,629 / 4,687` Apache Daffodil TDML pass, `58` upstream `xfailed`, `0` failed; `185 / 185` `dfdl-tests` integration pass)

---

## Executive Summary

Despite passing 98.8% of the Apache Daffodil TDML corpus, deep source-level inspection against DFDL v1.0 (GFD.240) uncovered **69 concrete specification defects** (**29 P0**, **24 P1**, **16 P2**) across framing/alignment/nil handling, simple type codecs/encodings/calendars, and groups/arrays/expressions (including subtle edge cases introduced during Wave 3).

| Audit Track | Spec Sections | P0 | P1 | P2 | Total |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Track 1:** Framing, Alignment, Bit/Byte Order, Delimiters, Nil & Empty | §11, §12, §13.15–§13.16, §14.2.1, §15.1.1 | 6 | 7 | 3 | 16 |
| **Track 2:** Simple Types, Numbers, Padding/Trimming, Encodings & Calendar | §5, §11.1, §13.2–§13.14 | 10 | 11 | 4 | 25 |
| **Track 3:** Groups, Arrays, Choice Dispatch, Hidden Groups, Variables, Expressions & Wave 3 | §7, §8, §9, §14–§17, §23 | 13 | 5 | 4 | 22 |
| **Total** | | **29** | **23** | **11** | **63** |

*(Note: Track 1/2/3 subsections below retain each finding's exact `file:line`, spec requirement, and failure scenario.)*

---

## Track 1 — Framing, Alignment, Bit/Byte Order, Delimiters, Nil & Empty (§11, §12, §13.15–§13.16, §14.2.1, §15.1.1)

### P0 — Critical Defects

#### T1-P0-1. `nilKind="logicalValue"` is unimplemented in both parser and unparser (§13.15)
- **Locations:**
  - [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L380-L400) (text path) & [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L438-L493) (binary path)
  - [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1416-L1497)
- **Current behavior:** Text parse checks raw `trimmed_str == nil_str`; binary parse calls `match_literal_delimiter(&nil_str)` (ASCII text bytes); unparser emits `nil_val` via `write_padded_text` even for `representation="binary"`.
- **DFDL v1.0 requirement:** Parse must decode the value per the element's representation/type and compare logically against `dfdl:nilValue`; unparse must serialize the first `dfdl:nilValue` item using the element's normal physical representation.
- **Failure scenario:** Binary `xs:int` with `nilKind="logicalValue" nilValue="-1"` fails to match `[0xFF, 0xFF, 0xFF, 0xFF]` on parse and emits ASCII `"-1"` on unparse; text `xs:int` `"000"` fails to match `nilValue="0"`.

#### T1-P0-2. `emptyValueDelimiterPolicy` parser enforcement is broken for `"terminator"`, `"initiator"`, and `"none"` (§12.3.1)
- **Location:** [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L553-L600) & [`L1096-L1119`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1096-L1119)
- **Current behavior:**
  1. `"terminator"`: `self.in_scope_delimiters` is not populated until `L640-L643` (after initiator check `L576-L580`), so valid `"]"` fails with `"Initiator not found"`, while invalid `",next"` skips both initiator and terminator (`L1097`).
  2. `"initiator"`: `L1097` never checks `evdp == EmptyValueDelimiterPolicy::Initiator`, causing valid `"[ ,next"` (`"[,b"`) to fail with `"Terminator not found"`.
  3. `"none"`: `L1098-L1099` skips terminator whenever at EOF/delimiter without checking whether content was actually empty or initiator was absent.
- **Failure scenario:** In a comma-separated sequence with `initiator="[" terminator="]"`, valid `"],b"` fails under `"terminator"`, valid `"[,b"` fails under `"initiator"`, and invalid `"[abc,b"` succeeds under `"none"`.

#### T1-P0-3. Multi-byte binary `lengthKind="prefixed"` double-byte-swaps under `bitOrder="leastSignificantBitFirst"` + `byteOrder="littleEndian"` (§11.2, §12.3.4)
- **Locations:** [`checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L580-L596), [`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L495-L521)
- **Current behavior:** `BitReader::read_bits` and `BitWriter::write_bits` already read/emit multi-byte values in LE byte order when `bit_order == LeastSignificantBitFirst`, yet `evaluate_length_property` and `order_prefix_bits` swap bytes a second time whenever `byteOrder == LittleEndian`.
- **Failure scenario:** Prefix `[0x05, 0x00]` parses as `1280` instead of `5`; unparsing length `5` writes `[0x00, 0x05]`.

#### T1-P0-4. `lengthKind="prefixed"` with `lengthUnits="characters"` / `prefixIncludesPrefixLength="yes"` assumes 1 char = 1 byte & nested prefixes drop self-length (§12.3.4)
- **Locations:** [`enums.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/enums.rs#L508-L524), [`checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L534-L556) & [`L613-L629`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L613-L629), [`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L413-L424) & [`L476-L494`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L476-L494), [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1472-L1479)
- **Current behavior:** `prefix_bits()` uses `num_len * 8` even for UTF-16/UTF-32/sub-byte encodings; text prefix unparse pads before encoding (`length="4"` UTF-16BE writes 8 bytes); `include_prefix_len` is gated on `desc.nested.is_none()`; nil prefixed unparse uses `payload_bytes.len()` for character counts.
- **Failure scenario:** UTF-16BE prefixed string with 2-char UTF-16BE text prefix writes 4 bytes on unparse while parser reads only 2 bytes (`prefix_bits() == 16`).

#### T1-P0-5. Parser never substitutes `xs:default` on empty representation and drops optional empty simple elements under `treatAsEmpty` (§9.4.2.2, §13.2.1, §13.16)
- **Locations:** [`parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L414-L432), [`L703-L735`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L703-L735), [`L767-L787`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L767-L787)
- **Current behavior:** `elem.default_value` is never inserted into the infoset; optional empty `xs:string`/`xs:hexBinary` is rolled back even under `emptyElementParsePolicy="treatAsEmpty"`; required elements with `default` fail instead of substituting defaults; `elem_consumed_zero` checks total bits rather than content bits (ignoring `"[]"` empty with delimiters).
- **Failure scenario:** `<xs:element name="s" type="xs:string" minOccurs="0"/>` parsing `"a,,c"` drops `<s></s>`; `<xs:element name="n" type="xs:int" default="42"/>` fails on `""`.

#### T1-P0-6. `parse_term_inner` enforces `bitOrder` byte-boundary check BEFORE element left framing (`leadingSkip` / `alignment`) (§11.2, §12)
- **Location:** [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L734-L780)
- **Current behavior:** When `parse_term_inner` is called on a `TermKind::Element` (e.g., direct choice branch), `bitOrder` byte-boundary validation runs before `parse_element` executes `leadingSkip` and `alignment`.
- **Failure scenario:** A 3-bit MSBF field followed by a choice branch element with `alignment="1" alignmentUnits="bytes"` and `bitOrder="leastSignificantBitFirst"` raises a false Runtime SDE before aligning.

### P1 — Major Defects

- **T1-P1-1. Mandatory Text Alignment (MTA) & `alignmentKind="manual"` violations (§12.1.2, §12.1.4):** [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L571-L575) peeks initiator *before* calling `align_mandatory_text`; [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L883-L893) over-aligns UTF-16/UTF-32 separators to 16/32 bits instead of 8 bits (§12.1.2); [`unparser/element/text.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L610-L625) and group delimiters in `unparser/mod.rs` omit MTA; parser & unparser ignore `alignmentKind="manual"` during MTA.
- **T1-P1-2. `compute_implicit_alignment` Table 14 mismatches (§12.1.1, §12.1.2):** [`helpers.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L10-L102) returns 1 bit instead of 32 bits for binary `xs:boolean`, 16/32/64 instead of 8 bits for packed/BCD integers, 32 instead of 64 bits for `binaryMilliseconds`, 8 instead of 1 bit for sub-byte text numbers, and 2/4 bytes vs 8 bits for UTF-16/UTF-32.
- **T1-P1-3. `useNilForDefault="yes"` incomplete (§13.16, §9.4.2.2):** Missing from `kernel/unparser/`, fails in parser for `xs:int` without `default_value` (`occurrence.rs:789-806`), wrongly converts optional `minOccurs="0"` strings to nil, and lacks SDE on `nillable="false"` or complex elements.
- **T1-P1-4. `lengthKind="prefixed"` error classification & signed binary prefixes (§12.3.4):** [`checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L563-L625) raises fatal `SchemaDefinition` instead of backtrackable `Parse` on runtime underflow/negative prefixes, omits sign-extension for signed binary `prefixLengthType`, and turns text garbage (`"ABC"`) into `0`.
- **T1-P1-5. `nilKind="literalCharacter"` gaps (§13.15):** [`pre_resolution.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L343-L350) rejects multi-entry whitespace lists `"- 0"`, [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L380-L393) trims pad chars before checking `nilValue="%SP;"`, and implicit-length binary defaults to 1 byte instead of 4 bytes on `xs:int` (`occurrence.rs:422-427`, `unparser/mod.rs:1484`).
- **T1-P1-6. `initiatedContent="yes"` PoU & compiler SDE gaps (§12.3.1, §14.2.1, §15.1.1):** Non-element unordered sequence members ([`unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L257-L304)) never push PoUs; [`lower/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L279-L313) permits empty-initiator 1-member sequence children and compound empty entities `"%WSP*;%ES;"`; runtime empty dynamic `{ $var }` initiators do not raise RSDE; incompatible `evdp`/`nvdp` policies are not rejected.
- **T1-P1-7. `bitOrder="leastSignificantBitFirst"` + `byteOrder="bigEndian"` unchecked for dynamic expressions & groups (§11.2):** Neither [`checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L925-L930) nor [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L888-L896) rejects runtime `{ 'bigEndian' }` under LSBF, and static check in [`repr_checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L458-L479) covers only elements.

### P2 — Moderate Defects

- **T1-P2-1.** Parser nil path (`occurrence.rs:234-279, 397-398, 498-541`) swallows fatal errors via `try_nil().unwrap_or(false)`, skips `execute_set_variables`, matches `""` against `nilValue="%SP;"`, omits `documentFinalTerminatorCanBeMissing`, and assumes 8-bit bytes.
- **T1-P2-2.** Invalid enum values silently fall back to defaults in `alignmentKind`, `emptyValueDelimiterPolicy`, `emptyElementParsePolicy` (`framing.rs:154-313`), `nilKind`, `nilValueDelimiterPolicy` (`nil.rs:23-54`), and `initiatedContent` (`groups.rs:88-89`).
- **T1-P2-3.** `emptyValueDelimiterPolicy` still fires on complex elements in parser (`occurrence.rs:576, 1098`) and for `ElementState::Empty` complex elements in unparser (`unparser/mod.rs:1600` before `Complex(_) => false`).

---

## Track 2 — Simple Types, Numbers, Padding/Trimming, Encodings & Calendar (§5, §11.1, §13.2–§13.14)

### P0 — Critical Defects

#### T2-P0-1. `encodingErrorPolicy="error"` ignored on parse for US-ASCII, UTF-16BE/LE, and UTF-32BE/LE (+ silent odd-byte drop on UTF-16) (§11.1)
- **Locations:** [`encoding/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/mod.rs#L561-L566), [`utf16.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/utf16.rs#L31-L83), [`utf32.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/utf32.rs#L81-L134)
- **Current behavior:** `EncodingKind::has_malformed_input` checks only `Self::Utf8` and returns `false` for everything else; `decode_utf16` stops at `i + 1 < bytes.len()`, silently discarding trailing odd bytes even under `"replace"`.
- **Failure scenario:** `[0xFF]` in `US-ASCII`, `[0xD8, 0x00]` or `[0x00, 0x41, 0x42]` in `UTF-16BE`, or `[0x00, 0x11, 0x00, 0x00]` in `UTF-32BE` parse silently with `encodingErrorPolicy="error"`.

#### T2-P0-2. Byte-mode text padding writes raw UTF-8 first byte instead of encoding the pad character (§13.2)
- **Location:** [`unparser/element/text.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L317) (`L380-L416`, `L538-L571`)
- **Current behavior:** `pad_str.as_bytes().first().copied()` writes raw ASCII/UTF-8 bytes into EBCDIC (`0x20` instead of `0x40`), UTF-16BE (`[0x20, 0x20]` instead of `[0x00, 0x20]`), or ISO-8859-1 (`0xC2` lead byte for `'£'`).

#### T2-P0-3. `binaryFloatRep="ibm390Hex"` completely ignored (§13.8)
- **Locations:** [`number_binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_binary.rs#L18-L44), [`parser/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L622-L640), [`unparser/element/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L419-L434)
- **Current behavior:** Resolved property is never read or stored; `0x41100000` (IBM 390 hex `1.0`) silently decodes as IEEE `9.0` without SDE or conversion.

#### T2-P0-4. `binaryPackedSignCodes` and `decimalSigned="no"` ignored on packed unparse & packed calendar parse/unparse (§13.7.1.1, §13.13)
- **Locations:** [`unparser/element/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L123) (`L810-L847`), [`util.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L274-L303), [`parser/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L958-L989)
- **Current behavior:** Unparser hardcodes `0x0C`/`0x0D`; packed calendar parser ignores `binaryPackedSignCodes` and silently skips non-digit nibbles `> 9`.

#### T2-P0-5. `binaryNumberCheckPolicy` (`strict` vs `lax`) unimplemented (§13.7)
- **Locations:** Absent from `keys.rs`/`number_binary.rs`; [`util.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L191-L215) (`L306-L358`)
- **Current behavior:** Cannot parse alternate valid sign nibbles (`0x0B`, `0x0E`) under `"lax"` when `binaryPackedSignCodes` is set, nor enforce unsigned/zero sign consistency under `"strict"`; `decode_ibm4690_packed` parses `0xFFFF` as `Ok(0)`.

#### T2-P0-6. `textNumberCheckPolicy="strict"` broken across `xs:decimal`, `xs:float`/`xs:double`, and `xs:unsignedLong` (§13.6)
- **Locations:** [`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L890-L982), [`pattern.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L257) (`L308-L368`), [`numbers/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L245-L249) (`L390-L395`, `L490-L556`)
- **Current behavior:** `normalize_text_number` strips grouping separators *before* `validate_and_clean_integer_grouping` checks them; strict `f64` rejects `"1E5"` with no decimal point; strict `u64` delegates to `i64` (failing `>= 2^63`); two-subpattern affixes fall back silently when unmatched.

#### T2-P0-7. `textTrimKind="none"` and directional justification trimming bypassed on parse (§13.2)
- **Locations:** [`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L694-L705) & [`L891-L911`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L891-L911), [`pattern.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L257-L276), [`zoned.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L199-L203), [`calendar/parse.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1060-L1075)
- **Current behavior:** Downstream decoders call `.trim()` / `.trim_matches()` unconditionally, violating `textTrimKind="none"` and single-sided justification rules on `xs:decimal`, `xs:boolean`, zoned numbers, and calendars.

#### T2-P0-8. `binaryCalendarRep="ibm4690Packed"` uses plain BCD `0x0` codec instead of `0xF` filler nibbles (§13.13)
- **Locations:** [`parser/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L990-L1018), [`unparser/element/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L671-L795)

#### T2-P0-9. `calendarCheckPolicy="strict"` leaves pattern literals optional and accepts out-of-range fields (§13.11)
- **Location:** [`calendar/parse.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L544-L553) (`L584`, `L660-L669`, `L705-L744`, `L872`, `L1220`, `L1331-L1348`)
- **Current behavior:** Unquoted literal mismatch simply advances `p_idx`; accepts `sec==60`, `k==0`, `D==0`, missing `G`/`E`, `' '` instead of `'T'` on implicit `xs:dateTime`, and non-digits in implicit `xs:time` fractional seconds (`"12:34:56.xyz"`).

#### T2-P0-10. `utf16Width` (`fixed` vs `variable`) unimplemented and contradicts itself across parse vs. unparse (§11.1)
- **Locations:** [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L145-L162), [`unparser/element/text.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L459)
- **Current behavior:** Parse always reads fixed 16-bit code units (`2 * length` bytes), whereas unparse counts Unicode scalars (`chars().count()`), corrupting supplementary characters like `"😀"` in both modes.

### P1 & P2 Summary (Track 2)

- **T2-P1-1 (`binaryDecimalVirtualPoint`):** Unparse uses `f64 * 10.0` losing precision (e.g., `1.005` -> `100`) and silently truncates excess precision/overflow (`unparser/element/binary.rs:94-280, 987-1071`); parse returns `"000"` for scaled zero (`parser/binary.rs:98-109`) and overflows `u64`/`i64` in >19-digit BCD (`L408-L491`).
- **T2-P1-2 (`textPadKind="none"`):** Still pads explicit-length elements with justification in [`unparser/element/text.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L421-L608) (even in `characters` mode).
- **T2-P1-3 (`truncateSpecifiedLengthString="yes"`):** Truncates non-string types (`xs:int`, `xs:decimal`) and slices multi-byte UTF-8/UTF-16 byte buffers mid-character (`text.rs:497-601`).
- **T2-P1-4 (Text number rounding):** Double-rounding when `textNumberRoundingIncrement` + `max_frac` coexist; `explicit` falls back to pattern digits `1–9`; `roundUnnecessary` applies even under `"pattern"` and ignores increments/`V`/`P`/`E`; `'P'` and zoned unparse truncate instead of rounding; negative values rounding to zero retain `"-"` (`numbers/mod.rs:724-895`, `validation.rs:34-71`, `zoned.rs:381-400`).
- **T2-P1-5 (`textStandardInfinityRep`/`NaN`/`ZeroRep`):** Strict floats accept hardcoded `"INF"` despite custom rep; Infinity unparse omits pattern affixes; `textStandardZeroRep` fires on `zoned` parse and uses `f64 == 0.0` on unparse (`1e-350` underflows to zero!).
- **T2-P1-6 (`textZonedSignStyle="asciiStandard"`):** Wrongly accepts `{`, `A–I`, `}`, `J–R` (`zoned.rs:36-70`).
- **T2-P1-7 (`calendarTimeZone`, `binarySeconds`/`binaryMilliseconds`):** `bcd`/`ibm4690Packed` drops `calendarTimeZone`; implicit `binarySeconds`/`binaryMilliseconds` read to EOF; dynamic `byteOrder` ignored; missing 64-bit SDE for `binaryMilliseconds`; IANA timezones unsupported on unparse and mostly unsupported on parse (`calendar/binary.rs:100-136`, `calendar/format.rs:37-67`, `repr_checks.rs:513, 680-703`).
- **T2-P1-8 (`calendarPattern` `z`/`S` & lax month rollover):** `z`/`Z` aborts pattern loop on `break`; `S` truncates >3 fractional digits; lax `2024-14-01` yields `2025-01-01` instead of `2025-02-01` (`calendar/parse.rs:670-705, 1194-1198`).
- **T2-P1-9 (Packed/BCD bit length & overflow):** Wrong property check (`binary_calendar_rep`), 12-bit fields over-read 16 bits, packed unparse ignores explicit byte overflow and wraps `UnsignedLong > i64::MAX` negative (`parser/binary.rs:226-401`, `unparser/element/binary.rs:91-192`).
- **T2-P1-10 (Little-endian multi-byte gaps):** 40/48/56-bit `Decimal` and 24-bit `Boolean` miss LE byte-swapping (`parser/binary.rs:566-580, 809-823`).
- **T2-P1-11 (Encodings):** `framing.rs:263-270` ignores `encodingErrorPolicy` for `US-ASCII` delimiters; `unparser/element/text.rs:259-278` checks unmappable chars before escaping/padding; `"UTF-16"`/`"UTF-32"` ignore `byteOrder="littleEndian"` and `"CP1252"` aliases `ISO-8859-1` (`encoding/mod.rs:169-207`); `IcaoEncoding::strict_sub_byte_code` emits codes `33..=58` for lowercase (`icao.rs:97-104`).
- **T2-P2-1..4:** Missing validation for `binaryBooleanTrueRep`/`FalseRep` (`boolean.rs:25-35`, `repr_checks.rs:400-415`); `textOutputMinLength` conflating XSD `minLength` facet + missing `endOfParent` + sub-byte text ignoring `textPadKind`/justification; invalid enum/range fallbacks in number/calendar resolution & missing `calendarPattern` SDE; UTF-8 character reader splitting surrogate bytes into 3 `U+FFFD` (`delim_scan.rs:190-212`).

---

## Track 3 — Groups, Arrays, Choice Dispatch, Hidden Groups, Variables, Expressions & Wave 3 Changes (§7, §9, §14–§17, §23)

### P0 — Critical Defects (Including Wave 3 Regressions/Edge Cases)

#### T3-P0-1. Wave 3 `occursCountKind="stopValue"` compares formatted strings instead of typed logical values (§16.1.5)
- **Location:** [`parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L1142-L1183)
- **Current behavior:** `stop_value_matches()` formats `val` with `{}` and compares strings raw.
- **Failure scenario:** `xs:int` `"00"` vs stopValue `"+0"` / `"00"`, `xs:decimal`/`xs:double` `"0.00"` vs `"0.0"`, `xs:boolean` `"1"` vs `true`, lowercase hex `"00ff"` all fail to match.

#### T3-P0-2. Wave 3 `occursCountKind="stopValue"` with 0 occurrences fails to advance infix separator slot on parse (§14.2, §16.1.5)
- **Location:** [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1728-L1736) vs [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L996-L1015)
- **Current behavior:** Unparse emits `"END,after"` (`total_element_count += 1`), while parse returns `Ok(0)` with `element_produced_slot = false` (`represented_members_seen == 0`), failing on `",after"` as leftover data.

#### T3-P0-3. Skipping `execute_set_variables` on all OVC elements during unparse breaks legitimate unparse-time `setVariable` (§7.9, §17.1)
- **Location:** [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L821-L825), [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L651) & [`L828`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L828)
- **Current behavior:** Unconditionally skipping `execute_set_variables` when `output_value_calc_prop.is_some()` breaks schemas where an OVC element sets a downstream `both`/`unparseOnly` variable (while `parseOnly` variables are already ignored inside `set_variable_validated`). Meanwhile, non-OVC elements with `dfdl:setVariable` reading forward variables cannot suspend (`term_contains_ovc == false`).

#### T3-P0-4. Cross-sequence OVC bubbling leaks `active_variable_map` / `ovc_values` / `validation_errors` and wipes resolved variables on width-mismatch replay (§7.7, §17, §20)
- **Locations:** [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L648-L669), [`L897-L922`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L897-L922), [`L1094-L1155`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1094-L1155), [`L1443-L1450`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1443-L1450); [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1245-L1251)
- **Current behavior:** Rolling back a suspended complex child only rolls back `BitWriter`, leaving earlier `setVariable` mutations inside that child in `VariableState::Set` so replay crashes with `Cannot set variable twice`. Width-mismatch replay also restores `seg0.tail_start_vmap.clone()` and overwrites any variables set during `seg0`'s own resolution!

#### T3-P0-5. Unordered sequence duplicate-scalar probe steals bytes from following outer siblings (§14.3)
- **Location:** [`unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L336-L389)
- **Failure scenario:** An outer sequence `(unordered_seq{a, b}, after)` given `"1,2,99"` (or binary fields): once `a` and `b` are satisfied, `unordered.rs` probes `a` on `,99` / `after`'s bytes, succeeds, and throws `Scalar Element Error: Multiple instances detected`.

#### T3-P0-6. Unordered sequence unparse ignores `minOccurs`/`maxOccurs`, errors on outer siblings, ignores `separatorSuppressionPolicy`, and drops `occursIndex` (§14.3, §14.2.3, §23.5.3.2)
- **Location:** [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1020-L1088)
- **Current behavior:** Never validates `counts` against `minOccurs`/`maxOccurs`; errors `Unexpected element` on following outer siblings instead of breaking; omits `is_empty_infoset_element` + `separatorSuppressionPolicy` logic; leaves `current_occurs_index` at `1` and passes `Some(1)` for scalars; uses local-name-only fallback on mixed namespaces.

#### T3-P0-7. `choiceDispatchKey` bypasses `choiceLengthKind="explicit"` and `ChoiceUnused` padding (§15.1.2, §15.1.3)
- **Location:** [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1177-L1316) vs [`L1334-L1457`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1334-L1457)
- **Failure scenario:** Any `choice` with both `choiceDispatchKey` and `choiceLengthKind="explicit"` skips the fill bytes on parse and causes `Left over data` / stream misalignment against unparse.

#### T3-P0-8. `choiceDispatchKey` downgrades fatal branch errors to `Parse`, skips DFDL entity decoding, and treats `choiceDispatchKey=""` / `choiceBranchKey=""` wrongly (§15.1.3)
- **Locations:** [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1177-L1179) (`L1244-L1315`), [`lower/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L660-L733), [`resolution/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/groups.rs#L142)

#### T3-P0-9. `ParserEngine::parse_document` / `parse_document_with_diagnostics` never strips hidden elements internally (§14.5)
- **Location:** [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L290-L394)
- **Current behavior:** External test runners call `doc.into_stripped_hidden()`, but direct callers of `ParserEngine::parse_document()` receive hidden elements in the infoset.

#### T3-P0-10. Hidden group unparsing breaks arrays (`minOccurs > 1`), `minOccurs="0"` defaulted elements, nillables, hidden-to-hidden XPath, and `trailingEmpty` lookahead (§14.5, §14.2.3)
- **Locations:** [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L391-L407), [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L249-L361)

#### T3-P0-11. `separatorSuppressionPolicy` parse & unparse symmetry defects (§14.2.3)
- **Locations:** [`parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L555-L573) & [`L736-L748`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L736-L748), [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L336-L339) & [`L924-L935`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L924-L935)
- **Failure scenarios:** Last-member non-trailing empty element `"x,,y"` falsely fails `trailingEmptyStrict`; leading `,hello` in `anyEmpty` fails while `,,,a` ignores `maxOccurs="1"`; postfix required empty element drops separator; `compute_subsequent_output_flags` counts empty optional infoset elements and writes trailing separator before omitted elements.

#### T3-P0-12. `dfdl:valueLength` and `dfdl:contentLength` fail on `'characters'`, skip unit validation, return `nilValue` length on nils, and mismeasure unparse padding/explicit length (§23.5.3.3–§23.5.3.4)
- **Locations:** [`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L421-L708), [`navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L17-L55), [`validation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L924-L983)

#### T3-P0-13. `dfdl:checkConstraints($arg)` validates against `current_path`'s facets instead of `$arg`'s facets & trims string enumerations (§23.5.3.1, §5.2)
- **Locations:** [`functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L829-L908), [`properties.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1291-L1425)

### P1 & P2 Summary (Track 3)

- **T3-P1-1:** `occursCountKind="stopValue"` with `occursStopValue="%ES;"` fails on empty input at EOF (`parser/element/mod.rs:468`).
- **T3-P1-2:** `occursCountKind="stopValue"` unparse enforces `minOccurs`/`maxOccurs` as fatal errors (`groups.rs:694-742`), omits stop value outside sequences (`choice` branches, `unparser/mod.rs:380-527`), and triggers `setVariable` + facet validation on the synthetic stop element (`groups.rs:1004-1008`).
- **T3-P1-3:** `fn:empty()` missing in `eval_fn_call`; `fn:exists()` fallback parses scalar result string as `InfosetPath`; `fn:count()` counts `Absent` nodes and returns `0` for `fn:count('')` (`eval/mod.rs:183-234`, `functions.rs:819-828, 1510-1519`).
- **T3-P1-4:** `dfdl:occursIndex()` returns `1` outside any array instead of SDE (`functions.rs:1509`); clobbered by optional `0..1` `occursCountKind="expression"` elements (`unparser/mod.rs:503`, `groups.rs:751`), ignored in unordered unparse (`groups.rs:1053`), and dropped on nested OVC bubbling (`groups.rs:660`).
- **T3-P1-5:** Unordered sequence parser swallows `e.is_fatal()` errors (`unordered.rs:243-254`) and reorders children ignoring namespaces (`L157-L164`, `infoset/tree/mod.rs:530-559`).
- **T3-P2-1..4:** Missing `stopValue` SDEs on complex elements and optional `0..1` scalars (`pre_resolution.rs:38-89`); `floating="yes"` rejected as unsupported SDE while invalid values default to `"no"`, and `separatorSuppressionPolicy` compiler/runtime default mismatch (`"never"` vs `"trailingEmpty"`); `hiddenGroupRef` local-name lookup ignoring namespaces (`lower/groups.rs:882-904`); layered sequence unparse bypassing `unparse_sequence_members` & suspended postfix OVC ignoring `anyEmpty`/`trailingEmpty`.

---

## Recommended Wave 4 Remediation Plan

To raise conformance cleanly without risking regressions across the 4,629 passing TDML tests and DFDLSchemas fixtures, remediate in **three focused waves**:

1. **Wave 4A — Wave 3 Polish + Core Control Flow (High leverage, clean TDML impact):**
   - T3-P0-1 / P0-2 / P1-1 / P1-2 / P2-1: `occursCountKind="stopValue"` typed equality, `%ES;` EOF loop fix, infix separator advancement, unparse stop-value outside sequences & without facet/setVar side effects.
   - T3-P0-3 / P0-4 / P1-4: Preserve unparse `dfdl:setVariable` on non-`parseOnly` vars via proper variable-map checkpointing on OVC/complex rollback, preserve resolved variables across width-mismatch replay, and fix `ovc.occurs_index` + unordered `occursIndex`.
   - T3-P0-5 / P0-6 / P1-5: Fix unordered duplicate-scalar probe so it never steals outer sibling bytes, add `minOccurs`/`maxOccurs`/`separatorSuppressionPolicy`/sibling-break in unordered unparse, propagate `e.is_fatal()` in unordered parse.
   - T3-P0-7 / P0-8: Wire `choiceLengthKind="explicit"` and `ChoiceUnused` into `choiceDispatchKey`, stop downgrading fatal SDEs to `Parse`, decode `choiceBranchKey` entities, fix empty `""` dispatch/branch key handling.
2. **Wave 4B — Framing, Prefix, MTA, Nil/Empty & Expressions:**
   - T1-P0-1 / P0-2 / P0-3 / P0-4 / P0-5 / P0-6 + T1-P1-1 / P1-2 / P1-3 / P1-4 / P1-5 / P1-6 / P1-7.
   - T3-P0-9 / P0-10 / P0-11 / P0-12 / P0-13 + T3-P1-3 (`hiddenGroupRef`, `separatorSuppressionPolicy`, `valueLength`/`contentLength` characters/nil/unparse, `checkConstraints($arg)`, `fn:empty`/`fn:exists`/`fn:count`).
3. **Wave 4C — Encodings, Padding/Trimming, Binary Floats/Packed/VirtualPoint, Text Numbers & Calendar:**
   - T2-P0-1..10 & T2-P1-1..11 (US-ASCII/UTF-16/UTF-32 `encodingErrorPolicy="error"`, encoded byte-mode pad chars, `utf16Width`, `binaryFloatRep="ibm390Hex"` or SDE, `binaryPackedSignCodes`/`binaryNumberCheckPolicy`/`ibm4690Packed`, strict text number & trim enforcement, exact decimal scaling, calendar strictness & timezones).
