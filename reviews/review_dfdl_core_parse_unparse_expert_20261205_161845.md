# OGF DFDL v1.0 Parse/Unparse Conformance Review — `crates/dfdl-core`

- **Review Date**: 2026-12-05
- **Normative Standard**: OGF DFDL v1.0 Specification (`GFD-P-R.240`) & W3C XPath 2.0 / XSD 1.0
- **Scope**: `crates/dfdl-core` parse and unparse conformance across all 6 functional domains (`io`, `encoding`, `kernel/parser`, `kernel/unparser`, `expr`, `infoset`, `schema/ir`, `error`, `util`).
- **Exclusions**: Intentional Apache Daffodil TDML / workspace contract preservations are excluded from defect counts (`DelimitedTests.tdml::NumSeq_13a` empty statement-carrier sequence separator, `SimpleTypes-padding` `TextTrimKind::PadChar` justification mapping, `zoned2.tdml::ZonedEBCDICLeadingOverpunchedSignBadDigit`, `TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1`/`OneOnly2`, `outputValueCalc2.tdml` `allow_unsigned_ovc`, `timeFormatting7` `k=0`, calendar `'S'` ms truncation / `timeZoneFormats9` `GMT±` / `calendarCenturyStart`, `Functions.tdml::not_04`/`not_05`/`not_07`/`not_08`, `SequenceGroup.tdml::nestedGroupRefs5` scalar `parsed` Choice branch cap, standalone `{ true }`/`{ false }` evaluation, and `DFDLErrorKind::TypeError` error-matching variant).

---

## Executive Summary

| Domain | Scope | P0 | P1 | P2 | Total |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **1. IO, Encodings, Framing, Layers & Length Kinds** | `io/*`, `encoding/*`, `kernel/layer.rs`, `framing.rs`, prefix/pattern/endOfParent/skip/bitOrder | 3 | 5 | 1 | **9** |
| **2. Parser Engine, PoU, Statements, Groups & Coercion** | `parser/{mod.rs, element/*}`, `infoset/*`, `error.rs`, `pattern.rs` | 3 | 7 | 3 | **13** |
| **3. Delimiters, Escape Schemes, Nils & Strings** | `delimiters/*`, `text/{read_payload.rs, mod.rs}`, `unparser/element/text.rs`, `escape.rs`, `delimiter.rs` | 2 | 9 | 3 | **14** |
| **4. Text Numbers, Patterns, Rounding, Zoned & Booleans** | `numbers/*`, `parse_scalar.rs`, `zoned.rs`, `rounding.rs`, `resolution/{number_text.rs, boolean.rs}` | 1 | 9 | 2 | **12** |
| **5. Binary Numbers, Binary Booleans, HexBinary & Calendars** | `binary.rs`, `calendar/*`, `unparser/element/binary.rs`, `util.rs`, `resolution/{number_binary.rs, calendar.rs}` | 0 | 9 | 3 | **12** |
| **6. Unparser, Suspensions, OVC, Expressions & Variables** | `unparser/{mod.rs, groups.rs, suspensions.rs, validation.rs}`, `expr/*`, `infoset/tree/query.rs` | 3 | 11 | 6 | **20** |
| **Total Verified Findings** | | **12** | **50** | **18** | **80** |

---

## Domain 1: Bitstream IO, Encodings, Framing, Layers & Length Kinds (`3 P0`, `5 P1`, `1 P2`)

### P0-1 — `read_prefix_length_desc` reads sub-byte, non-byte-multiple bit, and >64-bit binary prefix lengths incorrectly
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1014-L1035), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1150-L1186) (`ParserEngine::read_prefix_length_desc`)
  - [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L30-L35) (`ParserEngine::read_binary_bits`)
  - Contrast: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L681-L726), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1018-L1142) (`write_prefix_text_segment`, `write_prefix_length_desc`)
- **DFDL Citation**: §12.3.4 (`dfdl:lengthKind="prefixed"`, `dfdl:prefixLengthType`), §11.1 (`dfdl:encoding`)
- **Current vs. Required Behavior**:
  1. **Sub-byte text prefixes**: Computes `byte_count = bits.div_ceil(8)`, reads 8-bit bytes via `read_binary_bits(8)`, and calls `decode_text_bytes` rather than decoding per `cb`-bit character code unit, over-consuming into payload and failing round-trip with `write_prefix_text_segment`.
  2. **Non-byte-multiple `lengthUnits="bits"` byte-encoding text prefixes**: `bits.div_ceil(8)` reads up to 7 trailing bits past the prefix instead of reading `bits / 8` full bytes + skipping `bits % 8` unused bits.
  3. **Binary prefixes > 64 bits**: `read_binary_bits(bits)` silently clamps `bits.min(64)`, leaving remaining prefix bits in the stream as payload instead of decoding >64-bit integers or raising `ImplementationLimit`.
- **Minimal Concrete Trigger**: `xs:string` with `encoding="X-DFDL-HEX"`, `lengthKind="prefixed"`, `lengthUnits="characters"`, `prefixLengthType` = 1-char (4-bit) text `xs:unsignedInt`. `"AB"` unparses to 12 bits (`[0x2A, 0xB0]`); parse reads 8 bits (`0x2A`) and fails with `Invalid text prefix length '?'`.

### P0-2 — `lengthKind="pattern"` with sub-byte encodings and `lengthUnits="bytes"` rounds matched lengths up via `div_ceil(8)` and skips `encodingErrorPolicy="error"` check
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L737-L760), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L808-L814), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L832-L852) (`ParserEngine::evaluate_length_property_for_rep`)
  - [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L132-L170) (`ParserEngine::read_text_payload`), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1861-L1863) (`parse_single_element_occurrence_inner`)
- **DFDL Citation**: §12.3.5 (`dfdl:lengthKind="pattern"`), §11.2.1 (`dfdl:encodingErrorPolicy`)
- **Current vs. Required Behavior**: When `lengthUnits="bytes"` (default), `evaluate_length_property_for_rep` rounds sub-byte matched characters via `chars.saturating_mul(cb).div_ceil(8)`, causing `read_text_payload` and complex `expected_bits` to over-consume characters or skip bits; `has_malformed_input` also runs on an empty `bytes` vec for sub-byte encodings under `encodingErrorPolicy="error"`. Per §12.3.5, `lengthUnits` does not apply to `lengthKind="pattern"` and matched spans must remain exact `chars * cb` bits with unmapped sub-byte checks enforced.
- **Minimal Concrete Trigger**: `xs:string`, `encoding="X-DFDL-HEX"`, `lengthKind="pattern"`, `lengthPattern="[0-9]"`, `lengthUnits="bytes"`, input `[0x34]`: pattern matches 1 char (`'3'`), returns `1` byte (`8` bits), and `read_text_payload` reads `"34"`.

### P0-3 — Unparsing a layered sequence or zero-branch choice returns early, skipping `terminator`, `trailingSkip`, and `bitOrder` restoration
- **Locations & Symbols**:
  - [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L940-L991) (specifically line 990 `return Ok(());`)
  - [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1072) (zero-branch `Choice` early `return Ok(());`) bypassing lines `1144-1173` in `UnparserEngine::unparse_term_internal`
  - Contrast: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1079-L1431), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2082-L2101)
- **DFDL Citation**: §12.1 (`dfdl:trailingSkip`), §12.2 (`dfdl:terminator`), §11.2 (`dfdl:bitOrder`), §14.2, §15
- **Current vs. Required Behavior**: Both `return Ok(());` statements exit the `outer_res` closure early before lines `1144-1173`, skipping right framing (`terminator`, `trailingSkip`) and `outer_saved_bit_order` restoration on unparse. In addition, layered sequence unparsing (`943-965`) uses static `term.properties.byte_order` instead of `self.eff_byte_order(&term.properties)` and does not propagate `self.current_namespaces` or `self.dynamic_overrides` into `sub_unparser`.
- **Minimal Concrete Trigger**: `<xs:sequence dfdlx:layer="twoByteSwap" dfdl:terminator=";" dfdl:trailingSkip="1" dfdl:alignmentUnits="bytes">` over a 2-byte child: parsing `[0x42, 0x41, b';', 0x00]` succeeds; unparsing emits only `[0x42, 0x41]`, omitting `';'` and the trailing skip byte.

### P1-1 — `prefixIncludesPrefixLength="yes"` and prefix `bitOrder` switching have parse/unparse asymmetries in `read_prefix_length_desc`
- **Locations & Symbols**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L967), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L995-L1019), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1224-L1246); contrast [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L771-L801), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L976-L1002)
- **DFDL Citation**: §12.3.4 (`dfdl:prefixIncludesPrefixLength`), §11.2 (`dfdl:bitOrder`), §12.1.4 (MTA)
- **Current vs. Required Behavior**: `total_start_bit` is captured before `align_mandatory_text` (counting MTA skip bits against element length); non-multiple prefix bit lengths are silently rounded via `div_ceil(8)`/`checked_div(cb)` instead of raising SDE; and `desc.bit_order` byte-alignment check runs before MTA (opposite of unparse). MTA must precede `bit_order` check and `total_start_bit` capture, and non-multiples must raise SDE.
- **Minimal Concrete Trigger**: 4-bit binary int followed by `alignment="1" alignmentUnits="bits" lengthKind="prefixed" lengthUnits="bytes" prefixIncludesPrefixLength="yes"` `xs:string` with 2-byte ASCII prefix: unparsing `(0xF, "abc")` writes 4 bits + 4 MTA fill + `"05abc"`, while parse computes `total_consumed_bits = 20` (`3` bytes) and fails with leftover `'c'`.

### P1-2 — `lengthKind="endOfParent"` is not enforced on complex elements and truncates trailing sub-unit bits/bytes on simple elements via `lengthUnits`
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1854-L1960), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L862-L877), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L226-L248)
- **DFDL Citation**: §12.3.8 (`dfdl:lengthKind="endOfParent"`), §11.2.1 (`dfdl:encodingErrorPolicy`)
- **Current vs. Required Behavior**: Complex `endOfParent` omits `expected_bits` (so `ElementUnused` to parent end is never skipped and `contentLength` underreports); simple `endOfParent` divides by `lengthUnits` (`avail_bits / 8` or `/ char_bits`), dropping trailing odd bytes/bits and skipping malformed-input detection on truncated trailing bytes. Must consume all remaining bits of the enclosing parent regardless of `lengthUnits`.
- **Minimal Concrete Trigger**: Root complex element with `lengthKind="endOfParent"`, 2-byte child, 4-byte input `[0x01, 0x02, 0x00, 0x00]` fails with `Left over data`; UTF-16BE `endOfParent` `lengthUnits="characters"` `encodingErrorPolicy="error"` on `[0x00, 0x41, 0x00, 0x42, 0xFF]` fails with leftover data instead of malformed UTF-16.

### P1-3 — Mandatory Text Alignment is not verified under `alignmentKind="manual"` on unparse (and for delimiters/nils on parse)
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2903-L2922) (`align_for_delimiter`), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L976-L985), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L381); [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1012-L1020), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L461-L469)
- **DFDL Citation**: §12.1.1 (`dfdl:alignmentKind="manual"`), §12.1.4 (Mandatory Text Alignment)
- **Current vs. Required Behavior**: When `alignmentKind="manual"`, unparse silently writes bit-shifted text bytes (`align_for_delimiter` returns `Ok(())`) and parse skips MTA verification on delimiters and nils, instead of verifying byte/character boundary alignment and raising an error when misaligned.
- **Minimal Concrete Trigger**: 4-bit binary int followed by `xs:string` (`encoding="US-ASCII"`, `alignment="8"`, `alignmentUnits="bits"`, `alignmentKind="manual"`): parse rejects unaligned bit 5, unparse `(15, "456")` succeeds and emits shifted bytes `[0xF3, 0x43, 0x53, 0x60]`.

### P1-4 — `unparse_nil_payload` (`nilKind="literalValue"`) ignores `encodingErrorPolicy="error"` for both simple and complex text elements
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2709-L2730) (`unparse_nil_payload`), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L368-L743)
- **DFDL Citation**: §11.2.1 (`dfdl:encodingErrorPolicy="error"`), §13.15 (`dfdl:nilKind="literalValue"`)
- **Current vs. Required Behavior**: `unparse_nil_payload` calls `write_padded_text_with_trunc` (simple) or `encode_text_string` (complex) directly without `check_unmappable_text`, silently replacing unmappable characters with `'?'` (`0x3F`) when `encodingErrorPolicy="error"`.
- **Minimal Concrete Trigger**: Nillable `xs:string` (`encoding="US-ASCII"`, `encodingErrorPolicy="error"`, `nilKind="literalValue"`, `nilValue="£"`): unparsing `<e xsi:nil="true"/>` outputs `0x3F` instead of Unparse Error.

### P1-5 — Parser `trailingSkip` on sequences/choices and mandatory scalar elements fails to enforce `dfdl:bitOrder` byte-boundary rule
- **Locations & Symbols**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2085-L2095), [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L486-L496); contrast [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L750-L761) and [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1154-L1166)
- **DFDL Citation**: §11.2 (`dfdl:bitOrder`), §12.1 (`dfdl:trailingSkip`)
- **Current vs. Required Behavior**: Both paths call `skip_bits(skip_bits)?` directly without `self.ensure_bit_order(term.properties.bit_order)?`, failing to raise RSDE when switching `bitOrder` off a byte boundary on parse (asymmetric with unparse).
- **Minimal Concrete Trigger**: Parent (`bitOrder="mostSignificantBitFirst"`, `trailingSkip="4"` bits) containing 4-bit `bitOrder="leastSignificantBitFirst"` `xs:unsignedByte`: parse succeeds while unparse raises RSDE.

### P2-1 — `read_prefix_length_desc` decodes `fillByte` as Latin-1 (`char::from`) when trimming `textPadKind="none"` text prefixes
- **Locations & Symbols**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L1043-L1049) (`ParserEngine::read_prefix_length_desc`)
- **DFDL Citation**: §12.1.1 (`dfdl:fillByte`), §12.3.4 (`dfdl:prefixLengthType`)
- **Current vs. Required Behavior**: Converts raw `fill_byte` (`0x5C` for `'*'` in `IBM037`) via `char::from` (`'\\'`), failing to strip decoded `'*'` from EBCDIC text prefixes with `textPadKind="none"`. Must strip raw `fill_byte` prior to decoding or decode `[fill_byte]` via `&eff_enc`.
- **Minimal Concrete Trigger**: `encoding="IBM037"`, 2-byte text `prefixLengthType` (`textPadKind="none"`, `fillByte="*"`): unparse `"ABC"` -> `[0xF3, 0x5C]` + `"ABC"`; parse fails with `Invalid text prefix length '3*'`.

---

## Domain 2: Parser Engine, PoU, Statements, Sequences, Choices, Arrays, Hidden Groups & Coercion (`3 P0`, `7 P1`, `3 P2`)

### P0-4 — `dfdl:assert` and `dfdl:discriminator` (`testKind="pattern"`) treat zero-length matches and empty discriminator patterns as `true`
- **Locations & Symbols**:
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L272-L278) (`evaluate_pattern_asserts`), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L447-L473) (`evaluate_discriminator`)
  - Backing call: `crates/dfdl-regex/src/lib.rs:447-459` (`is_match_at_start_with_scratch`)
- **DFDL Citation**: §7.3.1 (`dfdl:assert` `testKind="pattern"`), §7.4.1 (`dfdl:discriminator` `testKind="pattern"`)
- **Current vs. Required Behavior**: Both functions accept `Some(0)` zero-length regex matches as `true` (and empty `disc_trimmed` as `true`) and swallow `StepLimitExceeded` as `false` rather than `ImplementationLimit`. Per §7.3.1 & §7.4.1, a pattern assert/discriminator succeeds only on a non-zero-length match (`Some(n)` with `n > 0`).
- **Minimal Concrete Trigger**: `<xs:choice>` Branch 1 with `<dfdl:discriminator testKind="pattern" testPattern="[0-9]*"/>` + `xs:int` child and fallback Branch 2 on input `"abc"`: `[0-9]*` matches 0 chars, resolves the PoU, and aborts instead of backtracking to Branch 2.

### P0-5 — `peek_pattern_text` validates `encodingErrorPolicy="error"` over up to 64 KiB beyond the matched pattern, breaking mixed text/binary formats
- **Locations & Symbols**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L41-L114) (`ParserEngine::peek_pattern_text`), invoked by `evaluate_pattern_asserts` (`270`) and `evaluate_discriminator` (`461`)
- **DFDL Citation**: §7.3.1, §7.4.1, §11.2 (`dfdl:encodingErrorPolicy="error"`)
- **Current vs. Required Behavior**: Buffers up to 65,536 bytes/chars and checks `has_malformed_input` (and strict char decoding) across the entire 64 KiB buffer *before* running the regex. Trailing binary bytes after the pattern match trigger a false `Malformed character data in pattern statement` error. Only bytes actually inspected/matched for the regex should be subject to `encodingErrorPolicy="error"`.
- **Minimal Concrete Trigger**: `encoding="UTF-8" encodingErrorPolicy="error"` sequence with `<dfdl:discriminator testKind="pattern" testPattern="HDR"/>`, 3-byte `magic`, and 4-byte binary `payload` on `b"HDR\xFF\xFE\x80\x01"`: fails on trailing binary bytes.

### P0-6 — Mandatory scalar element fast path leaves failed complex element unclosed on `InfosetBuilder.stack`, corrupting enclosing §9.5.2 expression discriminators
- **Locations & Symbols**:
  - [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L386-L506) (`parse_element_with_separators_inner`)
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1961-L2082)
  - [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1443-L1457), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2022-L2034), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2065-L2077)
- **DFDL Citation**: §9.5.2 (Discriminators on component failure), §23 (Relative path context)
- **Current vs. Required Behavior**: On the mandatory scalar fast path (`minOccurs=1, maxOccurs=1, sep=None`), a failing complex child pushes `StartElement` (`occurrence.rs:1961`) without rolling back `builder` on error. Enclosing sequence/choice §9.5.2 failure-path expression discriminators evaluate with `builder.current_path()` stuck inside `/root/failedChild` instead of `/root`.
- **Minimal Concrete Trigger**: Choice Branch 1 sequence with `<dfdl:discriminator test="{ ./tag eq 1 }"/>`, `<tag>`, and failing mandatory scalar complex `<body>`: `./tag` resolves against `/root/body/tag` instead of `/root/tag`, returning `false` and wrongly backtracking.

### P1-6 — Incorrect §9.5 statement evaluation order: `newVariableInstance`, `setVariable`, and left framing execute before `testKind="pattern"` discriminators/asserts
- **Locations & Symbols**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L918-L986), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1460-L1470), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L78-L95), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L161-L170)
- **DFDL Citation**: §9.5, §7.3.1, §7.4.1
- **Current vs. Required Behavior**: `newVariableInstance`, `setVariable`, and sequence/choice left framing (`leadingSkip`/`alignment`) execute *before* `testKind="pattern"` discriminators and asserts. Per §9.5, pattern discriminators/asserts must run first at component start before variable statements and left framing.
- **Minimal Concrete Trigger**: Choice Branch 1 sequence with `<dfdl:discriminator testKind="pattern" testPattern="AAA"/>` and `<dfdl:setVariable ref="v" value="1"/>` where `$v` is already set: on `"BBB"`, `setVariable` executes first and raises fatal RSDE instead of backtracking.

### P1-7 — Expression discriminators are skipped when preceding `dfdl:setVariable` or `dfdl:inputValueCalc` fails with a Processing Error
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L229-L306), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1344-L1356), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2195-L2220), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L923), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1443-L1457)
- **DFDL Citation**: §9.5.2 (`dfdl:discriminator` `testKind="expression"`)
- **Current vs. Required Behavior**: Early `?` returns on `execute_set_variables` or `inputValueCalc` PE bypass the component's expression `dfdl:discriminator`, allowing backtracking when the discriminator would evaluate to `true` and lock the PoU.
- **Minimal Concrete Trigger**: Choice Branch 1 has `dfdl:inputValueCalc="{ 1 div 0 }"` + `<dfdl:discriminator test="{ fn:true() }"/>`: choice backtracks to Branch 2 instead of resolving PoU and failing Branch 1.

### P1-8 — Optional `xs:string`/`xs:hexBinary` element with `default` value emits empty value instead of Absent when not known-to-exist
- **Locations & Symbols**: [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L895-L920), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1693-L1731)
- **DFDL Citation**: §9.4.2.2
- **Current vs. Required Behavior**: `occurrence.rs:1693` evaluates `known_to_exist = false` (not substituting default, emitting `""`) and `element/mod.rs:899` skips empty-optional rollback because `elem.default_value.is_some()`. Emits `<b></b>` instead of omitting `b` from the Infoset.
- **Minimal Concrete Trigger**: `<xs:sequence dfdl:separator="," dfdl:separatorSuppressionPolicy="never"><xs:element name="a" .../><xs:element name="b" type="xs:string" minOccurs="0" default="DEF"/></xs:sequence>` on `"hello,"` emits `<b></b>` instead of omitting `b`.

### P1-9 — `choiceLengthKind="explicit"` falsely rejects `xs:sequence` and `inputValueCalc` branches when an inherited default format has `lengthKind="explicit"` and `length > choiceLength`
- **Locations & Symbols**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1669-L1699), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1784-L1815)
- **DFDL Citation**: §15.1.2, §14.2, §13.17
- **Current vs. Required Behavior**: Pre-parse check reads inherited `length_kind`/`length` on non-element / IVC choice branches without checking `matches!(branch_term.kind, TermKind::Element(_)) && branch_term.properties.input_value_calc_prop.is_none()`.
- **Minimal Concrete Trigger**: `<dfdl:format lengthKind="explicit" length="10" lengthUnits="bytes"/>` enclosing `<xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="4">` containing an `<xs:sequence>` or IVC branch: falsely fails with `Branch explicit length exceeds choice explicit length`.

### P1-10 — Leading-separator skipping under `separatorSuppressionPolicy="anyEmpty"` corrupts `occursCountKind="stopValue"` (`%ES;`) and leading `nillable` (`%ES;`) array occurrences
- **Locations & Symbols**: [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L640-L661)
- **DFDL Citation**: §14.2.3 (`anyEmpty`), §16.1.5 (`stopValue`), §13.15 (`nilValue="%ES;"`)
- **Current vs. Required Behavior**: Swallows all leading `,` separators in a `while` loop before occurrence 1 when `minOccurs="0"`, bypassing `occursStopValue="%ES;"` and `nilValue="%ES;"`.
- **Minimal Concrete Trigger**: Infix `,` `anyEmpty` array `minOccurs="0" maxOccurs="3" nillable="true" nilValue="%ES;"` on `",a"` produces only `<e>a</e>` instead of `<e xsi:nil="true"/><e>a</e>`.

### P1-11 — `separatorSuppressionPolicy="trailingEmptyStrict"` is bypassed for trailing zero-length non-element sequence members under `infix`/`prefix` separators
- **Locations & Symbols**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2332-L2442), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1356-L1366)
- **DFDL Citation**: §14.2.3 (`dfdl:separatorSuppressionPolicy="trailingEmptyStrict"`)
- **Current vs. Required Behavior**: Consumes the `Infix`/`Prefix` separator before non-element members and never rejects `sep_matched && member_consumed_zero` under `TrailingEmptyStrict`, accepting trailing separators on empty trailing groups.
- **Minimal Concrete Trigger**: `<xs:sequence dfdl:separator="," dfdl:separatorSuppressionPolicy="trailingEmptyStrict">` with `<a/>` followed by optional-child `<xs:sequence><b minOccurs="0"/></xs:sequence>` on `"hello,"`: accepts instead of Parse Error.

### P1-12 — `coerce_and_validate_ivc_value` violates XSD / XPath 2.0 casting rules for `xs:boolean`, calendar types, `xs:decimal -> xs:int`, and `xs:string -> numeric`
- **Locations & Symbols**: [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L115-L125), [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L409-L625), [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L952-L954); compare [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L477-L494)
- **DFDL Citation**: §13.17, §23.2, XPath 2.0 F&O §17.1, W3C XSD 1.0 §3.2
- **Current vs. Required Behavior**: Accepts `"+1"`/`"01"`/`"-0"` for `xs:boolean`, skips `is_valid_xsd_*` checks on `xs:date`/`xs:time`/`xs:dateTime` (accepting `"2025-99-99"`), rejects `xs:decimal(1.9) -> xs:int` truncation (`1`), and accepts `"$1,234"`/`"0x10"`/`"inf"`/`"Infinity"` via flexible string parsing.
- **Minimal Concrete Trigger**: `inputValueCalc="{ '2025-99-99' }"` on `xs:date` succeeds; `inputValueCalc="{ xs:decimal(1.9) }"` on `xs:int` fails with out-of-range instead of `1`.

### P2-2 — Hidden-group elements emit `ValidationError`s under `ValidationMode::Full`, and `is_hidden` is not propagated dynamically through `GroupRef`/groups
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L128), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1793-L1812), [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L296-L320), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L545-L592), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L392-L416), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2038-L2079)
- **DFDL Citation**: §14.5, §21
- **Current vs. Required Behavior**: Under `ValidationMode::Full`, hidden elements push `Validation` errors even though they are stripped from the Infoset, and shared groups referenced via `hiddenGroupRef` emit elements with `is_hidden: false`.
- **Minimal Concrete Trigger**: `<xs:sequence dfdl:hiddenGroupRef="hg"/>` where `hg` has `xs:maxInclusive="5"` parsed with value `10` under `ValidationMode::Full`: strips `<h>` yet returns a `Validation` error.

### P2-3 — Nilled elements never record `InfosetElement.location`, breaking `dfdl:contentLength` / `dfdl:valueLength` on multi-alternative or variable-length nil values
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1322-L1330), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1820-L1829)
- **DFDL Citation**: §13.15, §23.5.3.2
- **Current vs. Required Behavior**: Nilled elements do not call `builder.set_last_element_location(...)`, leaving `elem.location = None` so `contentLength`/`valueLength` estimate from the first `nilValue` alternative instead of the actual parsed span.
- **Minimal Concrete Trigger**: `nilValue="NONE -"`, `lengthKind="delimited"` parsed on `"-,"` followed by `dfdl:contentLength(../n, 'bytes')`: evaluates to `4` instead of `1`.

### P2-4 — Single-member infix-separated sequence keeps its own separator in `in_scope_delimiters`, prematurely terminating a delimited scalar child
- **Locations & Symbols**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2273-L2289) (`ParserEngine::parse_sequence_members`)
- **DFDL Citation**: §12.2, §14.2.1
- **Current vs. Required Behavior**: Removes the sequence's infix separator from `in_scope_delimiters` only when `seq.members.len() > 1 && is_scalar_required`, leaving it active for single-member scalar sequences (`len() == 1`) and trailing optional scalar members (`minOccurs="0", maxOccurs="1"`).
- **Minimal Concrete Trigger**: `<xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:terminator=";"><xs:element name="a" type="xs:string" minOccurs="1" maxOccurs="1" dfdl:lengthKind="delimited"/></xs:sequence>` on `"foo,bar;"` stops at `","` instead of reading `"foo,bar"`.

---

## Domain 3: Delimiters, Escape Schemes, Nils, Empty/Default, Padding/Trimming & Strings (`2 P0`, `9 P1`, `3 P2`)

### P0-7 — Bitstream `%WSP*;` / `%WSP+;` consume greedily without backtracking, breaking compound delimiters such as `%WSP*;%NL;` and `%WSP*;%SP;`
- **Locations & Symbols**: [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L465-L476), [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L538-L661); contrast [delimiters/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs#L459-L495)
- **DFDL Citation**: §6.3.1.2 Table 2, §12.2, §12.3.2
- **Current vs. Required Behavior**: `DelimToken::WSPStar` / `WSPPlus` in bitstream scanning consume all consecutive DFDL whitespace characters (including `\n`, `\r`, spaces, tabs) without backtracking when followed by a whitespace-overlapping token such as `%NL;`, `%SP;`, or `%CR;%LF;`.
- **Minimal Concrete Trigger**: `<xs:element name="line" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator="%WSP*;%NL;"/>` on `"hello  \n"` (or `"hello\n"`): `%WSP*;` consumes `\n`, causing `%NL;` to fail with `Delimiter mismatch in bitstream`.

### P0-8 — `unescape_escape_character_text` blindly strips trailing pad characters before scanning escape sequences, corrupting escaped trailing pad characters
- **Locations & Symbols**: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1380-L1401) (`unescape_escape_character_text`), called from `871`, `1193`, `1363`
- **DFDL Citation**: §13.2.1 (DFDL-7-089R Rule A)
- **Current vs. Required Behavior**: Runs `while let Some(next) = s.strip_suffix(pad_decoded)` on the raw escaped string before unescaping, stripping trailing escaped pad chars (`"\ "` with `extraEscapedCharacters="%SP;"`) and leaving a dangling escape character that gets discarded. Only unescaped pad characters may be trimmed.
- **Minimal Concrete Trigger**: `length="6" textPadKind="padChar" textTrimKind="padChar" textStringJustification="left" textStringPadCharacter="%SP;"` with `escapeCharacter="\" extraEscapedCharacters="%SP;"`: `"foo "` unparses to `"foo\  "`, re-parses as `"foo"` instead of `"foo "`.

### P1-13 — Static `dfdl:escapeCharacter="{{"` / `dfdl:escapeEscapeCharacter="{{"` fail to collapse the leading `{{` escape to literal `{`
- **Locations & Symbols**: [resolution/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/text.rs#L172-L190), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L899-L901), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L586-L588)
- **DFDL Citation**: §6.3.1, §6.3.2, §13.2.1 Table 41, §23.1
- **Current vs. Required Behavior**: `resolve_text_common` checks `is_expression(raw)` (false for `"{{"`) and passes raw `"{{"` straight to entity decoding instead of collapsing leading `"{{"` via `PropertySyntax::parse`, storing two `'{'` characters.
- **Minimal Concrete Trigger**: `escapeCharacter="{{" escapeEscapeCharacter="{{" separator=","`: unparsing `"a,b"` writes `"a{{,b"` instead of `"a{,b"`.

### P1-14 — `generateEscapeBlock="whenNeeded"` erroneously wraps data merely containing `dfdl:escapeBlockEnd`
- **Locations & Symbols**: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L178-L189) (`CompiledEscapeScheme::escape_text`)
- **DFDL Citation**: §13.2.1 Table 41 (`dfdl:generateEscapeBlock="whenNeeded"`)
- **Current vs. Required Behavior**: Line 185 sets `needs_block = true` whenever `escape_escape.is_some() && text.contains(block_end)`. Under `whenNeeded`, escape blocks are generated only when starting with `escapeBlockStart`, containing an in-scope delimiter, or containing `extraEscapedCharacters`.
- **Minimal Concrete Trigger**: `escapeKind="escapeBlock" escapeBlockStart="[" escapeBlockEnd="]" escapeEscapeCharacter="\" generateEscapeBlock="whenNeeded" separator=","`: unparsing `"a]b"` produces `"[a\]b]"` instead of `"a]b"`.

### P1-15 — `%#rXX;` raw byte entities in `text*PadCharacter` properties are decoded as Latin-1 Unicode codepoints instead of raw bytes
- **Locations & Symbols**: [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L274-L300), [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L446-L451), [string.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/string.rs#L27-L28), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L441-L446), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L836-L849), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L36-L52)
- **DFDL Citation**: §6.3.1.3 (DFDL Byte Entities), §13.4
- **Current vs. Required Behavior**: `%#rFF;` in `textStringPadCharacter` (or number/boolean/calendar pad char) is decoded to `U+00FF` (`'ÿ'`), encoding to `[0xC3, 0xBF]` in UTF-8 / `Unmappable` in US-ASCII / `0xDF` in EBCDIC, and failing UTF-8 malformed-input check on parse instead of emitting/trimming raw byte `0xFF`.
- **Minimal Concrete Trigger**: UTF-8 `xs:string`, `lengthUnits="bytes" length="5" textPadKind="padChar" textTrimKind="padChar" textStringPadCharacter="%#rFF;"`: `"abc"` unparses to `[0x61, 0x62, 0x63, 0xC3, 0xBF]` instead of `[0x61, 0x62, 0x63, 0xFF, 0xFF]`.

### P1-16 — Unparsing `xs:string` with `textPadKind="padChar"` and `xs:minLength` on `delimited`/`pattern`/`endOfParent` elements pads in `lengthUnits` instead of characters
- **Locations & Symbols**: [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L395-L460), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L899-L927)
- **DFDL Citation**: §12.3.1, §13.2.1, §13.4
- **Current vs. Required Behavior**: `text_output_min_len_in_chars` excludes `DfdlValue::String(_)`, routing delimited/pattern/endOfParent `xs:string` with `xs:minLength` into byte/bit padding using default `lengthUnits="bytes"` rather than padding to `minLength` characters.
- **Minimal Concrete Trigger**: UTF-16BE `xs:string` (`lengthKind="delimited" lengthUnits="bytes" textPadKind="padChar" textStringPadCharacter="*"` with `xs:minLength="5"`): `"ab"` writes 5 bytes `[0x00, 0x61, 0x00, 0x62, 0x00]` (corrupting UTF-16BE) instead of 10 bytes `"ab***"`.

### P1-17 — Unmappable literal delimiter characters silently alias to `'?'` in single-byte encodings and match raw UTF-8 bytes in `US-ASCII`
- **Locations & Symbols**: [delimiter.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/delimiter.rs#L327), [delimiter.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/delimiter.rs#L346-L358), [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L570-L586), [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L699-L714)
- **DFDL Citation**: §11.2, §12.2
- **Current vs. Required Behavior**: `CompiledDelimiter::compile` and `match_single_delim_tokens_on` encode `DelimToken::Literal` via `encode_text_string` without `find_unmappable_char`, causing `ISO-8859-1`/`EBCDIC` unmappable literals (e.g. `'€'`) to encode as `'?'` and falsely match `'?'` in input (and `US-ASCII` to match UTF-8 bytes).
- **Minimal Concrete Trigger**: `encoding="ISO-8859-1" lengthKind="delimited" terminator="€"` on `"hello?world"` falsely terminates at `'?'`.

### P1-18 — `nilKind="literalCharacter"` omits trailing unused bytes/bits on explicit lengths not divisible by character width, and fails to reject character-class / multi-char `nilValue` items
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2620-L2641), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1012-L1078), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1167-L1186), [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/coercion.rs#L1014-L1065), [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/nil.rs#L19-L89)
- **DFDL Citation**: §13.15 (`dfdl:nilKind="literalCharacter"`)
- **Current vs. Required Behavior**: Unparse/binary-parse skip remaining `l % char_width` unused bytes/bits (desynchronizing stream), binary `rep_count == 0` falsely matches `""`, and `resolve_nil` never raises SDE on `%WSP*;`/`%WSP+;`/`%NL;`/`%ES;` or multi-char `nilValue` items under `literalCharacter`.
- **Minimal Concrete Trigger**: `UTF-16BE lengthKind="explicit" lengthUnits="bytes" length="5" nilKind="literalCharacter" nilValue="-" fillByte="%#r00;"` unparsing nil emits 4 bytes instead of 5.

### P1-19 — `nilKind="logicalValue"` truncates nil strings under `truncateSpecifiedLengthString="yes"`, and complex elements / invalid `nilValue` tokens are silently ignored on parse
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2642-L2679), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L364), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L367-L459)
- **DFDL Citation**: §13.15, §13.4
- **Current vs. Required Behavior**: Unparse passes `allow_truncate: true` via `unparse_simple_payload` (truncating `"NULL"` to `"NUL"`), while parse silently ignores `nilKind="logicalValue"` on complex elements or invalid lexical tokens (e.g. `"notAnInt"` on `xs:int`) instead of raising SDE.
- **Minimal Concrete Trigger**: `xs:string nillable="true" length="3" truncateSpecifiedLengthString="yes" nilKind="logicalValue" nilValue="NULL"`: unparsing nil emits `"NUL"` instead of Unparse Error.

### P1-20 — Optional empty `xs:string` with `escapeKind="escapeBlock"` and `generateEscapeBlock="always"` is dropped as empty by `is_empty_infoset_element`
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1205-L1310), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2092-L2127); contrast [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L3027-L3040)
- **DFDL Citation**: §13.2.1, §14.2.3
- **Current vs. Required Behavior**: `is_empty_infoset_element` returns `true` for optional `""` strings even with `escapeKind="escapeBlock"` + `generateEscapeBlock="always"`, dropping the element and its separator instead of writing `escapeBlockStart + escapeBlockEnd`.
- **Minimal Concrete Trigger**: Sequence `separator="," separatorSuppressionPolicy="trailingEmpty"`, `<a>foo</a>` followed by optional `<b></b>` with `generateEscapeBlock="always"` quotes: unparses to `"foo"` instead of `"foo,\"\""`.

### P1-21 — `dfdl:escapeCharacterPolicy` (`all` vs `delimiters`) is unimplemented
- **Locations & Symbols**: [keys.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs#L47-L59), [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L29-L44), [resolution/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/text.rs#L139-L255), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L697-L736)
- **DFDL Citation**: §13.2.1 Table 41
- **Current vs. Required Behavior**: Property key is unknown (invalid values ignored) and parser hardcodes `"all"` behavior, stripping escape characters before non-delimiter characters even when `escapeCharacterPolicy="delimiters"`.
- **Minimal Concrete Trigger**: `escapeCharacter="\" escapeCharacterPolicy="delimiters" separator=","`, input `"a\bc,d"` parses as `"abc"` instead of `"a\bc"`.

### P2-5 — `dfdl:documentFinalTerminatorCanBeMissing="yes"` allows arbitrarily many nested non-final terminators to be omitted at EOF
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1276-L1277), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L2137-L2138), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1402-L1403), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1981-L1982)
- **DFDL Citation**: §12.2 (`dfdl:documentFinalTerminatorCanBeMissing`)
- **Current vs. Required Behavior**: Skips every terminator at EOF without verifying `self.in_scope_terminators.is_empty()`, omitting inner terminators when enclosing elements still expect terminators.
- **Minimal Concrete Trigger**: Format `documentFinalTerminatorCanBeMissing="yes"`, root `terminator="]"` containing `<a terminator=";"/>`, input `"hello"`: skips both `;` and `]` instead of failing on missing `;`.

### P2-6 — Complex `lengthKind="explicit"` evaluates dynamic `dfdl:terminator` before parsing children, and nil delimiter expressions skip entity validation
- **Locations & Symbols**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1968-L2002), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L334), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L574)
- **DFDL Citation**: §12.2, §12.3.7
- **Current vs. Required Behavior**: Evaluates `terminator_prop` before child parsing even when `expected_bits.is_some()` (discarding it afterward), breaking forward child refs like `{ ./t }`; nil dynamic delimiter expressions also skip `validate_dfdl_property_entities_evaluated`.
- **Minimal Concrete Trigger**: Complex `<rec lengthKind="explicit" length="4" terminator="{ ./t }">` with children `<t length="1"/>`, `<v length="3"/>` on `";abc;"` fails before parsing `<t>`.

### P2-7 — `EscapeBlock` unparse/parse mismatch when a string ends with `escapeEscapeCharacter` and `escapeBlockEnd` starts with `escapeEscapeCharacter`
- **Locations & Symbols**: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L218-L225), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L523-L572), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1064-L1103), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1289-L1326)
- **DFDL Citation**: §13.2.1 (`escapeBlock` + `escapeEscapeCharacter`)
- **Current vs. Required Behavior**: When `escapeBlockEnd` starts with `escapeEscapeCharacter` (e.g. `"]]"`, `"]"`), unparsing `"a]"` emits `"[a]]]]"`; parse treats the first `"]"` as escaping the immediately following `"]]"` and fails with `Unclosed escape block`.
- **Minimal Concrete Trigger**: `escapeBlockStart="[" escapeBlockEnd="]]" escapeEscapeCharacter="]" generateEscapeBlock="always"`, infoset `"a]"`: unparses `"[a]]]]"` and fails round-trip parse.

---

## Domain 4: Text Numbers, ICU Number Patterns, Rounding, Zoned & Text Booleans (`1 P0`, `9 P1`, `2 P2`)

### P0-9 — Explicit `textNumberRoundingIncrement` applied to shifted mantissa instead of unscaled value in scientific notation (`E`)
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1355-L1372) (`format_text_number`), [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L61-L149) (`validate_text_number_rounding`)
- **DFDL Citation**: §13.6 (`dfdl:textNumberRounding`, `dfdl:textNumberRoundingIncrement`, `dfdl:textNumberRoundingMode`)
- **Current vs. Required Behavior**: Normalizes to mantissa `(m_int, m_frac)` first and applies unscaled `rounding.increment` to the mantissa rather than the original numeric value (opposite of the `@` branch at `numbers/mod.rs:1164-1173`). Both rounding and `roundUnnecessary` divisibility checks produce wrong values/errors.
- **Minimal Concrete Trigger**: `xs:double`, `textNumberPattern="0.00E0"`, `textNumberRounding="explicit"`, `textNumberRoundingMode="roundHalfEven"`, `textNumberRoundingIncrement="10"`: unparsing `123` outputs `"0.00E2"` instead of `"1.20E2"`; `roundUnnecessary` on `120` fails with `Unparse Error`.

### P1-22 — `textNumberCheckPolicy="lax"` rejects integer inputs with all-zero fraction when `textNumberPattern` uses `#` fraction placeholders (`0.##`)
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L169-L178), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L221-L320), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1116-L1122)
- **DFDL Citation**: §13.6, §13.6.1
- **Current vs. Required Behavior**: `pattern_allows_zero_fraction` checks `frac.chars().any(|c| c.is_ascii_digit())`, returning `false` for `0.##` and rejecting `"12.0"` in `lax` mode even though `strict` accepts it.
- **Minimal Concrete Trigger**: `xs:int textNumberPattern="0.##" textNumberCheckPolicy="lax"` on `"12.0"` fails with Parse Error.

### P1-23 — Grouped virtual decimal point patterns (`#,##0V00`) compute wrong grouping size on parse and omit grouping separators on unparse
- **Locations & Symbols**: [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L225-L227), [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L1233-L1266), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1422-L1462)
- **DFDL Citation**: §13.6.1 Table 34 (`V` and `,`)
- **Current vs. Required Behavior**: `extract_dual_grouping_sizes` splits only at `'.'` (not `'V'`) and counts `'V'` and post-`'V'` fraction digits in grouping size; unparser `V` branch never calls `format_grouped_integer`.
- **Minimal Concrete Trigger**: `xs:decimal textNumberPattern="#,##0V00" textStandardGroupingSeparator="," textNumberCheckPolicy="strict"`: unparse `1234.56` outputs `"123456"` instead of `"1,23456"`; parse `"1,23456"` fails.

### P1-24 — Text boolean equal-length SDE is not enforced when `textTrimKind="none"` (with `textPadKind="padChar"`) under `lengthKind="explicit"`
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L784-L793), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L49-L58)
- **DFDL Citation**: §13.9
- **Current vs. Required Behavior**: `enforce_equal_length` checks only `text_pad_kind == None`, omitting `text_trim_kind == None`. Both must require equal-length `textBooleanTrueRep` and `textBooleanFalseRep` under `explicit`/`implicit`, else SDE.
- **Minimal Concrete Trigger**: `xs:boolean lengthKind="explicit" length="5" textPadKind="padChar" textTrimKind="none" textBooleanTrueRep="true" textBooleanFalseRep="false"` succeeds on unparse instead of raising SDE.

### P1-25 — `textStandardZeroRep` is evaluated as a DFDL Expression on unparse instead of strictly a List of DFDL String Literals
- **Locations & Symbols**: [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L153-L168)
- **DFDL Citation**: §13.6 (`dfdl:textStandardZeroRep`), §23.2
- **Current vs. Required Behavior**: Calls `self.eval_runtime_prop_str(raw_zero)?`, interpreting `{...}` in `textStandardZeroRep` as a DFDL expression on unparse rather than literal characters.
- **Minimal Concrete Trigger**: `textStandardZeroRep="{0}"`: parses `"{0}"` as `0`, unparses `0` as `"0"` instead of `"{0}"` (`"{zero"` raises SDE on unparse).

### P1-26 — ICU pattern pad escape `*<digit>` in `BeforePrefix` position fails to parse valid padded inputs
- **Locations & Symbols**: [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L630-L663) (`trim_leading_pad_preserve_digit`, `strip_pattern_affixes_and_pad`)
- **DFDL Citation**: §13.6.1 (`*x` pad escape)
- **Current vs. Required Behavior**: Preserves one trailing pad digit before a non-digit prefix (`"00$5"` -> `"0$5"`), causing `strip_prefix("$")` to fail.
- **Minimal Concrete Trigger**: `xs:int textNumberPattern="*0$##0" textNumberCheckPolicy="strict"` unparses `5` as `"00$5"` then fails to parse `"00$5"`.

### P1-27 — `textNumberCheckPolicy="lax"` fails to parse affixed `Infinity` values when `textStandardInfinityRep` contains `'E'`/`'e'` or when pattern uses `V`/`P`
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L365-L433), [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L1017-L1043), [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L1130-L1138)
- **DFDL Citation**: §13.6, §13.6.1
- **Current vs. Required Behavior**: Lax float path runs exponent splitting and `V`/`P` scaling before matching `textStandardInfinityRep` / `textStandardNaNRep` (unlike `strict`), breaking affixed `"$Infinite"` or `"$Inf"` under `V`/`P`.
- **Minimal Concrete Trigger**: `xs:double textNumberPattern="$#,##0;($#,##0)" textStandardInfinityRep="Infinite" textNumberCheckPolicy="lax"` on `"$Infinite"` fails (succeeds under `strict`).

### P1-28 — `xs:decimal` / `xs:integer` parsing with `V`/`P` checks for explicit decimal separators before stripping pattern affixes
- **Locations & Symbols**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L965-L977)
- **DFDL Citation**: §13.6.1
- **Current vs. Required Behavior**: Inspects `raw` prior to stripping pattern affixes for `'.'` / `eff_dec_sep`, rejecting quoted literal affixes containing `.` (e.g. `"'v.'00V00"`).
- **Minimal Concrete Trigger**: `xs:decimal textNumberPattern="'v.'00V00"` on `"v.1234"` fails with explicit decimal separator error instead of `12.34`.

### P1-29 — Scientific notation (`E`) formatting drops mandatory trailing decimal separator (`0.E0`) and ignores `min_int` when `max_int > min_int > 1` (`#00.0E0`)
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1307-L1316), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1341-L1347), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1390-L1408)
- **DFDL Citation**: §13.6.1
- **Current vs. Required Behavior**: `0.E0` omits `.` on `5.0`/`0.0` (`"5E0"`/`"0E0"` instead of `"5.E0"`/`"0.E0"`), and `#00.0E0` outputs 1 integer digit for `1.23` (`"1.2E0"`) instead of padding to `min_int = 2`.
- **Minimal Concrete Trigger**: Unparse `5.0` with `"0.E0"` -> `"5E0"`; unparse `1.23` with `"#00.0E0"` -> `"1.2E0"`.

### P1-30 — Missing SDE validations for `textNumberPattern` (`¤`, `*` with `V`/`P`, misplaced `*`, unclosed `'`) and empty `textStandardInfinityRep` / `textStandardNaNRep`
- **Locations & Symbols**: [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L39-L65), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L141-L247), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L482-L774), [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L580-L606)
- **DFDL Citation**: §13.6, §13.6.1 Table 34
- **Current vs. Required Behavior**: Accepts empty `textStandardInfinityRep=""`/`textStandardNaNRep=""`, unquoted currency `¤`, `*` with `V`/`P` or mid-affix/mid-body `*`, and unclosed `'`, all of which must raise SDE.
- **Minimal Concrete Trigger**: `textNumberPattern="¤#,##0.00"` or `"* 00V00"` or `"00'USD"` or `textStandardInfinityRep=""` fails to raise SDE.

### P2-8 — Distinctness SDE for standard number separator/special-rep properties is bypassed for runtime expressions and `ignoreCase="yes"`
- **Locations & Symbols**: [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L622-L696), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L68-L158), [unparser/element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L229-L267)
- **DFDL Citation**: §13.6
- **Current vs. Required Behavior**: Distinctness is checked only statically with case-sensitive equality, bypassing dynamic expressions (`{ ',' }`) and `ignoreCase="yes"` collisions (`Inf` vs `INF`).
- **Minimal Concrete Trigger**: `textStandardDecimalSeparator="{ ',' }"` + `textStandardGroupingSeparator=","`, or `ignoreCase="yes" textStandardInfinityRep="Inf" textStandardNaNRep="INF"`: no SDE raised.

### P2-9 — Lax integer fallback helpers hardcode `'.'` as the decimal separator, ignoring `textStandardDecimalSeparator`
- **Locations & Symbols**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L72-L214), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L251-L320)
- **DFDL Citation**: §13.6
- **Current vs. Required Behavior**: `parse_lax_decimal_int_i64_with_exp` and `parse_lax_decimal_uint_u64_with_exp` hardcode `mant.split_once('.')`, accepting `"12.0"` when `textStandardDecimalSeparator=","`.
- **Minimal Concrete Trigger**: `xs:int textNumberCheckPolicy="lax" textStandardDecimalSeparator="," textStandardGroupingSeparator="%SP;"` parses `"12.0"` as `12` instead of Parse Error.

---

## Domain 5: Binary Numbers, Binary Booleans, HexBinary & Calendars (`0 P0`, `9 P1`, `3 P2`)

### P1-31 — Binary `xs:boolean` allows 33–64-bit lengths and `binaryBooleanTrueRep`/`binaryBooleanFalseRep` values exceeding `xs:unsignedInt` (`u32::MAX`)
- **Locations & Symbols**: [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L487-L499), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L720-L742), [element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L424-L446), [resolution/boolean.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/boolean.rs#L25-L56)
- **DFDL Citation**: §12.3.7.2.4, §13.10
- **Current vs. Required Behavior**: Both parse and unparse permit `1..=64` bits (must be `1..=32` bits: SDE for static explicit > 32, PE/UE for runtime/prefixed > 32), and `parse_binary_boolean_rep` accepts `u32::MAX < v <= i64::MAX` (must fit `xs:unsignedInt`, else SDE).
- **Minimal Concrete Trigger**: `xs:boolean lengthKind="explicit" length="8" lengthUnits="bytes" binaryBooleanTrueRep="4294967296"` succeeds instead of SDE.

### P1-32 — `dfdl:binaryPackedSignCodes` accepts illegal nibbles in all four slots (lowercase hex, wrong nibbles, non-`F` unsigned code)
- **Locations & Symbols**: [number_binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_binary.rs#L51-L81), [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L182-L219)
- **DFDL Citation**: §13.7.1.2 (`dfdl:binaryPackedSignCodes`)
- **Current vs. Required Behavior**: Accepts any `A–F`/`a–f` nibbles in positive/negative/unsigned slots and `Ok(None)` for < 4 tokens, instead of enforcing uppercase `pos ∈ {A,C,E,F}`, `neg ∈ {B,D}`, `unsigned == F`, `zero ∈ {A,C,E,F,0}` with SDE.
- **Minimal Concrete Trigger**: `dfdl:binaryNumberRep="packed" dfdl:binaryPackedSignCodes="D C D D"` (or `"c d f c"`) resolves without SDE.

### P1-33 — `binarySeconds`/`binaryMilliseconds` parsing uses wrapping `i64` arithmetic, misclassifying or masking overflow
- **Locations & Symbols**: [calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L278-L298) (`parse_binary_seconds_or_millis`)
- **DFDL Citation**: §13.13
- **Current vs. Required Behavior**: Computes `wrapping_sub` / `wrapping_add` in `i64` before bounds-checking, allowing extreme values (`i64::MAX` or large XSD epoch year offsets) to wrap sign or wrap back into `1..=9999`. Must use checked/`i128` arithmetic.
- **Minimal Concrete Trigger**: `binaryCalendarEpoch="292277000-01-01T00:00:00Z"` with a crafted `i64` millisecond offset wraps into `1..=9999` and returns `Ok(...)` instead of Parse Error.

### P1-34 — Calendar extended year `'u'` combined with era `'G'` fails under `strict` and corrupts BCE years under `lax`
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L749-L795), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1167-L1178); contrast [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L513-L561)
- **DFDL Citation**: §13.11 (ICU extended year `'u'` vs `'y'`)
- **Current vs. Required Behavior**: Stores `'u'` into the same `year` variable as `'y'`, so `'u' + 'G'` rejects `u <= 0` under `strict` and wrongly applies `1 - u` under `lax` (`"-0004-01-01 BC"` -> `"0005-01-01"`).
- **Minimal Concrete Trigger**: `xs:date calendarPattern="uuuu-MM-dd G"` on `"-0004-01-01 BC"` fails under `strict` and returns `"0005-01-01"` under `lax`.

### P1-35 — Two-digit year (`yy`/`YY`/`rr`) and abutting numeric year fields slice fixed byte counts without verifying ASCII digits
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L756-L789)
- **DFDL Citation**: §13.11 (`calendarCheckPolicy="strict"`)
- **Current vs. Required Behavior**: Slices 2 or `count` bytes and calls `str::parse::<i32>()`, accepting leading `'+'`/`'-'` (turning `"-5"` into `1995` and `"+123"` into `0123`). Must require ASCII digits.
- **Minimal Concrete Trigger**: `calendarPattern="yy-MM-dd" calendarCheckPolicy="strict"` parses `"-5-01-01"` as `"1995-01-01"`.

### P1-36 — Milliseconds-in-day `'A'` strict cross-validation runs before 12-hour AM/PM (`'h'`/`'K'` + `'a'`) resolution
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1393-L1465)
- **DFDL Citation**: §13.11
- **Current vs. Required Behavior**: Checks `hour != Some(ah)` at line 1405 before lines 1438–1465 resolve 12-hour AM/PM into 24-hour `0..=23`, rejecting valid formatted output.
- **Minimal Concrete Trigger**: `xs:time calendarPattern="hh:mm:ss a A" calendarCheckPolicy="strict"` fails on `"02:00:00 PM 50400000"`.

### P1-37 — Week-year `'Y'` parsing fails on BC dates with `'G'` and misresolves dates when both `'y'` and `'Y'` appear with `'w'`
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1168-L1178), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1270-L1310), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1533-L1537)
- **DFDL Citation**: §13.11
- **Current vs. Required Behavior**: Era `1 - y` conversion skips `week_year` (`"0001-W01-1 BC"` fails strict check), and `'w'` resolution uses `y = year.or(week_year)` instead of anchoring week calculation on `week_year`.
- **Minimal Concrete Trigger**: `"2019-2020-W01-1"` with `"yyyy-YYYY-'W'ww-e"` fails `strict` and resolves to `"2018-12-31"` instead of `"2019-12-30"` under `lax`.

### P1-38 — `dfdl:calendarLanguage` rejects underscore-separated Unicode language identifiers (`en_US`, `de_DE`) and 1/4–8-letter primary subtags
- **Locations & Symbols**: [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L11-L35), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L409), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L320-L335)
- **DFDL Citation**: §13.11 (`([A-Za-z]{1,8}([\-_][A-Za-z0-9]{1,8})*)`)
- **Current vs. Required Behavior**: Splits only on `'-'` and restricts primary subtag to 2..=3 letters, rejecting `"en_US"`, `"fr_CA"`, `"root"`.
- **Minimal Concrete Trigger**: `dfdl:calendarLanguage="en_US"` raises SDE.

### P1-39 — `validate_binary_calendar_pattern` and `count_pattern_digits` reject digit-only ICU symbols `'A'` and `'Q'`/`'QQ'`/`'q'`/`'qq'`
- **Locations & Symbols**: [resolution/calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calendar.rs#L229-L269), [calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L16-L56)
- **DFDL Citation**: §13.13 (`bcd` / `packed` / `ibm4690Packed`)
- **Current vs. Required Behavior**: Rejects numeric `'A'` and 1–2 char `'Q'`/`'q'` with SDE even though `format.rs`/`parse.rs` support them as digits-only.
- **Minimal Concrete Trigger**: `binaryCalendarRep="bcd" calendarPattern="AAAAAAAA" length="4"` raises SDE.

### P2-10 — Invalid `dfdl:calendarTimeZone` yields backtrackable `Parse` Error under `calendarPatternKind="explicit"`, and `calendarObserveDST` ignores transition hours & pre-2007 US rules
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1571-L1583), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L2113-L2116), [calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L151-L168), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L211-L261)
- **DFDL Citation**: §13.11
- **Current vs. Required Behavior**: Returns `Parse` error instead of `SchemaDefinition` for bad `calendarTimeZone` under explicit pattern; DST check ignores transition hour (`02:00`), historical pre-2007 US DST rules, and `Pacific/Auckland`.
- **Minimal Concrete Trigger**: `calendarPatternKind="explicit" calendarTimeZone="Invalid/Zone"` raises `Parse` instead of `SchemaDefinition`; `"2023-03-12T01:30:00"` in `America/New_York` outputs `-04:00` instead of `-05:00`.

### P2-11 — Strict timezone pattern validation (`is_valid_strict_tz_token`) accepts wrong-format tokens for `'V'`, `'v'`, `'O'`, `'ZZZZ'`, and `'z'`
- **Locations & Symbols**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1714-L1777) (`is_valid_strict_tz_token`)
- **DFDL Citation**: §13.11 (`calendarCheckPolicy="strict"`)
- **Current vs. Required Behavior**: Accepts `"+05"`/`"Z"` for `VV`/`v`, `"utc-0500"` for `OOOO`/`ZZZZ`, and `"America/New_York"` for `'z'`.
- **Minimal Concrete Trigger**: `calendarPattern="yyyy-MM-dd'T'HH:mm:ss VV" calendarCheckPolicy="strict"` accepts `"2023-05-01T12:00:00 +05"`.

### P2-12 — Unparsing negative years with 2-digit `'yy'` or `'YY'` (without `'G'`) computes `rem_euclid(100)` (`-4` -> `"96"`)
- **Locations & Symbols**: [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L476-L480), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L500-L504)
- **DFDL Citation**: §13.11
- **Current vs. Required Behavior**: Uses `display_y.rem_euclid(100)`, producing `96` for year `-4` instead of magnitude-based truncation (`unsigned_abs() % 100`).
- **Minimal Concrete Trigger**: Unparsing `xs:date("-0004-01-01")` with `"yy-MM-dd"` emits `"96-01-01"`.

---

## Domain 6: Unparser Engine, Suspensions, OVC, Expressions, Variables & Infoset Queries (`3 P0`, `11 P1`, `6 P2`)

### P0-10 — Variable-width suspended `outputValueCalc` using `dfdl:contentLength`/`dfdl:valueLength` commits stale length before alignment-shifting tail replay
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4352-L4452) (`resolve_and_splice_suspensions`), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3993-L4085) (`resolve_unordered_suspensions`)
- **DFDL Citation**: §17, §20, §23.5.3.1
- **Current vs. Required Behavior**: Permanently writes `seg0`'s `ovc_bytes` into `self.writer` at lines `4370-4377` before replaying the tail at `start_pos + ovc_bits`. If shifting the downstream target element changes its alignment fill bits (and thus `contentLength`/`valueLength`), the committed length in `seg0` is stale and corrupts the bitstream. Must converge `seg0` and tail to a fixed point before permanently writing `seg0`.
- **Minimal Concrete Trigger**: Text delimited `hdrLen` (`outputValueCalc="{ dfdl:valueLength(../body, 'bytes') }"`, `terminator=":"`) before complex `body` containing 1-byte `tag` + 4-byte-aligned `val`: speculative tail at offset 0 measures 8 bytes (`"8:"`), shifting `body` to byte 2 where `val` only needs 1 pad byte (`6` bytes on wire, header says `8`).

### P0-11 — `normalize_infoset_path` leaves `predicate_expr = Some(...)` on literal index predicates, breaking `paths_refer_to_same_node` and causing infinite OVC recursion
- **Locations & Symbols**: [expr/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs#L443-L446), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1040-L1043), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L795-L805), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1216-L1238)
- **DFDL Citation**: §23.2, §17
- **Current vs. Required Behavior**: Clones `step` in the literal-index branch without clearing `new_step.predicate_expr = None`, causing `steps_match_node` (`if a.predicate_expr.is_some() { return false; }`) to return `false` and `eval_ovc_for_path` to self-recurse until `MAX_EVAL_DEPTH`.
- **Minimal Concrete Trigger**: Array `<arr minOccurs="1" maxOccurs="2" outputValueCalc="{ ../arr[1] + 1 }"/>` recurses to `MAX_EVAL_DEPTH` on occurrence 1 instead of self-reference error.

### P0-12 — Unparser suspension variable state machine loses `VariableState::Read` on replay and leaks downstream `dfdl:setVariable` writes backward into `seg0`
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3734-L3807), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4160-L4234), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4379-L4382), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3867-L3925)
- **DFDL Citation**: §7.7.1, §20
- **Current vs. Required Behavior**: `prepare_suspended_seg_vmap` only restores `Defined -> Read` (not `Defined -> Set`), leaking downstream `setVariable` values backward into suspended `seg0`, while `collect_seg0_var_updates` requires `*prev_val != v.current_value` on `Defined -> Read`, discarding `seg0`'s `Read` transition on replay so a later `setVariable` fails to raise SDE.
- **Minimal Concrete Trigger**: `a` (`outputValueCalc="{ $v + ../c }"`) suspends on `../c`; `b` sets `$v = 20` (default `10`); `c` is OVC `1`: `a` reads `20` from `b` instead of default `10` + SDE on `b`.

### P1-40 — `dfdl:setVariable` on `xs:sequence`/`xs:choice` executes after dynamic `encoding`/`byteOrder` evaluation, violating §9.5 evaluation order
- **Locations & Symbols**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L495-L506) (`unparse_term_internal`)
- **DFDL Citation**: §9.5
- **Current vs. Required Behavior**: Evaluates `evaluate_unparse_dynamic_bo_enc` before `execute_set_variables` on sequences/choices, reading variables before `setVariable` runs (raising SDE if variable had default).
- **Minimal Concrete Trigger**: `<xs:sequence dfdl:encoding="{ $enc }"><annotation>...<setVariable ref="enc" value="UTF-16BE"/>...</sequence>` fails with SDE.

### P1-41 — Suspended optional element resolving to zero bits emits stray prefix/infix separator under `anyEmpty` / `trailingEmpty*`
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1721-L1779), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2128-L2182), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3122-L3175), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4301-L4338)
- **DFDL Citation**: §14.2.3, §20
- **Current vs. Required Behavior**: Takes `writer_cp` *after* emitting `prefix`/`infix` separator; when suspended optional element resolves to `0` bits, the already-emitted separator is never suppressed.
- **Minimal Concrete Trigger**: Infix `,` `anyEmpty` sequence `[a="X", b (minOccurs=0, OVC="{ if (../c eq 0) then '' else 'Y' }"), c (OVC="{ 0 }")]` outputs `"X,,0"` instead of `"X,0"`.

### P1-42 — `separatorSuppressionPolicy="anyEmpty"` fails to suppress `prefix`/`infix` separators for required zero-length non-nil complex elements
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2190-L2229), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3177-L3214)
- **DFDL Citation**: §14.2.3
- **Current vs. Required Behavior**: `suppress_prefix_infix` checks `!is_required` without `allow_req_complex_any_empty` (unlike `suppress_postfix` right below it), leaving stray leading/infix separators before/after empty required complex elements.
- **Minimal Concrete Trigger**: Infix `,` `anyEmpty` sequence with required empty complex `<c/>` + `<d>hello</d>` emits `",hello"` instead of `"hello"`.

### P1-43 — Dynamic `dfdl:separator` expression is re-evaluated inside child array `occursIndex` context during suspension replay and cannot defer forward OVC references
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2403-L2449), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4028-L4061), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4389-L4435)
- **DFDL Citation**: §14.2, §20, §23.5.3.2
- **Current vs. Required Behavior**: Propagates suspension errors when extracting sequence separator before body, and stores raw expression in `seq_args` so replay evaluates it inside child element's `current_occurs_index`.
- **Minimal Concrete Trigger**: Outer array `row` with `separator="{ if (dfdl:occursIndex() eq 1) then ',' else ';' }"` containing suspended OVC child array `item[1..2]`: replaying `item[2]` evaluates `occursIndex()` as `2` (`';'`) instead of `row`'s `1` (`','`).

### P1-44 — `dfdl:valueLength` ignores `truncateSpecifiedLengthString="yes"`, `measure_element_content_core` ignores OVC values, and `term_content_depends_on_bit_offset` misses MTA
- **Locations & Symbols**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L968-L996), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1165), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1398-L1434), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L321-L336), [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1496-L1593)
- **DFDL Citation**: §23.5.3.1, §12.1.4, §13.2.1
- **Current vs. Required Behavior**: `valueLength` returns untruncated string length when `truncateSpecifiedLengthString="yes"`, `measure_element_content_core` measures `""`/`0` on empty/NoValue OVC elements (without `ovc_values` lookup) and skips coercion, and `term_content_depends_on_bit_offset` ignores UTF-8/byte MTA when `alignment="1" alignmentUnits="bits"`.
- **Minimal Concrete Trigger**: `len = dfdl:valueLength(../s, 'bytes')` for `xs:string length="3" truncateSpecifiedLengthString="yes"` value `"hello"` yields `5` instead of `3`.

### P1-45 — `resolve_path` silently atomizes complex elements in `ElementState::Empty` to `""` instead of raising an Expression Evaluation Error
- **Locations & Symbols**: [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1319-L1321) (`resolve_path`)
- **DFDL Citation**: §23.2, XPath 2.0 §2.4.2
- **Current vs. Required Behavior**: Returns `DfdlValue::String("")` on `ElementState::Empty` without checking whether the element has children or a complex schema type.
- **Minimal Concrete Trigger**: `{ ../c eq '' }` where `c` is a complex element (`<c/>`) evaluates to `true` instead of erroring.

### P1-46 — Substring `.contains()` circularity heuristic in `eval/mod.rs` and `navigation.rs` triggers false-positive circular reference errors on valid schemas
- **Locations & Symbols**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L866-L895), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1257-L1286)
- **DFDL Citation**: §23.2, §12.3.7, §13.2.1
- **Current vs. Required Behavior**: Runs `len_expr.contains(clean_curr)` substring search, failing whenever the current element's local name happens to be a substring of a `truncateSpecifiedLengthString="yes"` target's `length` expression.
- **Minimal Concrete Trigger**: `str` has `length="{ ../data }" truncateSpecifiedLengthString="yes"`, followed by `<a>` with `inputValueCalc="{ dfdl:valueLength(../str, 'bytes') }"`: `"{ ../data }".contains("a")` falsely fails as circular.

### P1-47 — Node-taking functions fail to unwrap `if-then-else` node expressions, and `fn:count`/`fn:exists` miss synthesized array OVC keys
- **Locations & Symbols**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L300-L726), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1157-L1168)
- **DFDL Citation**: §23.2, §23.5.2, §23.5.3.1
- **Current vs. Required Behavior**: `fn:exists`, `fn:empty`, `fn:not`, `fn:exactly-one`, `fn:local-name`, `fn:nilled`, `fn:namespace-uri`, `dfdl:valueLength`, and `dfdl:contentLength` do not unwrap `ExprAst::IfThenElse` (and `valueLength`/`contentLength` do not unwrap `dfdlx:trace`), and `fn:count`/`fn:exists` ignore `/path[1..N]` keys in `ovc_values`.
- **Minimal Concrete Trigger**: `{ fn:exists(if (../flag eq 1) then ../optA else ../optB) }` when `optA` is absent raises `does not exist` instead of `false`.

### P1-48 — `VariableMap::find_var_index_by_qname` and `lookup_variable` violate namespace isolation for unprefixed and cross-namespace variable references
- **Locations & Symbols**: [variables.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L323-L372), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1461-L1484)
- **DFDL Citation**: §7.6, §7.7, §23.2
- **Current vs. Required Behavior**: `find_var_index_by_qname` falls back to returning the first non-`dfdl` variable in *any* namespace when `name.namespace` is `None`, violating XML namespace isolation.
- **Minimal Concrete Trigger**: Schema A (`urn:ns1`) defines `v = 1`; Schema B (`urn:ns2`) references `$v` without prefix `ns1:` and resolves to `1` instead of Undefined Variable SDE.

### P1-49 — `xs:integer` silently truncates fractional `xs:string` inputs, and `xs:float`/`xs:double` accept illegal XSD lexical strings (`"infinity"`, `"+INF"`, `"-NaN"`, `"+NaN"`)
- **Locations & Symbols**: [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1249-L1288), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1384-L1425), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1464-L1503)
- **DFDL Citation**: §23.5.1, XPath 2.0 F&O §17.1.1, XSD 1.0 §3.2.4/§3.2.5/§3.3.13
- **Current vs. Required Behavior**: `xs:integer('12.34')` truncates to `12` instead of erroring; `xs:float`/`xs:double` accept `"+INF"`, `"infinity"`, `"+NaN"`, `"-NaN"` via Rust's `str::parse`.
- **Minimal Concrete Trigger**: `{ xs:integer('12.34') }` -> `12`; `{ xs:double('+INF') }` succeeds.

### P1-50 — `fn:abs` and `fn:round-half-to-even` spuriously overflow integer subtypes, and `fn:round-half-to-even` silently coerces non-integer `$precision`
- **Locations & Symbols**: [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1023-L1049), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L2286-L2363)
- **DFDL Citation**: §23.5.2, XPath 2.0 F&O §6.4.1 & §6.4.5
- **Current vs. Required Behavior**: Keeps narrow integer subtypes (`i8`/`u8`/...) causing overflow on `fn:abs(xs:byte(-128))` and `fn:round-half-to-even(xs:byte(126), -1)`, and coerces `'notAnInt'` `$precision` to `0` via `value_to_i64`.
- **Minimal Concrete Trigger**: `{ fn:abs(xs:byte(-128)) }` errors instead of `128`; `{ fn:round-half-to-even(1.5, 'notAnInt') }` returns `2` instead of error.

### P2-13 — `xpath_round_f64`/`xpath_round_f32` misround IEEE-754 `x + 0.5` boundary values, and `helpers.rs` floor/ceil/round fail to guard `NaN`
- **Locations & Symbols**: [helpers.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/helpers.rs#L100-L231)
- **DFDL Citation**: §23.5.2, XPath 2.0 F&O §6.4.2–§6.4.4
- **Current vs. Required Behavior**: Uses `xpath_floor(x + 0.5)`, misrounding `0.49999999999999994` -> `1.0` and `4503599627370495.0` -> `4503599627370496.0`; `floor`/`ceil`/`round` helpers do not guard `x.is_nan()`.
- **Minimal Concrete Trigger**: `{ fn:round(xs:double('0.49999999999999994')) }` returns `1.0` instead of `0.0`.

### P2-14 — XSD `24:00:00` midnight rollover and canonical fractional seconds trimming in XPath date/time component accessors
- **Locations & Symbols**: [helpers.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/helpers.rs#L609-L635) (`parse_time_components`, `parse_datetime_components`)
- **DFDL Citation**: §23.5.2, XSD 1.0 §3.2.7/§3.2.8, XPath 2.0 F&O §10.5.10
- **Current vs. Required Behavior**: `fn:hours-from-time(xs:time('24:00:00'))` returns `24` instead of `0`, `fn:day-from-dateTime(xs:dateTime('2020-01-01T24:00:00'))` returns `1` instead of `2`, and `fn:seconds-from-time(xs:time('12:00:05.500'))` retains trailing zeros (`"5.500"`).
- **Minimal Concrete Trigger**: `{ fn:day-from-dateTime(xs:dateTime('2020-01-01T24:00:00')) }` returns `1` instead of `2`.

### P2-15 — Enclosing-element `valueLength`/`contentLength` detection uses non-namespace-aware `steps().starts_with`, and 0-child explicit complex `valueLength` returns `contentLength`
- **Locations & Symbols**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L787-L790), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1061-L1093)
- **DFDL Citation**: §23.5.3.1
- **Current vs. Required Behavior**: Structural `starts_with` misses `{ns}local` vs `pfx:local` ancestor detection, and a 0-child explicit complex element (`length="10"`) falls through to `bit_len` (`10`) on `valueLength` instead of `0`.
- **Minimal Concrete Trigger**: Child inside `<ns:rec>` calling `dfdl:contentLength(..)` when `current_path` uses Clark notation misses ancestor guard; `dfdl:valueLength(../emptyExplicitComplex, 'bytes')` returns `10` instead of `0`.

### P2-16 — Unordered sequence missing element with both `outputValueCalc` and `nillable="true" useNilForDefault="yes"` synthesizes `Nil` framing over an OVC value
- **Locations & Symbols**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3256-L3267), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1759-L1788)
- **DFDL Citation**: §13.15, §17
- **Current vs. Required Behavior**: Checks `can_use_nil_default` before `has_ovc` in unordered sequence synthesis, creating `ElementState::Nil` so initiator/terminator use `nilValueDelimiterPolicy` while payload emits OVC value.
- **Minimal Concrete Trigger**: Missing element with `outputValueCalc` + `nillable="true" useNilForDefault="yes"` in unordered sequence.

### P2-17 — Absolute path queries skip root step index predicates (`/root[2]`, `/root[0]`)
- **Locations & Symbols**: [infoset/tree/query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L162-L220) (`find_elements_in_tree_impl`)
- **DFDL Citation**: §23.2
- **Current vs. Required Behavior**: Matches `doc.root` without checking `steps[0]` index predicates, so `/root[2]` and `/root[0]` still return the root element.
- **Minimal Concrete Trigger**: `{ fn:count(/root[2]) }` evaluates to `1` instead of `0`.

### P2-18 — `resolve_step_ns` and `fn:namespace-uri` search `in_scope_namespaces` forward instead of `.iter().rev().find(...)`
- **Locations & Symbols**: [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L772) (`resolve_step_ns`), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L678) (`fn:namespace-uri`)
- **DFDL Citation**: §23.2, XML Namespaces 1.0 §6.1
- **Current vs. Required Behavior**: Both search forward from outermost namespace bindings, returning shadowed outer URIs instead of innermost bindings.
- **Minimal Concrete Trigger**: Nested element rebinding `xmlns:p="urn:inner"` over `xmlns:p="urn:outer"` calling `fn:namespace-uri(p:elem)` returns `"urn:outer"`.

---

## Recommended Remediation Roadmap (Waves PU18–PU23)

Each wave must end with **0 warnings** and **0 failures** on all 4 gates:
`cargo check --no-default-features && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --exclude dfdl-tests && cargo test -p dfdl-tests --release`

| Wave | Scope | Finding IDs |
| :--- | :--- | :--- |
| **PU18** | IO, Encodings, Framing, Layers & Length Kinds | `P0-1..P0-3`, `P1-1..P1-5`, `P2-1` |
| **PU19** | Parser Engine, PoU, Statements, Groups & Coercion | `P0-4..P0-6`, `P1-6..P1-12`, `P2-2..P2-4` |
| **PU20** | Delimiters, Escape Schemes, Nils & Strings | `P0-7..P0-8`, `P1-13..P1-21`, `P2-5..P2-7` |
| **PU21** | Text Numbers, Patterns, Rounding, Zoned & Text Booleans | `P0-9`, `P1-22..P1-30`, `P2-8..P2-9` |
| **PU22** | Binary Numbers, Binary Booleans & Text/Binary Calendars | `P1-31..P1-39`, `P2-10..P2-12` |
| **PU23** | Unparser, Suspensions, OVC, Expressions & Variables | `P0-10..P0-12`, `P1-40..P1-50`, `P2-13..P2-18` |
