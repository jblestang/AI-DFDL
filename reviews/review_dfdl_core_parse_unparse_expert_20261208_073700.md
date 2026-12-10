# OGF DFDL v1.0 Parse/Unparse Conformance Review — `crates/dfdl-core`

- **Review Date**: 2026-12-08
- **Normative Standard**: OGF DFDL v1.0 Specification (`GFD-P-R.240`) & W3C XPath 2.0 / XSD 1.0
- **Scope**: `crates/dfdl-core` parse and unparse conformance across all 6 functional domains (`io`, `encoding`, `kernel/parser`, `kernel/unparser`, `expr`, `infoset`, `schema/ir`, `limits`, `util`), post-Waves `PU18`–`PU23`.
- **Exclusions**: Intentional Apache Daffodil TDML / workspace contract preservations are excluded from defect counts:
  - `DelimitedTests.tdml::NumSeq_13a` (empty statement-carrier sequence separator)
  - `SimpleTypes-padding` (`TextTrimKind::PadChar` justification mapping) & `SimpleTypes.tdml::padding_escape`
  - `zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit`
  - `TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1` / `OneOnly2`
  - `outputValueCalc2.tdml` (`allow_unsigned_ovc`)
  - `timeFormatting7` (`k=0`), calendar `'S'` millisecond truncation, `timeZoneFormats9` (`GMT±`), `calendarCenturyStart`, `binaryMilliseconds` `.{:03}000`, packed 4-bit Parse/Unparse error kinds
  - `Functions.tdml::not_04` / `not_05` / `not_07` / `not_08`, `Functions.tdml::integer_constructor_05` (`xs:integer('-184.7')` -> `-184`), `Functions.tdml::empty_07` / `exists_07` (`anyEmpty` `prefix`/`infix` required empty complex element separator)
  - `SequenceGroup.tdml::nestedGroupRefs5` (scalar `parsed` Choice branch cap)
  - Standalone `{ true }` / `{ false }` evaluation, `dfdl-schema` compile-time variable default lookup fallback (`in_scope_namespaces.is_empty()` / `schema_target_namespace`), `delimsCheck` greedy `%WSP*;`, ADEXP outer-separator exclusion, and `DFDLErrorKind::TypeError` error-matching variant.

---

## Executive Summary

| Domain | Scope | P0 | P1 | P2 | Total |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **1. IO, Encodings, Framing, Layers & Length Kinds** | `io/*`, `encoding/*`, `kernel/layer.rs`, `framing.rs`, prefix/pattern/endOfParent/skip/bitOrder | 2 | 6 | 1 | **9** |
| **2. Parser Engine, PoU, Statements, Groups & Coercion** | `parser/{mod.rs, element/*}`, `infoset/*`, `limits.rs`, `resolution/groups.rs` | 0 | 9 | 3 | **12** |
| **3. Delimiters, Escape Schemes, Nils & Strings** | `delimiters/*`, `text/{read_payload.rs, parse_scalar.rs}`, `escape.rs`, `resolution/{nil.rs}` | 1 | 5 | 3 | **9** |
| **4. Text Numbers, Patterns, Rounding, Zoned & Booleans** | `numbers/*`, `parse_scalar.rs`, `resolution/number_text.rs` | 1 | 4 | 6 | **11** |
| **5. Binary Numbers, Binary Booleans, HexBinary & Calendars** | `binary.rs`, `calendar/*`, `unparser/element/binary.rs`, `resolution/{number_binary.rs, calendar.rs}` | 1 | 7 | 2 | **10** |
| **6. Unparser, Suspensions, OVC, Expressions & Variables** | `unparser/{groups.rs, validation.rs}`, `expr/*`, `schema/ir/{properties.rs, schema.rs}` | 0 | 6 | 3 | **9** |
| **Total Verified Findings** | | **5** | **37** | **18** | **60** |

---

## Domain 1: IO, Encodings, Framing, Layers & Length Kinds (`2 P0`, `6 P1`, `1 P2`)

### P0-1 — `dfdlx:layer` `LayerParseInput::InPlace` evaluates inner alignment against outer document bit position instead of 0-based layer-relative position (and diverges on mid-byte exit)
- **Locations & Symbols**:
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1332-L1389) (`ParserEngine::parse_term_inner_with_parent`, `LayerParseInput::InPlace` arm)
  - Contrast: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L940-L993) (`UnparserEngine::unparse_term_internal`, `TermKind::Sequence` layer branch)
- **DFDL Citation**: DFDLX Layer Specification (`dfdlx:layer` stream isolation / 0-based layer-relative bit position) & OGF DFDL v1.0 §12.1 (`dfdl:alignment`)
- **Current vs. Required Behavior**:
  - On unparse (`unparser/mod.rs:L944`), a fresh `BitWriter::new(...)` starts at bit position `0`, computes all inner alignments relative to layer start, and calls `sub_writer.flush()` (`L983`) before writing bytes into the outer stream (`L992`).
  - On parse, `LayerParseInput::Transformed` (`parser/mod.rs:L1278-L1283`) also creates a fresh 0-based `BitReader`, whereas `LayerParseInput::InPlace` parses directly on `self.reader` at the **outer document's bit position**. Inner elements with `alignment > 1 byte` (including `alignment="implicit"` on `xs:short`/`xs:int`/`xs:long`) compute `current_pos % align_bits` against the outer document offset instead of the layer-relative offset, and when `bit_limit` is `None` and the inner sequence ends mid-byte, parse leaves `self.reader` mid-byte while unparse flushes to a whole byte.
  - Required: `InPlace` layers must evaluate alignment and framing relative to layer start position `0` (symmetric with `Transformed` parse and layer unparse) and enforce consistent byte-boundary exit semantics.
- **Minimal Concrete Trigger**: Outer sequence has `a` (`xs:unsignedByte`, 1 byte, leaving outer pos = 8 bits), followed by `<xs:sequence dfdlx:layer="fl:fixedLength">` (`$fixedLength = 4`) containing `b` (`xs:unsignedByte`, `alignment="1"`, `alignmentUnits="bytes"`) and `c` (`xs:unsignedShort`, `alignment="2"`, `alignmentUnits="bytes"`, `alignmentKind="automatic"`). On `[0x01, 0x02, 0x00, 0x03, 0x04]`, `b` reads bits 8..16, `c` sees `16 % 16 == 0` and skips 0 bytes (reading `c = 3` and discarding `0x04`), whereas unparsing `{a:1, b:2, c:3}` emits `[0x01, 0x02, 0x00, 0x00, 0x03]`.

### P0-2 — `read_prefix_length_desc` over-reads `div_ceil(8)` whole bytes for odd-nibble (`4 mod 8` bits) `bcd`, `packed`, and `ibm4690Packed` `prefixLengthType`
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1256-L1325) (`ParserEngine::read_prefix_length_desc`: `Packed` `L1260-L1265`, `Bcd` `L1284-L1305`, `Ibm4690Packed` `L1311-L1317`)
  - Contrast: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1224-L1265) (`UnparserEngine::write_prefix_length_desc`) & [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1376-L1453) (`write_nibble_packed_bytes`)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.4 (`dfdl:lengthKind="prefixed"`, `dfdl:prefixLengthType`), §13.7.1.2–§13.7.1.4
- **Current vs. Required Behavior**: Unparser writes exact 4-bit nibble widths (e.g., 12 bits = 3 nibbles for `length="12"` `lengthUnits="bits"`). `read_prefix_length_desc` computes `byte_count = bits.div_ceil(8).max(1)` (`L1260`, `L1284`, `L1311`) and loops `self.read_binary_bits(8)?`, reading 16 bits instead of 12 and consuming the first 4 bits of the element's payload (or failing with insufficient bits). Must read exact `bits` (reading a leading 4-bit nibble when `bits % 8 == 4` followed by whole bytes), symmetric with `write_nibble_packed_bytes` and `read_nibble_bytes`.
- **Minimal Concrete Trigger**: `prefixLengthType="bcd12"` (`xs:unsignedInt`, `binaryNumberRep="bcd"`, `lengthKind="explicit"`, `length="12"`, `lengthUnits="bits"`) on `val` (`xs:unsignedByte`, `lengthKind="prefixed"`, `lengthUnits="bits"`, `alignment="1"` `alignmentUnits="bits"`). Unparsing `val = 15` emits `[0x00, 0x4F]`; parsing `[0x00, 0x4F]` reads 16 bits (`0x00, 0x4F`) and fails with `Invalid BCD nibble in prefix length byte 0x4F` (and `val = 5`, `[0x00, 0x45]`, silently decodes prefix length `45`).

### P1-1 — `resolve_framing` compares bit-unit `leadingSkip`/`trailingSkip` directly against `max_skip_length_in_bytes`
- **Locations & Symbols**:
  - [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/framing.rs#L301-L309), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/framing.rs#L323-L330) (`resolve_framing`)
  - Contrast: [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L591-L607) (`validate_schema_ir`)
- **DFDL Citation**: OGF DFDL v1.0 §12.1.1 (`dfdl:leadingSkip`, `dfdl:trailingSkip`, `dfdl:alignmentUnits`)
- **Current vs. Required Behavior**: `resolve_framing` calls `limits.check_skip_length(leading_skip)` (`L302`) and `limits.check_skip_length(trailing_skip)` (`L323`) without dividing by 8 when `alignment_units == AlignmentUnits::Bits`, falsely rejecting skips > 1024 bits (128 bytes) against the default 1024-byte limit. Must convert bit-unit skips via `skip.div_ceil(8)` before checking `limits.max_skip_length_in_bytes`, matching `validate_schema_ir`.
- **Minimal Concrete Trigger**: `dfdl:alignmentUnits="bits"` + `dfdl:leadingSkip="2048"` (256 bytes < 1024-byte limit) raises `SchemaDefinition("Tunable Limit Exceeded Error: Property leadingSkip (2048) is larger than limit (1024)")`.

### P1-2 — `write_prefix_length_desc` fails with `ImplementationLimit` for binary `prefixLengthType` wider than 64 bits
- **Locations & Symbols**:
  - [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1266-L1294) (`UnparserEngine::write_prefix_length_desc`)
  - Contrast: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1370-L1430) (`ParserEngine::read_prefix_length_desc`)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.4 (`dfdl:prefixLengthType`)
- **Current vs. Required Behavior**: While `checks.rs` supports binary prefix lengths up to 8192 bits, `write_prefix_length_desc` (`L1293`) calls `self.writer.write_bits(prefix_val_u64, prefix_bits)?`, which rejects `prefix_bits > 64` with `ImplementationLimit` in `BitWriter::write_bits` (`bitstream.rs:L722`). Must emit multi-byte big-endian/little-endian zero-extended integer bytes (up to 8192 bits) when `prefix_bits > 64`.
- **Minimal Concrete Trigger**: `prefixLengthType="u128"` (`xs:nonNegativeInteger`, `representation="binary"`, `lengthKind="explicit"`, `length="16"`, `lengthUnits="bytes"`) on `<xs:element name="s" type="xs:string" dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes"/>`. Parsing `[0u8; 15] ++ [2, b'h', b'i']` succeeds; unparsing `"hi"` fails with `ImplementationLimit("Cannot write more than 64 bits in a single primitive operation")`.

### P1-3 — `read_prefix_length_desc` reads raw bytes instead of UTF-8 characters when text `prefixLengthType` uses `encoding="UTF-8"` and `lengthUnits="characters"`
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1101), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1171-L1180), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1486-L1499) (`ParserEngine::read_prefix_length_desc`)
  - Contrast: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1040-L1109) (`UnparserEngine::write_prefix_length_desc`)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.4 & §12.3.7 (`dfdl:lengthUnits="characters"` on variable-width UTF-8)
- **Current vs. Required Behavior**: Unparser pads text `prefixLengthType` by Unicode character count and writes all encoded UTF-8 bytes, whereas `read_prefix_length_desc` computes `num_len * 8` (`L1101`) and reads only `num_len` raw bytes via `read_binary_bits(8)`, truncating multi-byte UTF-8 pad/prefix characters. Furthermore, `L1486-L1498` divides `total_consumed_bits / 8` (byte count) instead of character count when `prefixIncludesPrefixLength="yes"` and `parent_units == Characters` under UTF-8. Must scan `num_len` UTF-8 characters when `desc.length_units == Characters && eff_enc == Utf8` and handle UTF-8 character counting consistently for `prefixIncludesPrefixLength="yes"`.
- **Minimal Concrete Trigger**: `prefixLengthType` = `xs:unsignedInt` (`representation="text"`, `encoding="UTF-8"`, `length="3"`, `lengthUnits="characters"`, `textPadKind="padChar"`, `textNumberPadCharacter="°"`, `textNumberJustification="right"`) on `xs:string` `"hello"`. Unparse emits `[0xC2, 0xB0, 0xC2, 0xB0, b'5', b'h', b'e', b'l', b'l', b'o']`; parse reads 3 bytes (`[0xC2, 0xB0, 0xC2]`) and fails with `Invalid text prefix length`.

### P1-4 — `evaluate_length_property_for_rep` for `LengthKind::Pattern` does not enforce Mandatory Text Alignment (MTA) before peeking bytes
- **Locations & Symbols**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L797-L868) (`ParserEngine::evaluate_length_property_for_rep`)
- **DFDL Citation**: OGF DFDL v1.0 §12.1.3 (Mandatory Text Alignment) & §12.3.5 (`dfdl:lengthKind="pattern"`)
- **Current vs. Required Behavior**: When reaching an element with `lengthKind="pattern"` and a byte-oriented encoding at a non-byte-aligned bit offset (possible on complex elements, `xs:hexBinary` with byte encoding, text elements with `alignmentKind="manual"`, or dynamic `encoding`), `checks.rs:L797-L856` peeks 8-bit shifted chunks directly from the unaligned bit position without enforcing MTA. Must call `enforce_mandatory_text_alignment(&eff_encoding, props.alignment_kind)?` before scanning the lookahead window.
- **Minimal Concrete Trigger**: 3-bit binary `flag`, followed by `payload` (`xs:hexBinary` or complex element, `encoding="ISO-8859-1"`, `alignment="1"`, `alignmentUnits="bits"`, `alignmentKind="automatic"`, `lengthKind="pattern"`, `lengthPattern="[A-Z]+"`) on `[0b101_00000, b'A', b'B']`. Parse peeks bit-shifted bytes `[0x02, 0x0A]`, matches 0 chars, and returns empty `payload` instead of advancing to bit 8 and matching `"AB"`.

### P1-5 — `precheck_sequence_bit_order_boundaries` raises a spurious Runtime SDE when switching `bitOrder` on a byte-aligned element that has sub-byte `leadingSkip`
- **Locations & Symbols**:
  - [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2581-L2658) (`UnparserEngine::precheck_sequence_bit_order_boundaries`, `L2618-L2645`)
  - Contrast: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1606-L1610) & [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L399-L403)
- **DFDL Citation**: OGF DFDL v1.0 §11.2 (`dfdl:bitOrder` byte-boundary rule)
- **Current vs. Required Behavior**: Both parser (`element/mod.rs:L399-L403`) and unparser (`unparser/mod.rs:L1606-L1610`) switch `bitOrder` BEFORE `leadingSkip` when already on a byte boundary (`pos % 8 == 0`). `precheck_sequence_bit_order_boundaries` adds `lead_bits` (`L2623`) first and checks `props.bit_order != known_bit_order` afterward (`L2635`), spuriously failing with Runtime SDE when a byte-aligned element switches `bitOrder` and has sub-byte `leadingSkip`.
- **Minimal Concrete Trigger**: Ordered separator-less sequence with explicit-length binary `e1` (`bitOrder="leastSignificantBitFirst"`, `byteOrder="littleEndian"`, `alignment="1"`, `alignmentUnits="bits"`, `leadingSkip="4"`, `length="4"`, `lengthUnits="bits"`) and `e2` (`bitOrder="leastSignificantBitFirst"`, `length="8"`, `lengthUnits="bits"`). Parsing `[0xA0, 0xFF]` succeeds; unparsing fails with `Runtime Schema Definition Error: Can only change bitOrder on a byte boundary... Bit position 5 is not on a byte boundary`.

### P1-6 — Dynamic `dfdl:byteOrder` expression applicability asymmetry between parser and unparser
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1521-L1526), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1560-L1579) (`ParserEngine::parse_simple_value_with_content_start`)
  - [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1467-L1478) (`UnparserEngine::unparse_element_with_index_internal`)
- **DFDL Citation**: OGF DFDL v1.0 §11.2 (`dfdl:byteOrder` applicability) & §13.4 (`xs:string` always has text representation)
- **Current vs. Required Behavior**:
  1. `checks.rs:L1523` sets `needs_byte_order |= props.encoding_prop.is_expression()`. When `evaluate_dynamic_bo_enc` (`parser/mod.rs:L484-L491`) resolves a dynamic `encoding` to `"UTF-8"` and skips `byteOrder`, `checks.rs:L1560` sees `overrides.byte_order.is_none()` and evaluates `props.byte_order_prop` anyway (whereas unparse skips it).
  2. `unparser/mod.rs:L1475` computes `reads_byte_order` guarding `if st != DfdlSimpleType::HexBinary` but omits `DfdlSimpleType::String`, evaluating `byteOrder` on an `xs:string` inheriting `representation="binary"`.
- **Minimal Concrete Trigger**: Trigger A (parser): `<xs:element name="s" type="xs:string" dfdl:encoding="{ 'UTF-8' }" dfdl:byteOrder="{ $unsetVar }" dfdl:lengthKind="explicit" dfdl:length="2"/>` succeeds on unparse, fails on parse. Trigger B (unparser): `<dfdl:format representation="binary" byteOrder="{ $unsetVar }" encoding="UTF-8"/>` + `<xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>` succeeds on parse, fails on unparse.

### P2-1 — Unparser framing omits `is_inherently_msbf()` bit-order switch for inherently MSBF sub-byte encodings in delimiters and text prefixes
- **Locations & Symbols**:
  - [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L427-L449), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L476-L496) (`UnparserEngine::write_evaluated_delimiter`)
  - [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L691-L713) (`UnparserEngine::write_prefix_text_segment`)
  - Contrast: [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L991) & [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L802-L810)
- **DFDL Citation**: OGF DFDL v1.0 §11.1–§11.2 & packed MSBF encodings (`X-DFDL-US-ASCII-6-BIT-PACKED-MSB-FIRST`, `X-DFDL-ICAO-6-BIT`)
- **Current vs. Required Behavior**: `write_evaluated_delimiter` and `write_prefix_text_segment` omit the `eff_enc.is_inherently_msbf()` temporary switch to `BitOrder::MostSignificantBitFirst`, writing sub-byte delimiter/prefix codes in the writer's active bit order (e.g., `LeastSignificantBitFirst`) while the parser reads them in MSBF.
- **Minimal Concrete Trigger**: Outer `bitOrder="leastSignificantBitFirst"`, `byteOrder="littleEndian"`, byte-aligned element with a `prefixLengthType` or delimiter encoded in `X-DFDL-ICAO-6-BIT`: parser reads prefix/delimiter MSBF, unparser writes LSBF, breaking round-trip.

---

## Domain 2: Parser Engine, PoU, Statements, Groups & Coercion (`0 P0`, `9 P1`, `3 P2`)

### P1-7 — Same-name parent/child element corrupts relative XPath context in statements & dynamic length expressions
- **Locations & Symbols**:
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L648-L657) (`ParserEngine::execute_set_variables`)
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L293-L299), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L408-L419), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L562-L569), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L630-L641), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L697-L704), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1016-L1025)
- **DFDL Citation**: OGF DFDL v1.0 §23.2 (DFDL Expression Context & Path Navigation), §7.3.1, §7.4.1, §7.7.2, §12.3.3
- **Current vs. Required Behavior**: All 7 sites append the current element's name onto `builder.current_path()` using `if path.last_step().map(|s| s.local_name()) != Some(clean_name) { let _ = path.try_push(clean_name); }`. When a child element has the same local name as its open complex parent on `builder.stack`, `last_seg == Some(clean_name)` skips pushing the child step, leaving `.` pointing to the complex parent (`NoValue`) and `../sibling` resolving to the grandparent. Must distinguish whether the target element node is already open on top of `builder.stack` / `doc.root` rather than comparing local names.
- **Minimal Concrete Trigger**: Complex root `<item>` containing `<len>` (`xs:int`, `length="1"`) and child `<item>` (`xs:string`, `lengthKind="explicit"`, `length="{ ../len }"`, `<dfdl:assert test="{ . eq 'abc' }"/>`) on `"3abc"` fails with `Path '/len' does not exist`.

### P1-8 — `testKind="pattern"` discriminators and asserts on elements execute after `leadingSkip` and `alignment`
- **Locations & Symbols**:
  - [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L405-L443), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L696-L736) (`ParserEngine::parse_element_with_separators_inner`)
  - [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L66-L119) (`ParserEngine::parse_single_unordered_element_occurrence`)
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L105-L138) (`ParserEngine::parse_single_element_occurrence_with_stop`)
- **DFDL Citation**: OGF DFDL v1.0 §9.5 (Evaluation Order for Statement Annotations), §7.3.1, §7.4.1
- **Current vs. Required Behavior**: Unlike non-element terms (`parser/mod.rs:L958-L1003`), element parsing advances `self.reader` across `leadingSkip`, `alignment`, and `bitOrder` **before** calling `parse_single_element_occurrence*` where `testKind="pattern"` asserts and discriminators run (`occurrence.rs:L108-L138`). Pattern statements on elements must evaluate at the start of the element representation before left framing (`leadingSkip`, alignment fill, initiator).
- **Minimal Concrete Trigger**: `<xs:element name="e" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:leadingSkip="1" dfdl:alignmentUnits="bytes">` with `<dfdl:assert testKind="pattern" testPattern="A"/>` on `"AB"` skips `'A'`, tests `"A"` against `'B'`, and fails with Parse Error.

### P1-9 — `emptyElementParsePolicy="treatAsAbsent"` incorrectly rejects/drops complex elements and fails on delimited defaultable simple elements
- **Locations & Symbols**:
  - [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L445-L479), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L746-L766), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L875-L906)
  - [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L269-L285)
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1961-L1966)
- **DFDL Citation**: OGF DFDL v1.0 §9.4.2.2, §9.4.2.3, §13.2 (`dfdl:emptyElementParsePolicy`)
- **Current vs. Required Behavior**:
  1. `element/mod.rs:L445-L479`, `L875-L906`, and `unordered.rs:L269-L285` apply `TreatAsAbsent` without checking `is_simple_repr`, causing 0-bit required complex elements (whose children are optional/absent or IVC) to fail with `Empty element not allowed in this position` and optional complex elements with IVC children to be dropped.
  2. When a delimited simple element with `default` is parsed under `TreatAsAbsent`, `occurrence.rs:L1964` omits defaulting and emits `DfdlValue::String("")`, while `element/mod.rs:L460-L461`, `L746-L748`, and `unordered.rs:L272-L274` gate `treatAsAbsent` on `checkpoint() == pre_elem_cp || (elem.default_value.is_none() && ...)`. When delimiters were consumed (`"[]"`, so `checkpoint() != pre_elem_cp`) AND `default` is set, the element is emitted as `""` instead of treated as absent.
- **Minimal Concrete Triggers**: (1) Root complex `<root>` with `emptyElementParsePolicy="treatAsAbsent"` containing `<opt minOccurs="0"/>` fails on `""`. (2) Required `<e type="xs:string" default="foo" initiator="[" terminator="]" emptyValueDelimiterPolicy="both" emptyElementParsePolicy="treatAsAbsent" lengthKind="delimited"/>` on `"[]"` emits `<e></e>` instead of Parse Error.

### P1-10 — Longer enclosing terminator vs. sequence separator mishandled for non-element group members and unordered postfix separators
- **Locations & Symbols**:
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2427-L2462), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2546-L2595) (`ParserEngine::parse_sequence_members`)
  - [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L143-L168) (`ParserEngine::parse_single_unordered_element_occurrence`)
- **DFDL Citation**: OGF DFDL v1.0 §12.2 (Longest-Match Delimiter Resolution), §14.2.2 & §14.2.3
- **Current vs. Required Behavior**: (1) For non-element group members (`parser/mod.rs:L2428-L2435`), when `is_in_scope_terminator_longer(sep_len)` is true during prefix/infix separator scanning, the parser unconditionally returns `Err(Parse)`, bypassing separator suppression under `TrailingEmpty` / `TrailingEmptyStrict` / `AnyEmpty` for empty group members. (2) For non-element postfix separators (`parser/mod.rs:L2567-L2593`) and unordered postfix separators (`unordered.rs:L143-L168`), `is_in_scope_terminator_longer` is never checked, allowing separator `";"` to consume the first byte of enclosing terminator `";;"`.
- **Minimal Concrete Trigger**: Outer sequence (`separator=";"`, `separatorPosition="infix"`, `separatorSuppressionPolicy="trailingEmpty"`, `terminator=";;"`) with required `<a>` and nested `<xs:sequence>` containing `<b minOccurs="0"/>` on `"x;;"` fails with `Delimiter mismatch: in-scope terminator matches longer than separator` instead of returning `<a>x</a>`.

### P1-11 — `evaluate_asserts`, `evaluate_discriminator`, `choiceDispatchKey`, and `occursCount` bypass `allowExpressionResultCoercion="false"` and silently map non-EBV types to `false` (missing `FORG0006`)
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L455-L456), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L689)
  - [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L587-L604) (`DfdlValue::effective_boolean_value`)
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1641-L1653) (`choiceDispatchKey`), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L160-L190) (`occursCount`)
- **DFDL Citation**: OGF DFDL v1.0 §7.3.1, §7.4.1, §15.1.1, §16.1.3, §23.3, §23.5.2.1 (XPath 2.0 `err:FORG0006`)
- **Current vs. Required Behavior**: `evaluate_discriminator` and `evaluate_asserts` call `val.effective_boolean_value()` (mapping `_ => false` instead of `eval_xpath_ebv` raising fatal `FORG0006` SDE for `Date`/`Time`/`DateTime`/`HexBinary`) and ignore `!self.allow_expression_result_coercion`. Likewise, `choiceDispatchKey` and `occursCount` coerce non-string / string types even when `allowExpressionResultCoercion == false`.
- **Minimal Concrete Trigger**: `<dfdl:assert test="{ xs:date('2020-01-01') }"/>` inside a choice branch backtracks instead of raising `SchemaDefinition` (`FORG0006`); with `allowExpressionResultCoercion="false"`, `<dfdl:assert test="{ 1 }"/>` succeeds instead of raising SDE.

### P1-12 — Unordered sequence discards valid zero-bit `%ES;` nilled optional elements due to inverted `last_is_nilled` condition
- **Locations & Symbols**: [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L285-L301) (`ParserEngine::parse_unordered_sequence`)
- **DFDL Citation**: OGF DFDL v1.0 §9.4.2, §13.15, §14.3
- **Current vs. Required Behavior**: `unordered.rs:L288` rolls back a 0-bit occurrence when `last_is_nilled || sep_policy != SeparatorSuppressionPolicy::Never` (inverted from ordered sequences' `!last_is_nilled` at `element/mod.rs:L923`), discarding valid optional zero-bit `%ES;` nilled occurrences at non-EOF positions even under `separatorSuppressionPolicy="never"`.
- **Minimal Concrete Trigger**: Unordered sequence (`separator=","`, `separatorPosition="infix"`, `separatorSuppressionPolicy="never"`) with optional nillable `<a>` (`nilKind="literalValue"`, `nilValue="%ES;"`) and required `<b>` (`initiator="b:"`) on `",b:hi"` drops `<a>` and fails on `",b:hi"`.

### P1-13 — Explicit-length `xs:choice` does not increment `outer_bounded_terminators`, allowing branches to omit non-document-final terminators
- **Locations & Symbols**:
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1751-L1767), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1869-L1889), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2219-L2227)
  - Contrast: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2281-L2288)
- **DFDL Citation**: OGF DFDL v1.0 §12.2 (`dfdl:documentFinalTerminatorCanBeMissing`) & §15.1.2 (`dfdl:choiceLengthKind="explicit"`)
- **Current vs. Required Behavior**: Unlike explicit-length complex elements, explicit-length choices clear `self.in_scope_terminators` (and do not push `eval_term`) without incrementing `self.outer_bounded_terminators`. When the choice or an ancestor has a terminator, `can_omit_document_final_terminator` wrongly allows a branch reaching the choice bit limit to omit its own non-document-final terminator.
- **Minimal Concrete Trigger**: Explicit-length choice (`choiceLength="3"`, `terminator="END"`, `documentFinalTerminatorCanBeMissing="yes"`) with Branch 1 (`xs:string`, `lengthKind="delimited"`, `terminator=";"`) and Branch 2 (`lengthKind="explicit"`, `length="3"`) on `"abc"`: Branch 1 wrongly omits `";"` and succeeds instead of falling back to Branch 2.

### P1-14 — Framed nilled element records framing-inclusive `location`, corrupting `dfdl:contentLength` / `dfdl:valueLength`
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L396), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L422), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1525), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1547-L1560)
- **DFDL Citation**: OGF DFDL v1.0 §12.1 & §23.5.2.3 (`dfdl:contentLength`, `dfdl:valueLength`)
- **Current vs. Required Behavior**: For nilled elements, `nil_start_bit` is captured before `initiator` (`L396`) and `nil_end_bit` after `terminator` (`L1548`), storing framing-inclusive bit length instead of content-only span (`L2059-L2065` for normal simple elements). Must store content-start to pre-terminator bit span.
- **Minimal Concrete Trigger**: `<xs:element name="n" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="-" dfdl:initiator="[" dfdl:terminator="]" dfdl:nilValueDelimiterPolicy="both" dfdl:lengthKind="delimited"/>` on `"[-]"` reports `dfdl:contentLength(../n, 'bytes') == 3` instead of `1`.

### P1-15 — `occursCountKind="stopValue"` forces `known_to_exist = true`, applying default value before `%ES;` stop-value matching
- **Locations & Symbols**:
  - [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L579)
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1939-L1970), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2496-L2505)
- **DFDL Citation**: OGF DFDL v1.0 §9.4.2.2 & §16.1.5 (`dfdl:occursCountKind="stopValue"`)
- **Current vs. Required Behavior**: `element/mod.rs:L579` sets `is_occurrence_pou = false` for `stopValue`, making `known_to_exist = true` in `occurrence.rs:L1939`. An empty `%ES;` stop-value occurrence on a defaulted element is therefore replaced by `default` at `L1961-L1970` before `stop_value_matches` runs at `L2496-L2505`.
- **Minimal Concrete Trigger**: Infix `,`-separated `<xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="unbounded" default="DEFAULT" dfdl:occursCountKind="stopValue" dfdl:occursStopValue="%ES;" dfdl:lengthKind="delimited"/>` on `"a,b,"` replaces the 3rd slot with `"DEFAULT"` and fails with `Stop value not found`.

### P2-2 — `emptyValueDelimiterPolicy="none"` rejects explicit zero-length (`length="0"`) simple elements followed by non-delimited siblings
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1720-L1735)
- **DFDL Citation**: OGF DFDL v1.0 §9.2.2 & §12.3.1 (`dfdl:emptyValueDelimiterPolicy="none"`)
- **Current vs. Required Behavior**: Under `EmptyValueDelimiterPolicy::None`, missing initiator only sets `skipped_all_delims_for_empty = true` when `self.reader.is_eof() || self.peek_any_in_scope_delimiter()`, failing on explicit zero-length (`length="0"`) elements followed by fixed-length siblings.
- **Minimal Concrete Trigger**: Unseparated sequence of `<a>` (`lengthKind="explicit"`, `length="0"`, `initiator="["`, `terminator="]"`, `emptyValueDelimiterPolicy="none"`) and `<b>` (`length="3"`) on `"abc"` fails with `Initiator '[' not found`.

### P2-3 — Type coercion & dispatch range edge defects in `coercion.rs`, `infoset/value.rs`, and `parser/mod.rs`
- **Locations & Symbols**:
  - [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L436-L585) (`coerce_and_validate_ivc_value`), [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L984-L1044) (`coerce_float_to_integer_decimal`, `coerce_float_to_int`)
  - [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L183-L222) (`DfdlSimpleType::coerce_value`)
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1662), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1684) (`choiceBranchKeyRanges`)
- **DFDL Citation**: OGF DFDL v1.0 §7.7, §15.1.1, §17.1, §23.5 / XPath 2.0 F&O §17.1
- **Current vs. Required Behavior**: (1) `coerce_and_validate_ivc_value` omits a `Boolean` arm for `DfdlValue::Decimal` (`inputValueCalc="{ xs:integer(1) }"` on `xs:boolean` fails). (2) `coerce_float_to_int` / `coerce_float_to_integer_decimal` range-check before truncating toward zero (rejecting `Double(127.9)` -> `xs:byte` or `Double(-0.5)` -> `xs:unsignedByte`). (3) `DfdlSimpleType::coerce_value` formats floats via `Display` scientific notation (`"1.0E6"`), breaking `Decimal`/`Integer`/`Int`/`Long` variable coercion. (4) `choiceBranchKeyRanges` parses ranges as `i64` instead of `i128`, missing `xs:unsignedLong` keys `> i64::MAX`.
- **Minimal Concrete Trigger**: `xs:boolean` with `inputValueCalc="{ xs:integer(1) }"`, `xs:byte` with `inputValueCalc="{ xs:double(127.9) }"`, `<dfdl:setVariable ref="decVar" value="{ xs:double(1000000.0) }"/>`, or `choiceBranchKeyRanges="9223372036854775808 18446744073709551615"` with `xs:unsignedLong` key.

### P2-4 — `ResourceLimits::max_infoset_nodes` is never enforced by `InfosetBuilder`
- **Locations & Symbols**: [limits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/limits.rs#L20), [infoset/tree/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs#L240-L244), [infoset/tree/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs#L644-L703), [infoset/tree/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs#L740-L757)
- **DFDL Citation**: Tunable resource limits / bounded execution (`max_infoset_nodes`)
- **Current vs. Required Behavior**: `InfosetBuilder` enforces `max_nesting` (`L654`) but never checks `limits.max_infoset_nodes` when pushing `StartElement` / `SimpleValue`, allowing flat wide arrays to exceed configured node limits.
- **Minimal Concrete Trigger**: `InfosetBuilder::with_limits(ResourceLimits { max_infoset_nodes: 2, ..Default::default() })` accepts pushing 100 `SimpleValue` child events without `ImplementationLimit`.

---

## Domain 3: Delimiters, Escape Schemes, Nils & Strings (`1 P0`, `5 P1`, `3 P2`)

### P0-3 — Unparsing `escapeKind="escapeCharacter"` with `escapeEscapeCharacter != escapeCharacter` corrupts data when `escapeEscapeCharacter` precedes an escaped delimiter or `extraEscapedCharacters`
- **Locations & Symbols**: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L123-L173) (`CompiledEscapeScheme::escape_text`)
- **DFDL Citation**: OGF DFDL v1.0 §13.2.1 (`dfdl:escapeKind="escapeCharacter"`, `dfdl:escapeCharacter`, `dfdl:escapeEscapeCharacter`, `dfdl:extraEscapedCharacters`)
- **Current vs. Required Behavior**: When `escapeEscapeCharacter != escapeCharacter` (e.g., `ec="/"`, `eec="%"`), `escape_text` emits a literal `eec` unchanged (`L170`) and on the next iteration inserts `ec` before a delimiter (`L150`) or `extraEscapedCharacters` (`L163`), producing `eec + ec + delim` (`"%/,"`). On re-parse (`read_payload.rs:L693-L701`), `"%/"` is decoded as an escaped literal `'/'`, leaving `','` unescaped and terminating the element prematurely (or leaving `extraEscapedCharacters` corrupted). Must escape a literal `eec` when followed by an inserted `ec` (or escape pattern producing `eec + ec`).
- **Minimal Concrete Trigger**: `xs:string`, `lengthKind="delimited"`, `terminator=","`, `escapeKind="escapeCharacter"`, `escapeCharacter="/"`, `escapeEscapeCharacter="%"`, `escapeCharacterPolicy="all"`. Unparsing `"a%,"` emits `"a%/,,"`, which re-parses as `"a/"` instead of `"a%,"`.

### P1-16 — Unparsing `escapeKind="escapeCharacter"` ignores `escapeCharacterPolicy="delimiters"`
- **Locations & Symbols**: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L110-L175) (`CompiledEscapeScheme::escape_text`, specifically `L124-L136`)
- **DFDL Citation**: OGF DFDL v1.0 §13.2.1 (`dfdl:escapeScheme`, `dfdl:escapeCharacterPolicy`)
- **Current vs. Required Behavior**: `escape_text` never checks `self.escape_character_policy`. Under `EscapeCharacterPolicy::Delimiters`, a literal `escapeCharacter` not followed by an active delimiter or `extraEscapedCharacters` unconditionally requires `escapeEscapeCharacter` (failing with `Cannot escape dfdl:escapeCharacter when dfdl:escapeEscapeCharacter is not defined` if unset, or spuriously inserting `escapeEscapeCharacter`), breaking round-trip symmetry with the parser (`read_payload.rs:L733-L746, L1532-L1553`).
- **Minimal Concrete Trigger**: Delimited `xs:string` with `terminator=","`, `escapeKind="escapeCharacter"`, `escapeCharacter="/"`, `escapeEscapeCharacter` unset, `escapeCharacterPolicy="delimiters"`. Parsing `"a/b/,c,"` succeeds (`"a/b,c"`), while unparsing `"a/b,c"` fails with `Unparse Error`.

### P1-17 — Nillable complex elements with `representation="binary"`, `lengthKind="implicit"`, and `nilValue="%ES;"` cannot parse as nil
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1293-L1459) (`ParserEngine::parse_single_element_occurrence_inner`, `L1342-L1345`, `L1409-L1419`)
- **DFDL Citation**: OGF DFDL v1.0 §13.15 (`dfdl:nilKind="literalValue"`, `dfdl:nilValue="%ES;"`) & §12.3.3
- **Current vs. Required Behavior**: `effective_nil_representation` returns `Binary`, routing to `L1293`, where `eval_delim_term_opt` (`L1342-L1345`) and the `%ES;` check (`L1414-L1418`) require `length_kind == LengthKind::Delimited`, unconditionally executing `continue` for complex `lengthKind="implicit"` elements (whereas the text nil branch at `L591-L595` and the unparser at `unparser/mod.rs:L2744-L2755, L2819-L2837` both support it).
- **Minimal Concrete Trigger**: `<xs:element name="c" nillable="true" dfdl:representation="binary" dfdl:lengthKind="implicit" dfdl:nilKind="literalValue" dfdl:nilValue="%ES;" dfdl:initiator="[" dfdl:terminator="]" dfdl:nilValueDelimiterPolicy="both">` unparses nil as `b"[]"`, but fails to parse `b"[]"` as nil.

### P1-18 — `nilKind="logicalValue"` ignores `nilValueDelimiterPolicy="none"|"initiator"` during delimited text scanning
- **Locations & Symbols**:
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L506-L565) (`ParserEngine::parse_single_element_occurrence_inner`)
  - [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L90-L96) (`ParserEngine::read_text_payload`)
- **DFDL Citation**: OGF DFDL v1.0 §13.15 (`dfdl:nilKind="logicalValue"`, `dfdl:nilValueDelimiterPolicy`)
- **Current vs. Required Behavior**: When `expect_terminator` is `false` (`nilValueDelimiterPolicy="none"|"initiator"`), `occurrence.rs` omits `terminator` from `in_scope_terminators`, but passes `&term.properties` unchanged into `read_text_payload`, where `read_payload.rs:L90-L96` still evaluates `props.terminator_prop` and stops at the element's own `terminator`. `occurrence.rs` then matches the logical nil value without consuming the terminator.
- **Minimal Concrete Trigger**: Delimited `xs:string` (`nillable="true"`, `nilKind="logicalValue"`, `nilValue="NIL"`, `terminator=";"`, `nilValueDelimiterPolicy="none"`) on `"NIL;"` matches nil, leaves `";"` unconsumed, and misparses `"NIL;"` (non-nil `"NIL"`) as `xsi:nil="true"`.

### P1-19 — `unparse_bounded_nil_bytes` enforces `xs:minLength`/`textOutputMinLength` as a maximum length and emits `fillByte` on `textPadKind="none"` delimited nils
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2838-L2942) (`UnparserEngine::unparse_bounded_nil_bytes`, `L2850-L2857`, `L2880-L2892`, `L2914-L2939`)
- **DFDL Citation**: OGF DFDL v1.0 §13.15, §13.2.1 (`dfdl:textPadKind`, `dfdl:textOutputMinLength`), §13.4
- **Current vs. Required Behavior**: For `LengthKind::Delimited | Prefixed | Pattern | EndOfParent`: (1) `target_bytes_opt` treats `minLength` / `textOutputMinLength` as a maximum length, raising `Unparse Error: nilValue byte length (...) exceeds target length (...)` when `nilValue` is longer (`L2880-L2892`); (2) for `DfdlValue::String`, `L2851` uses `min_length` without checking `text_pad_kind == PadChar`, emitting spurious `fillByte` bytes (or SDE if `fillByte` is unset) when `textPadKind="none"`.
- **Minimal Concrete Trigger**: `xs:string`, `lengthKind="delimited"`, `xs:minLength="2"`, `nillable="true"`, `nilKind="literalValue"`, `nilValue="%#rAA;%#rBB;%#rCC;"` fails unparse; with `minLength="4"`, `textPadKind="none"`, `nilValue="%#r00;"` emits 3 spurious `fillByte` bytes.

### P1-20 — `literal_character_repeat_count` ignores sub-byte character bit width when `lengthUnits="bytes"`
- **Locations & Symbols**:
  - [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L1232-L1283) (`literal_character_repeat_count`, `L1249-L1251`)
  - Contrast: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L637-L639)
- **DFDL Citation**: OGF DFDL v1.0 §13.15 (`dfdl:nilKind="literalCharacter"`) & §12.3.7 (`dfdl:lengthUnits="bytes"`)
- **Current vs. Required Behavior**: `literal_character_repeat_count` computes `l.checked_div(char_byte_width)` (`char_byte_width == 1`) under `LengthUnits::Bytes` instead of `(l * 8) / cb`, under-emitting sub-byte nil characters on unparse (while text nil parsing reads `(len * 8) / cb`).
- **Minimal Concrete Trigger**: `xs:string`, `encoding="X-DFDL-US-ASCII-7-BIT-PACKED"`, `lengthKind="explicit"`, `length="7"`, `lengthUnits="bytes"` (56 bits = 8 chars), `nilKind="literalCharacter"`, `nilValue="-"`. Unparsing nil writes 7 `'-'` chars + 7 `fillByte` bits instead of 8 `'-'` chars; re-parsing fails.

### P2-5 — Missing runtime validation for empty-matching `%WSP*;` in delimited `terminator` and partial `%ES;`/`%WSP*;` in `initiatedContent="yes"` `initiator`
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1647-L1655), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1689-L1697), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2239-L2247)
- **DFDL Citation**: OGF DFDL v1.0 §6.3.1.3 Table 2, §12.2 Table 15, §14.2.1 / §15.1.1
- **Current vs. Required Behavior**: Runtime `terminator="{ '%WSP*;' }"` on `lengthKind="delimited"` is not rejected, and runtime `initiatedContent="yes"` `initiator` checks `.all(|tok| tok == "%ES;")` instead of `.any(|tok| tok == "%ES;" || tok == "%WSP*;")`, allowing `"A %ES;"` or `"%WSP*;"`. Both must raise `SchemaDefinition`.
- **Minimal Concrete Trigger**: Delimited `xs:string` with `terminator="{ '%WSP*;' }"` on `"hello"` matches 0 bits and returns `""` instead of SDE; `initiatedContent="yes"` with `initiator="{ 'A %ES;' }"` fails to raise SDE.

### P2-6 — Missing `nilValue` validation for `nilKind="logicalValue"` (allows `""`, `%WSP*`/`%NL;`, and `%#rXX;`)
- **Locations & Symbols**:
  - [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/nil.rs#L89-L102) (`resolve_nil`)
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L448-L493), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2684-L2726)
- **DFDL Citation**: OGF DFDL v1.0 §13.15 Table 49, §6.3.1.3, §6.3.1.4
- **Current vs. Required Behavior**: Empty `nilValue=""`, character class entities (`%WSP;`, `%WSP+;`, `%WSP*;`, `%NL;`), and raw byte entities (`%#rXX;`) are not rejected under `nilKind="logicalValue"`. Must raise `SchemaDefinition`.
- **Minimal Concrete Trigger**: `<xs:element name="s" type="xs:string" nillable="true" dfdl:nilKind="logicalValue" dfdl:nilValue="%WSP+;"/>` compiles and runs without SDE.

### P2-7 — Sub-byte text parsing never trims raw-byte `text*PadCharacter` (`%#rXX;`), asymmetric with sub-byte unparsing
- **Locations & Symbols**:
  - [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L111-L237), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L869-L892)
  - [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L36-L41)
  - Contrast: [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L1420-L1428) (`sub_byte_pad_code`)
- **DFDL Citation**: OGF DFDL v1.0 §13.2.1 (`dfdl:textTrimKind`, `dfdl:textPadKind`, `dfdl:textStringPadCharacter`)
- **Current vs. Required Behavior**: Sub-byte unparsing masks raw-byte pad `%#rXX;` via `sub_byte_pad_code`, whereas sub-byte parsing returns `already_trimmed = false` and `parse_scalar.rs:L39` skips trimming when `pad_raw_byte.is_some()`, leaving pad characters untrimmed on parse.
- **Minimal Concrete Trigger**: `xs:string`, `encoding="X-DFDL-US-ASCII-7-BIT-PACKED"`, `lengthKind="explicit"`, `length="4"`, `lengthUnits="characters"`, `textPadKind="padChar"`, `textTrimKind="padChar"`, `textStringJustification="left"`, `textStringPadCharacter="%#r20;"`. Unparsing `"hi"` produces `"hi  "`, parsing returns `"hi  "` instead of `"hi"`.

---

## Domain 4: Text Numbers, Patterns, Rounding, Zoned & Booleans (`1 P0`, `4 P1`, `6 P2`)

### P0-4 — Empty `textStandardExponentRep=""` omits mandatory `+` sign in patterned scientific unparsing, causing silent data corruption
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1194-L1205), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1229-L1253), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1336-L1343), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1430-L1438) (`format_text_number`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (`dfdl:textStandardExponentRep`, `dfdl:textNumberPattern`, DFDL Erratum 5.21 Fortran-style exponents)
- **Current vs. Required Behavior**: Unlike the no-pattern fallback (`numbers/mod.rs:L1121-L1124`), all four patterned scientific branches (`@` zero `L1196`, `@` non-zero `L1231`, `E` zero `L1336`, `E` non-zero `L1430-L1436`) compute `show_plus` solely from `exp_pat.starts_with('+')`, omitting `'+'` when `textStandardExponentRep=""` and concatenating exponent digits directly onto the mantissa. Must emit `'+'` whenever `exp_rep_str.is_empty()` and the exponent is non-negative.
- **Minimal Concrete Trigger**: `format_text_number(&DfdlValue::Double(12300.0), Some("0.00E0"), ".", ",", Some(""), NumberRounding::default())` outputs `"1.234"` instead of `"1.23+4"`, which re-parses as `1.234` instead of `12300.0`.

### P1-21 — Two-subpattern `lax` parsing fails to strip leading `'+'`, breaking `V`/`P` patterns and leaking `'+'` into `xs:decimal`/`xs:integer` infoset values
- **Locations & Symbols**:
  - [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L384-L396) (`resolve_pattern_affixes_and_sign`)
  - [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1066-L1069), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1154-L1188) (`ParserEngine::decode_text_scalar_value`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (`dfdl:textNumberCheckPolicy="lax"`) & §4.1.2 (Infoset canonical `xs:decimal`/`xs:integer`)
- **Current vs. Required Behavior**: In `pattern.rs:L384-L396`, when a two-subpattern pattern has empty positive affixes (e.g. `"0;-0"` or `"00V00;-00V00"`) and `strict == false`, optional leading `'+'` is not stripped, breaking `apply_virtual_decimal_and_scaling` (`"+5"` -> `"0.+5"` -> Parse Error) and leaking `'+'` through `parse_scalar.rs:L1154-L1188` into `DfdlValue::Decimal("+123")`/`"+0"`.
- **Minimal Concrete Trigger**: `xs:decimal` with `textNumberPattern="0;-0"`, `textNumberCheckPolicy="lax"`, input `"+123"` produces `Decimal("+123")` instead of `"123"`; with `textNumberPattern="00V00;-00V00"`, input `"+5"` raises Parse Error instead of `0.05`.

### P1-22 — Redundant leading zeros (and missing leading `'0'` on `".5"`) are not canonicalized on standard `xs:decimal`/`xs:integer` parse, and corrupt `format_text_number` unparsing
- **Locations & Symbols**:
  - [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1154-L1189) (`ParserEngine::decode_text_scalar_value`)
  - [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1160-L1163), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1469-L1476), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1602-L1615) (`format_text_number`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6, §13.6.1, §4.1.2
- **Current vs. Required Behavior**: `decode_text_scalar_value` emits `DfdlValue::Decimal("000123")` or `".5"` without canonicalizing leading zeros or missing `'0'` before `'.'`; `format_text_number` also fails to strip leading integer zeros in `effective_unsigned`, causing `"000123"` with `#,##0` to output `"000,123"` instead of `"123"` and `"00.5"` with `#.00` to output `"00.50"` instead of `".50"`.
- **Minimal Concrete Trigger**: Parse `b"000123"` as `xs:integer` (`textNumberPattern="000000"`) -> `Decimal("000123")`; `format_text_number(&DfdlValue::Decimal("000123".into()), Some("#,##0"), ...)` -> `"000,123"` instead of `"123"`.

### P1-23 — `xs:integer` / `xs:nonNegativeInteger` rejects valid integer scientific notation in `lax` mode when pattern fraction uses `'#'`
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L181-L191), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1021-L1037), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1119-L1153) (`ParserEngine::decode_text_scalar_value`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (`dfdl:textNumberCheckPolicy="lax"`)
- **Current vs. Required Behavior**: At `L1119`, `had_dot_before_exp` triggers the fractional-pattern gate even when scientific notation expanded `"1.5E1"` to exact integer `"15"`, and `lax` (`L1145`) rejects `0.#E0` because `pattern_allows_zero_fraction` returns `false` for `'#'` (while both `strict` and `xs:int` accept `"1.5E1"`).
- **Minimal Concrete Trigger**: `xs:integer`, `textNumberPattern="0.#E0"`, `textNumberCheckPolicy="lax"`, input `b"1.5E1"` raises Parse Error instead of `15`.

### P1-24 — `resolve_pattern_affixes_and_sign` in `lax` mode rejects valid `+`-pattern inputs with literal affixes and silently accepts missing literal affixes including `%`/`‰`
- **Locations & Symbols**: [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L398-L404), [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L471-L498), [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L525-L540) (`resolve_pattern_affixes_and_sign`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 & §13.6.1
- **Current vs. Required Behavior**: In `lax` mode: (1) `+0USD` rejects valid `"5USD"` because omitting optional `'+'` misses both affixes (`L496`); (2) `.unwrap_or(trimmed_sign)` at `L398-L404, L496, L537-L538` accepts inputs missing required literal affixes (so `textNumberPattern="0%"` on `"50"` without `'%'` parses as `0.5`).
- **Minimal Concrete Trigger**: `xs:decimal`, `textNumberPattern="0%"`, `textNumberCheckPolicy="lax"`, `"50"` parses as `0.5` instead of Parse Error; `xs:int`, `textNumberPattern="+0USD"`, `textNumberCheckPolicy="lax"`, `"5USD"` fails instead of `5`.

### P2-8 — `pattern_has_unquoted_char` ignores `*<pad_char>` escapes
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L732-L747) (`pattern_has_unquoted_char`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6.1 Table 34 (`*` pad escape specifier)
- **Current vs. Required Behavior**: Does not skip the character immediately following unquoted `'*'`, raising a spurious SDE on `*V###0` / `*P###0` and mistaking `*E#,##0` for a scientific pattern in strict mode.
- **Minimal Concrete Trigger**: `textNumberPattern="*V###0"` triggers spurious SDE; `xs:int`, `textNumberPattern="*E#,##0"`, `textNumberCheckPolicy="strict"`, input `"1234"` succeeds instead of rejecting missing grouping separator.

### P2-9 — `validate_positive_pattern_body` fails to reject mid-body quoted literals and unquoted special `E`/`.`/`,` tokens in affixes
- **Locations & Symbols**:
  - [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L70-L73), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L609-L610)
  - [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L231-L273) (`extract_pattern_bounds`)
- **DFDL Citation**: OGF DFDL v1.0 §13.6.1 Table 34
- **Current vs. Required Behavior**: Accepts illegal mid-body quotes (`"0'E'0"`, `"0'V'0"`) and places malformed trailing/leading special tokens (`"0.00E"`, `"0.00E+"`, `"E0"`, `"0.."`) into affixes instead of raising `SchemaDefinition`.
- **Minimal Concrete Trigger**: `textNumberPattern` = `"0.00E"` or `"0'E'0"` resolves without SDE (`"0.00E"` unparses `123` as `"123.00E"`).

### P2-10 — Scientific notation carry shift in `format_text_number` only shifts by 1 digit when `textNumberRoundingIncrement` causes multi-digit carry
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1386-L1401)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (`textNumberPattern` `'E'`, `textNumberRoundingIncrement`)
- **Current vs. Required Behavior**: Shifts `m_int` once (`shift = 1` when `max_int == min_int`), leaving `m_int` wider than `max_int` on 2+ digit carries.
- **Minimal Concrete Trigger**: `format_text_number(&DfdlValue::Double(5.0), Some("0.0E0"), ".", ",", None, NumberRounding { explicit: true, mode: RoundUp, increment: Some("100") })` outputs `"10.0E1"` instead of `"1.0E2"`.

### P2-11 — `validate_text_standard_distinctness` spuriously collides explicit properties with omitted synthetic defaults
- **Locations & Symbols**: [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L691-L715), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L844-L868)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (distinctness of `textStandard*` properties)
- **Current vs. Required Behavior**: `L852` suppresses collisions with omitted synthetic defaults (`","`, `"."`, `"E"`) only for `(dec, grp)`, causing explicit properties such as `textStandardZeroRep=","` (when `textStandardGroupingSeparator` is omitted) to trigger a spurious SDE.
- **Minimal Concrete Trigger**: `textNumberPattern="0.00"`, `textStandardDecimalSeparator="."`, `textStandardZeroRep=","` (with `textStandardGroupingSeparator` omitted) raises SDE.

### P2-12 — `decode_text_scalar_value` eagerly evaluates dynamic expressions for standard text-number properties on non-numeric and zoned elements
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L70-L156)
- **DFDL Citation**: OGF DFDL v1.0 §6.3 & §13.6
- **Current vs. Required Behavior**: Evaluates DFDL expressions on `textStandardDecimalSeparator`, `textStandardGroupingSeparator`, and `textStandardExponentRep` unconditionally before checking `simple_type.is_numeric() && text_number_rep == Standard && base == 10`.
- **Minimal Concrete Trigger**: Shared `<dfdl:format textStandardDecimalSeparator="{ ../decSep }"/>` on an `xs:string`, `xs:boolean`, or `zoned` element fails when `../decSep` does not exist.

### P2-13 — `split_exponent_parts` hard-rejects `'e'`/`'E'` when a custom `textStandardExponentRep` is configured
- **Locations & Symbols**: [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L854-L874)
- **DFDL Citation**: OGF DFDL v1.0 §13.6 (`textStandardExponentRep`, `textStandardDecimalSeparator`, `textStandardGroupingSeparator`)
- **Current vs. Required Behavior**: Rejects `'e'`/`'E'` in the raw input before decimal/grouping separator normalization when `textStandardExponentRep != "E"`, breaking schemas where `textStandardDecimalSeparator="e"` or `textStandardGroupingSeparator="E"`.
- **Minimal Concrete Trigger**: `xs:double`, `textStandardExponentRep="X"`, `textStandardDecimalSeparator="e"`, `textNumberPattern="0.0"`, input `b"1e5"` fails instead of `1.5`.

---

## Domain 5: Binary Numbers, Binary Booleans, HexBinary & Calendars (`1 P0`, `7 P1`, `2 P2`)

### P0-5 — Packed/BCD/IBM4690 binary calendar with `lengthKind="endOfParent"` multiplies bit length by 8 and always fails under default `lengthUnits="bytes"`
- **Locations & Symbols**: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1281-L1320) (`ParserEngine::parse_binary_value`, `DateTime | Date | Time` arm)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.8 (`dfdl:lengthKind="endOfParent"` ignores `dfdl:lengthUnits`) & §13.13
- **Current vs. Required Behavior**: `evaluate_length_property_for_rep` returns `dynamic_len` in **bits** for `LengthKind::EndOfParent`, and `parse_binary_value` derives `eff_units = LengthUnits::Bits` (`L382-L386`). The binary calendar arm inspects `props.length_units` instead of `eff_units` at `L1281, L1292, L1305, L1312`, multiplying the remaining bits by `8` under default `lengthUnits="bytes"` and failing unconditionally with `Insufficient bits` (while skipping the 4-bit multiple, packed ≥8-bit, and `odd_nibbles` checks). Must use `eff_units`.
- **Minimal Concrete Trigger**: Parent complex element of explicit length 4 bytes containing `<xs:element name="d" type="xs:date" dfdl:representation="binary" dfdl:binaryCalendarRep="bcd" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd" dfdl:lengthKind="endOfParent" dfdl:lengthUnits="bytes"/>` on `[0x20, 0x26, 0x10, 0x07]` fails with `Insufficient bits (needed 256, available 32)` instead of parsing `2026-10-07`.

### P1-25 — Binary unparsing applies `dfdl:length` when `dfdl:lengthKind != "explicit"`
- **Locations & Symbols**:
  - [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L109), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1048) (`UnparserEngine::unparse_binary_value_for_type`, `unparse_binary_calendar_val`)
  - [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs#L184-L198) (`UnparserEngine::resolve_explicit_length`)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.1 & §12.3.3 (`dfdl:length` applies only when `dfdl:lengthKind="explicit"`)
- **Current vs. Required Behavior**: Unlike the parser (`checks.rs:L960`) and text unparser (`text.rs:L487`), `unparse_binary_value_for_type` and `unparse_binary_calendar_val` call `resolve_explicit_length` without checking `props.length_kind == LengthKind::Explicit`, causing bogus bit widths, float/double SDEs, and bypassed `lengthKind="implicit"` SDE checks whenever a stale `dfdl:length` attribute is present on an `implicit`/`delimited`/`prefixed` element.
- **Minimal Concrete Trigger**: Unparsing `DfdlValue::Int(300)` with `representation="binary"`, `lengthKind="implicit"`, `length="1"`, `lengthUnits="bytes"` fails with `Value 300 cannot fit in signed binary number 8 bit(s)` instead of writing 4 bytes `[0x00, 0x00, 0x01, 0x2C]`.

### P1-26 — `dfdl:lengthUnits="characters"` is silently treated as `bytes` for non-`xs:hexBinary` binary types
- **Locations & Symbols**:
  - [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L194-L203), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L387-L392), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1218-L1221), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1305-L1308)
  - [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L110-L115), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1104-L1127), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1240-L1243)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.1 (`dfdl:lengthUnits="characters"` on binary `explicit`/`prefixed` elements is an SDE)
- **Current vs. Required Behavior**: Only `HexBinary` rejects `LengthUnits::Characters`; all binary numbers, booleans, floats/doubles, and binary calendars silently treat `LengthUnits::Characters` as `Bytes` (`len * 8` bits) instead of raising `SchemaDefinition`.
- **Minimal Concrete Trigger**: `<xs:element name="n" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="characters"/>` parses `[0,0,0,1]` as `1` and unparses `1` to `[0,0,0,1]` instead of SDE.

### P1-27 — `lengthKind="delimited"` and `lengthKind="endOfParent"` are not rejected for `binaryNumberRep="binary"`, binary floats/doubles, and binary booleans
- **Locations & Symbols**:
  - [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L679-L842), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1047-L1076)
  - [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L353-L546), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L723-L735)
- **DFDL Citation**: OGF DFDL v1.0 §12.3.2 & §12.3.8
- **Current vs. Required Behavior**: `binaryNumberRep="binary"` numbers, binary floats/doubles, and binary booleans lack the `lengthKind` SDE guard that `binarySeconds`/`binaryMilliseconds` enforce (`parser/binary.rs:L1193-L1216`): `delimited` silently falls back to implicit widths (ignoring delimiters), and `endOfParent` parses using parent bit length instead of raising `SchemaDefinition`.
- **Minimal Concrete Trigger**: `<xs:element name="x" type="xs:int" dfdl:representation="binary" dfdl:binaryNumberRep="binary" dfdl:lengthKind="delimited" dfdl:terminator=","/>` on `[0, 0, 0, 42, b',']` parses `42` and unparses without SDE.

### P1-28 — `dfdl:binaryFloatRep` rejects DFDL expressions instead of supporting runtime evaluation
- **Locations & Symbols**: [number_binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_binary.rs#L59-L70) (`resolve_number_binary`)
- **DFDL Citation**: OGF DFDL v1.0 §13.8 (`dfdl:binaryFloatRep` — Type: Enum or DFDL Expression)
- **Current vs. Required Behavior**: Matches only literal `"ieee"` and `"ibm390Hex"`, returning `SchemaDefinition` for DFDL expressions instead of resolving via `DfdlProp<BinaryFloatRep>` and evaluating at runtime.
- **Minimal Concrete Trigger**: `PropertyStore` with `binaryFloatRep = "{ 'ieee' }"` fails at schema resolution with `Invalid value '{ 'ieee' }' for property 'binaryFloatRep'`.

### P1-29 — `dfdl:calendarPattern` lacks syntax and simple-type compatibility validation
- **Locations & Symbols**:
  - [calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calendar.rs#L45-L63) (`resolve_calendar`)
  - [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L631-L658), [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1163-L1172)
  - [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L527-L549), [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L1179-L1183)
- **DFDL Citation**: OGF DFDL v1.0 §13.11 (`dfdl:calendarPattern` & Table 38)
- **Current vs. Required Behavior**: Unquoted invalid ASCII letters (e.g., `'T'` in `"yyyy-MM-ddTHH:mm:ss"`), unterminated single quotes, literal-only patterns without pattern letters (`"'2024'"`), and type-incompatible ICU fields (`HH` on `xs:date` / `yyyy` on `xs:time`) are silently accepted as literals instead of raising `SchemaDefinition`.
- **Minimal Concrete Trigger**: `calendarPatternKind="explicit"` with `calendarPattern="yyyy-MM-ddTHH:mm:ss"` or `"yyyy-MM-dd'abc"` succeeds on parse and unparse instead of returning `SchemaDefinition`.

### P1-30 — Invalid `dfdl:calendarTimeZone` is not validated during property resolution, implicit-pattern parsing with explicit input timezone, or calendar unparsing
- **Locations & Symbols**:
  - [calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calendar.rs#L81-L84), [calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calendar.rs#L126-L129)
  - [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2237-L2257), [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2343-L2352), [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2445-L2460)
  - [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L481-L492)
- **DFDL Citation**: OGF DFDL v1.0 §13.11 (`dfdl:calendarTimeZone`)
- **Current vs. Required Behavior**: `resolve_calendar` never validates `calendarTimeZone`; implicit-pattern parse only checks it when the input lacks a TZ, and calendar format either ignores it or returns `DFDLErrorKind::Unparse` instead of `SchemaDefinition` when invalid. Must validate non-empty `calendarTimeZone` up front as `SchemaDefinition`.
- **Minimal Concrete Trigger**: `format_calendar_with_pattern_opts("2023-05-01", "yyyy-MM-dd", None, Some("Invalid/Zone"), ...)` returns `Ok("2023-05-01")` instead of `SchemaDefinition`.

### P1-31 — Week-year `'Y'` formatting omits BCE era-year conversion (`1 - wy`) when `'G'` is present, breaking BCE `'Y'`+`'G'` round-tripping
- **Locations & Symbols**: [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L576-L599) (`format_calendar_with_pattern_opts`, `'Y'` arm)
- **DFDL Citation**: OGF DFDL v1.0 §13.11 (`dfdl:calendarPattern` week-year `'Y'` with era `'G'`)
- **Current vs. Required Behavior**: Format `'y'` converts BCE years via `if has_era && y <= 0 { 1 - y }` (`L558-L562`), matching `'Y'` parse (`parse.rs:L1176-L1189`), but format `'Y'` (`L576-L599`) writes raw non-positive `wy`, failing strict round-trip.
- **Minimal Concrete Trigger**: `format_calendar_with_pattern("-0043-06-15", "YYYY-'W'ww-e G", Some("en"), None)` returns `"-0043-W24-3 BC"` instead of `"0044-W24-3 BC"`, failing strict re-parse.

### P2-14 — DST transition hour is hardcoded to `12` on implicit `xs:dateTime` parse and `'VV'` IANA zone formatting
- **Locations & Symbols**:
  - [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2237-L2257), [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2445-L2450)
  - [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L1066-L1078)
- **DFDL Citation**: OGF DFDL v1.0 §13.11 (`dfdl:calendarTimeZone`, `dfdl:calendarObserveDST`)
- **Current vs. Required Behavior**: Both implicit `xs:dateTime` parse and `'VV'` formatting call `normalize_calendar_tz_for_date` / `effective_tz_offset_minutes` (hardcoded `hour = 12`) instead of `*_at(..., hour, observe_dst)`.
- **Minimal Concrete Trigger**: `"2023-03-12T01:30:00"` with `America/New_York` + `calendarObserveDST="yes"` parses as `-04:00` instead of `-05:00`; formatting `"2023-03-12T01:30:00-05:00"` with `"yyyy-MM-dd'T'HH:mm:ss VV"` outputs `"Etc/GMT+5"` instead of `"America/New_York"`.

### P2-15 — Adjacent `'e'` and `'c'` calendar pattern letters are merged into a single field run on parse
- **Locations & Symbols**: [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L709-L714)
- **DFDL Citation**: OGF DFDL v1.0 §13.11 (`dfdl:calendarPattern` maximal runs of identical letters)
- **Current vs. Required Behavior**: Loops `while matches!(pat_chars.get(p_idx).copied(), Some('e') | Some('c'))`, merging `"eec"` into a 3-letter weekday-name run on parse while `format.rs:L552` emits `"022"` (`"ee"` + `"c"`).
- **Minimal Concrete Trigger**: `format_calendar_with_pattern("2024-01-15", "yyyy-MM-dd eec", ...)` -> `"2024-01-15 022"`; `parse_calendar_with_pattern("2024-01-15 022", "yyyy-MM-dd eec", ...)` returns `None`.

---

## Domain 6: Unparser, Suspensions, OVC, Expressions & Variables (`0 P0`, `6 P1`, `3 P2`)

### P1-32 — Unparser suspension fixed-point loop ignores variable-map mutations and `seg0` variable/OVC deltas, converging prematurely with stale values
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4771-L4805), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L5187-L5221) (`resolve_unordered_suspensions`, `resolve_and_splice_suspensions`)
- **DFDL Citation**: OGF DFDL v1.0 §17.1 (`dfdl:outputValueCalc`), §7.7–§7.9 (`dfdl:setVariable`), §20
- **Current vs. Required Behavior**:
  1. Tail replay exit checks (`L5187-L5191`, `L4771-L4775`) check only `self.unparsed_start_bits` and `self.ovc_values`, ignoring changes to `self.active_variable_map`.
  2. `seg0` re-evaluation exit checks (`L5219-L5221`, `L4803-L4805`) ignore `new_vars` and `new_ovcs` deltas when `new_chunk == cur_chunk` (including 0-bit statement-only terms). Must track full observable state (`unparsed_start_bits`, `ovc_values`, `active_variable_map`) plus `seg0` var/OVC deltas.
- **Minimal Concrete Trigger**: Fixed-width `a` (`outputValueCalc="{ $v2 }"`, `<dfdl:setVariable ref="v1" value="{ 1 }"/>`) followed by `b` (`<dfdl:setVariable ref="v2" value="{ if ($v1 eq 0) then 10 else 20 }"/>`). Tail updates `$v2` to `20` on replay with identical bit/OVC maps, but `L5190` exits early leaving `a` = `"10"` instead of `"20"`.

### P1-33 — Suspended non-element zero-representation sequence member (`is_non_repr_ivc`) does not save/restore or advance `child_cursor`
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1605-L1656) (`UnparserEngine::unparse_sequence_members`)
- **DFDL Citation**: OGF DFDL v1.0 §17, §14, §20
- **Current vs. Required Behavior**: `L1612-L1652` do not save `start_child_cursor = self.child_cursor` before calling `unparse_term(member_id, parent_elem)`. When a nested IVC group suspends mid-way (e.g., `<dfdl:setVariable>` referencing a forward OVC), tail capture and `seg0` re-evaluation both start at the partially incremented mid-group `self.child_cursor` rather than advancing past the group via `skip_term_children` for tail capture and resetting to `start_child_cursor` for `seg0`.
- **Minimal Concrete Trigger**: Ordered sequence `[nested_seq, ovc_elem]` where `nested_seq` contains two IVC elements `[ivc1, ivc2]` and `ivc2` sets a variable referencing `../ovc_elem`: `ivc1` advances `child_cursor` to `1`, `ivc2` suspends, tail misaligns at cursor `1`, and `seg0` skips `ivc1`.

### P1-34 — `dfdl:contentLength` and truncated/padded `dfdl:valueLength` on infoset-absent `outputValueCalc` elements bypass full unparse measurement
- **Locations & Symbols**:
  - [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1201-L1227) (`eval_expr_fn_call`)
  - [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L204-L520) (`calc_elem_value_length_bits`)
- **DFDL Citation**: OGF DFDL v1.0 §23.5.3.1 (`dfdl:contentLength`, `dfdl:valueLength`), §17.1, §13.2, §13.4
- **Current vs. Required Behavior**: When an `outputValueCalc` target element is absent from the input infoset (`val_opt.is_none()`), `L1208-L1219` evaluates `eval_ovc_for_path` and passes `synth_elem` only to `calc_elem_value_length_bits`, bypassing `measure_element_content_bits_ex` / `measure_element_content_chars_ex` and thus ignoring `lengthKind="explicit"`, `textPadKind="padChar"`, `textOutputMinLength`, `fillByte`, and `truncateSpecifiedLengthString="yes"`.
- **Minimal Concrete Trigger**: `<xs:element name="field" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="10" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="%SP;" dfdl:outputValueCalc="{ 'hi' }"/>` measured via `dfdl:contentLength(../field, 'bytes')` returns `2` instead of `10` (and with `length="3"`, `truncateSpecifiedLengthString="yes"`, `outputValueCalc="{ 'hello' }"`, `valueLength` returns `5` instead of `3`).

### P1-35 — `measure_element_content_core` measures stale infoset values on `outputValueCalc` elements and 0 bits on `ElementState::Empty` defaulted non-string elements
- **Locations & Symbols**: [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1562-L1618) (`measure_element_content_core`)
- **DFDL Citation**: OGF DFDL v1.0 §17.1, §9.4.2.2, §23.5.3.1
- **Current vs. Required Behavior**:
  1. `L1562-L1566` consults `ovc_fallback_val` only when `elem.state` is `Empty | NoValue`. If the input infoset supplies `Value(...)` or `Nil` for an OVC element, `measure_element_content_core` measures the stale infoset value instead of the computed OVC value.
  2. `L1604-L1618` measures 0 bits for `ElementState::Empty` on defaulted non-string/non-hexBinary simple elements (e.g., `xs:int` `default="12345"`), whereas `unparser/mod.rs:L1968-L2055` unparses `effective_default_value`.
- **Minimal Concrete Trigger**: Complex `<grp>` containing `<a type="xs:string" dfdl:outputValueCalc="{ '12345' }"/>` with `<grp><a>0</a></grp>` in input infoset measures `dfdl:valueLength(../grp, 'bytes')` as `1` while emitting `5` bytes (`"12345"`). Empty `<n/>` (`xs:int`, `default="12345"`) measures `dfdl:contentLength(../n, 'bytes')` as `0` instead of `5`.

### P1-36 — `dfdl:containsDFDLEntities` returns `false` for DFDL character class entities `%WSP;`, `%WSP*;`, and `%WSP+;`
- **Locations & Symbols**:
  - [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L248-L271) (`contains_dfdl_entities_str`)
  - [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L403-L485) (`decode_dfdl_character_entities`)
- **DFDL Citation**: OGF DFDL v1.0 §23.5.3.1 (`dfdl:containsDFDLEntities`) & §6.3.1.3 (DFDL Character Classes)
- **Current vs. Required Behavior**: `contains_dfdl_entities_str` (`L261`) checks `decode_dfdl_character_entities(ent) != ent`, which decodes `%ES;` (`""`) and `%NL;` (`"\n"`) in `entities.rs:L420-L429`, while returning `"%WSP;"`, `"%WSP*;"`, and `"%WSP+;"` unchanged—causing `dfdl:containsDFDLEntities` to return `false` for character class entities.
- **Minimal Concrete Trigger**: `{ dfdl:containsDFDLEntities('%WSP;') }`, `{ dfdl:containsDFDLEntities('%WSP*;') }`, and `{ dfdl:containsDFDLEntities('%WSP+;') }` return `false` instead of `true`.

### P1-37 — `resolve_path` and `fn:exactly-one` return `DfdlValue::String("")` for `ElementState::Empty` non-string simple elements
- **Locations & Symbols**:
  - [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1408-L1429) (`resolve_path`)
  - [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L479-L495) (`eval_expr_fn_call`, `fn:exactly-one`)
- **DFDL Citation**: OGF DFDL v1.0 §9.2 & §23.2
- **Current vs. Required Behavior**: For simple elements in `ElementState::Empty`, both return `DfdlValue::String("")` without inspecting `DfdlSimpleType`, returning `String("")` instead of `HexBinary(vec![])` for empty `xs:hexBinary` (breaking comparisons with `xs:hexBinary('')`), and silently returning `""` for non-emptyable types (`xs:int`, `xs:date`, etc.).
- **Minimal Concrete Trigger**: Empty `<hb type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="0"/>` referenced in `inputValueCalc="{ ../hb eq xs:hexBinary('') }"` fails with `Cannot compare hexBinary with non-hexBinary value` instead of `true`.

### P2-16 — `validate_ast_namespaces` never validates namespace prefixes inside path predicates (`step.predicate_expr`)
- **Locations & Symbols**: [expr/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/mod.rs#L171-L174), [expr/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/mod.rs#L226-L228) (`validate_ast_namespaces`, `validate_expression_namespaces`)
- **DFDL Citation**: OGF DFDL v1.0 §23.1
- **Current vs. Required Behavior**: Calls `let _ = validate_expression_namespaces(pred_expr, in_scope_namespaces);` on unbraced `step.predicate_expr`, which returns `Ok(())` immediately at `is_expression` (`L172`) and discards any error.
- **Minimal Concrete Trigger**: `{ /ex:root/ex:arr[$undeclared:idx] }` passes `validate_expression_namespaces` with `Ok(())` instead of `SchemaDefinition`.

### P2-17 — Missing exact/upper-bound arity validation across XPath 2.0 and DFDL functions silently ignores extra arguments
- **Locations & Symbols**:
  - [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L879-L893), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L950-L1047), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1090-L1173), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1490-L1521), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1844-L1852), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1860-L1901), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L2415-L2431)
  - [schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L1334-L1365)
- **DFDL Citation**: OGF DFDL v1.0 §23.5.2 & §23.5.3
- **Current vs. Required Behavior**: Extra arguments to 0-arg (`fn:true`, `fn:false`, `dfdl:occursIndex`), 1-arg (`fn:abs`, `fn:ceiling`, `fn:floor`, `fn:round`, `fn:upper-case`, `fn:lower-case`, `dfdl:*DFDLEntities`, `xs:*`, `fn:boolean`), and 2/3-arg (`fn:substring`) functions are silently ignored instead of raising `SchemaDefinition`.
- **Minimal Concrete Trigger**: `{ fn:true(1) }` evaluates to `true` and `{ fn:abs(-5, 'ignored') }` evaluates to `5` instead of `SchemaDefinition`.

### P2-18 — Predefined variable `$dfdl:outputNewLine` fallback returns `"\n"` instead of `"%LF;"`, and `lookup_dfdl_property` omits `"floating"`
- **Locations & Symbols**:
  - [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1555) (`eval_variable`) vs [variables.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L159) (`VariableMap::new`)
  - [properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1745-L1801) (`ResolvedProperties::lookup_dfdl_property`)
- **DFDL Citation**: OGF DFDL v1.0 §7.4 Table 2, §14.1 (`dfdl:floating`), §23.5.3.2 (`dfdl:property`)
- **Current vs. Required Behavior**: `eval_variable` falls back to `"\n"` instead of `"%LF;"` when `ctx.variable_map` is `None`, and `lookup_dfdl_property` omits `"floating"` (`SchemaDefinition` instead of `"no"`).
- **Minimal Concrete Trigger**: `{ $dfdl:outputNewLine }` without `VariableMap` returns `"\n"`; `{ dfdl:property('floating') }` returns `SchemaDefinition`.

---

## Verified Clean Areas

- **IO & Encodings (`io/*`, `encoding/*`)**: `BitReader` / `BitWriter` (including 64-bit shift-register refill/pop/rollback/bit_limit and staged unaligned writes), byte sources/sinks, UTF-8 (including lossy offset tracking), UTF-16BE/LE, UTF-32BE/LE, US-ASCII, ISO-8859-1, CP1252, ISO-8859-13, EBCDIC IBM037, sub-byte encodings, MTA alignment widths, and `utf16Width` handling verified compliant.
- **Layers Registry & Non-Text Length Resolution (`kernel/layer.rs`, `resolution/{length.rs, extensions.rs}`)**: Thread-safe registry locking/reentrancy, `documentFinalTerminatorCanBeMissing`, `outputNewLine`, `fillByte` single-byte checks, `alignmentKind="manual"` MTA enforcement on elements, and `LengthKind::EndOfParent` resolution verified compliant.
- **Rounding, Zoned Decimals, Text Booleans & Non-Base-10 Text Integers (`rounding.rs`, `numbers/zoned.rs`, `text/zoned.rs`, `resolution/boolean.rs`)**: All 8 `textNumberRoundingMode` variants, `roundUnnecessary`, exact arbitrary-precision `round_to_increment_big`, `textNumberRounding="pattern"`, ASCII/EBCDIC `textZonedSignStyle` tables, `textBooleanTrueRep`/`FalseRep` validation, and `textStandardBase` 2/8/16 verified compliant (modulo explicitly excluded TDML preservations).

---

## Recommended Remediation Waves

| Wave | Target Domain & Scope | Findings Covered |
| :--- | :--- | :--- |
| **`PU24`** | **Domain 1 — IO, Layers & Prefixed/Pattern/BitOrder Framing** | `P0-1`, `P0-2`, `P1-1`–`P1-6`, `P2-1` |
| **`PU25`** | **Domain 2 — Parser Engine, PoU, Statements & Coercion** | `P1-7`–`P1-15`, `P2-2`–`P2-4` |
| **`PU26`** | **Domain 3 — Delimiters, Escape Schemes, Nils & Strings** | `P0-3`, `P1-16`–`P1-20`, `P2-5`–`P2-7` |
| **`PU27`** | **Domain 4 — Text Numbers, ICU Patterns & Scientific Formatting** | `P0-4`, `P1-21`–`P1-24`, `P2-8`–`P2-13` |
| **`PU28`** | **Domain 5 — Binary Numbers/Lengths & Calendars** | `P0-5`, `P1-25`–`P1-31`, `P2-14`–`P2-15` |
| **`PU29`** | **Domain 6 — Unparser Suspensions, Measurement, Expressions & Properties** | `P1-32`–`P1-37`, `P2-16`–`P2-18` |
