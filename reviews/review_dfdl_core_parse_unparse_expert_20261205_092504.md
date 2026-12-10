# DFDL v1.0 Normative Parse & Unparse Expert Review — `crates/dfdl-core`

- **Review Timestamp**: `2026-12-05 09:25:04 CET`
- **Target Scope**: `crates/dfdl-core/src` (parser, unparser, IO/bitstreams, encodings, framing/delimiters/escape schemes, text/binary numbers, zoned decimals, rounding, booleans, calendars, groups/PoUs/arrays/layers, suspensions, variables, and expression runtime)
- **Baseline**: Post-Waves PU6–PU11 state (4 mandatory verification gates passing; `185 passed; 0 failed; 2 ignored` in `dfdl-tests`)
- **Normative Standard**: OGF DFDL v1.0 (`GFD-P-R.240`), XPath 2.0 / Functions & Operators, XSD 1.0, and ICU LDML number/calendar patterns

---

## Executive Summary

| Domain | Normative Scope | P0 | P1 | P2 | Total |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Domain 1** | IO, Bitstreams, Byte/Bit Order, Encodings, Framing & Alignment (§6.3, §11, §12, §20) | 1 | 5 | 2 | 8 |
| **Domain 2** | Parser Core, PoUs, Backtracking, Sequences, Choices, Arrays, Hidden Groups & Layers (§7, §9, §14–§17, §21–§22) | 7 | 8 | 5 | 20 |
| **Domain 3** | Delimiters, Escape Schemes, Text Strings, Padding/Trimming, Pattern, Nils & HexBinary (§6.3, §12.2–§12.3, §13.2, §13.15–§13.16, §19) | 1 | 10 | 6 | 17 |
| **Domain 4** | Text Numbers, Zoned Decimals, Rounding & Booleans (§13.5, §13.6, §13.10, §13.14) | 2 | 8 | 4 | 14 |
| **Domain 5** | Binary Numbers, Packed/BCD/IBM4690, IEEE/IBM390 Floats & Calendars (§13.7–§13.9, §13.11–§13.13) | 2 | 9 | 4 | 15 |
| **Domain 6** | Unparser Core, Suspensions, Groups/Separators, OVC/IVC & Expression Runtime (§7.7, §14–§18, §20, §23) | 2 | 13 | 4 | 19 |
| **Total** | **`crates/dfdl-core/src` Parse & Unparse Surface** | **15** | **53** | **25** | **93** |

---

## Intentional TDML- / Daffodil-Governed Exclusions (Not Filed as Bugs)

The following deviations from raw prose are intentionally preserved for Apache Daffodil TDML / ground-truth parity and were excluded from the defect counts above:

1. **2-byte UTF-8 overlong collapse**: [utf8.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/utf8.rs#L31-L40) collapses `0xC0`/`0xC1` + continuation byte to a single `U+FFFD` to match TDML expectations.
2. **Low-bit alignment fill orientation**: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L43-L49) `fill_low_bits` matches Daffodil `DataOutputStreamImplMixin::skip`.
3. **Trailing EOF fragment zero-padding**: [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L443) and [bitstream.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L896-L901) pad partial final EOF fragments per TDML unit expectations.
4. **Packed-only default `calendarTimeZone` for binary calendars**: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L127-L134) applies `calendarTimeZone` only to `BinaryCalendarRep::Packed`, not `bcd`/`ibm4690Packed` (`SimpleTypes.tdml` / `TestFakeTDL.tdml`).
5. **`wrapping_add` epoch arithmetic in binarySeconds/binaryMilliseconds**: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L282-L298) matches `BinaryCalendar.tdml` test expectations.
6. **`xs:integer` fractional string truncation**: [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1354) keeps `xs:integer` accepting fractional string literals (`Functions.tdml::integer_constructor_05`), whereas `xs:nonNegativeInteger` rejects fractional strings.
7. **Possessive greedy `%WSP*;`/`%WSP+;` delimiter matching**: [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L465-L476) matches `DelimitedTests.tdml::delimsCheck` (`%WSP*;%NL;` non-backtracking).

> [!NOTE]
> **TDML Verification Caveat on Reclassification / Strict Findings:** `P0-2`, `P0-3`, and `P0-13` must be verified carefully against official Daffodil TDML error-expectation / OVC test cases (`assert`/`discriminator` runtime SDE tests, `emptyElementParsePolicy`, and OVC signed binary packing) during remediation.

---

## Domain 1: IO, Bitstreams, Byte/Bit Order, Encodings, Framing & Alignment (§6.3, §11, §12, §20)

### P0-1 — `ParserEngine` leaks `self.delim_encoding` out of dynamic-encoding / unsignaled-UTF child terms
- **Location**: [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L435-L456), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L513), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L531), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L59-L93), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L141)
- **DFDL Citation**: §11.1, §12.2, §14.2
- **Current Behavior**: `saved_enc` is only saved when `self.delim_encoding != t.properties.encoding`. Because dynamic `dfdl:encoding="{...}"` compiles with placeholder `EncodingKind::Utf8` (and unsignaled UTF-16/UTF-32 with `Utf16Be`/`Utf32Be`), `saved_enc` is `None` when the parent matches that static placeholder; `evaluate_dynamic_bo_enc` overwrites `self.delim_encoding` and it is never restored on return.
- **Required**: `dfdl:encoding` must be scoped strictly to the declaring term and always restored after leaving that term.
- **Trigger**: UTF-8 sequence with `separator=","` containing a child element/group with `dfdl:encoding="{/root/enc}"` evaluating to `"IBM037"` or `"UTF-16BE"`: parent separator matching after the child fails looking for EBCDIC/UTF-16BE bytes.

### P1-1 — Parser validates `dfdl:bitOrder` byte-boundary rule BEFORE `leadingSkip` and `alignment` on Sequence/Choice/GroupRef
- **Location**: [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L927-L966) (`L935`), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L476)
- **DFDL Citation**: §11.3, §12.1 (`LeadingAlignment = LeadingSkip AlignmentFill`)
- **Current Behavior**: Calls `self.ensure_bit_order(term.properties.bit_order)?;` before skipping `leading_skip` bits (`L936`) and `alignment` (`L940-L950`), contradicting the unparser (`unparser/mod.rs:509-547`).
- **Required**: `LeadingSkip` and `AlignmentFill` execute in the prior bitOrder before checking whether `BitOrderChange` lands on a byte boundary.
- **Trigger**: 3-bit MSBF element followed by an `xs:sequence` with `bitOrder="leastSignificantBitFirst"`, `leadingSkip="5"`, `alignmentUnits="bits"` raises a spurious byte-boundary SDE on parse while unparse succeeds.

### P1-2 — Dynamic `dfdl:byteOrder` expressions are skipped for binary `prefixLengthType` on complex, text, and `xs:hexBinary` elements
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L259-L276), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1407-L1418), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L757), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L478-L494)
- **DFDL Citation**: §11.2, §12.3.5
- **Current Behavior**: `evaluate_dynamic_bo_enc` and `evaluate_unparse_dynamic_bo_enc` skip evaluating `byte_order_prop` when `reads_byte_order == false` (complex, text/string, and hexBinary elements), leaving `dynamic_overrides.byte_order = None` when unparsing/parsing their binary `prefixLengthType`.
- **Required**: Evaluate `dfdl:byteOrder` whenever a component's binary `prefixLengthType` inherits byteOrder from the enclosing term.
- **Trigger**: `<dfdl:format byteOrder="{/root/bo}"/>` (`"littleEndian"`) on a `lengthKind="prefixed"` (`xs:unsignedShort`) `xs:string`, `xs:hexBinary`, or complex element reads/writes big-endian (`00 05`) instead of little-endian (`05 00`).

### P1-3 — `write_prefix_length_desc` rounds non-byte-multiple `lengthUnits="bits"` text and packed/BCD prefixes up via `div_ceil(8)`
- **Location**: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1033-L1130) (`L1034`, `L1049`, `L1075-L1117`), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1143), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1161), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L1177)
- **DFDL Citation**: §12.3.5, §13.7
- **Current Behavior**: Uses `prefix_bits.div_ceil(8)` for byte-encoded text prefixes (`12` bits -> `2` bytes = 16 bits, overwriting 4 extra bits and failing to catch 2-byte overflow) and for Packed/BCD/IBM4690 nibbles (`12` bits -> 16 bits written).
- **Required**: Text whole bytes must fit in `prefix_bits / 8` with remaining `prefix_bits % 8` bits fill-padded; Packed/BCD/IBM4690 prefixes must emit exactly `prefix_bits` bits.
- **Trigger**: US-ASCII text `prefixLengthType` with `length="12"` `lengthUnits="bits"` and `textPadKind="padChar"` emits `"05"` (16 bits) instead of 12 bits, shifting downstream fields by 4 bits.

### P1-4 — `count_payload_length_units` counts synthetic leading/trailing pad bits when computing `lengthUnits="characters"` for `lengthKind="prefixed"`
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1226-L1271), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2052-L2064), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2308-L2316)
- **DFDL Citation**: §12.3.5 (`lengthKind="prefixed"`, `lengthUnits="characters"`)
- **Current Behavior**: Sub-writer initialized at `content_start_bit` prepends `content_start_bit % 8` zero bits in byte 0 and `flush()` appends trailing zero bits; `count_payload_length_units` decodes the raw byte buffer without stripping the leading offset or bounding to `payload_bits`.
- **Required**: Count characters strictly over the unpadded `payload_bits` starting at `content_start_bit % 8`.
- **Trigger**: Complex/nil prefixed element starting at bit 4 with `lengthUnits="characters"` (US-ASCII) and 8 bits of payload produces a 2-byte staging buffer and writes prefix length `2` instead of `1`.

### P1-5 — Nested `prefixLengthType` unparsing bypasses `desc.bit_order`, breaks binary-outer/text-inner nesting, and misaligns complex content via hardcoded 1-digit estimation
- **Location**: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L830-L939), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2158-L2189), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2243-L2324)
- **DFDL Citation**: §11.3, §12.1, §12.3.5
- **Current Behavior**:
  1. Nested `write_prefix_length_desc` returns early (`L910`) skipping `desc.bit_order` validation/switching (`L923-L939`).
  2. When outer prefix is binary and `nested_desc.is_text()`, branching enters the text-formatting arm, emitting ASCII digits instead of binary integer bytes.
  3. `estimate_prefix_end_bit` (`L2182-L2188`) hardcodes `own_bits = char_width.max(8)`, causing complex content containing 4-byte aligned children to miscalculate alignment fill whenever a nested text prefix is multi-digit (`>= 10`) or sub-byte and splicing without replay.
- **Required**: Enforce `desc.bit_order`, dispatch each prefix level on its own `representation`, and align/replay complex prefixed content relative to the actual prefix end bit.
- **Trigger**: Complex element with nested prefix emitting `"10"` (2+ bytes) containing an internal child with `alignment="4" alignmentUnits="bytes"`.

### P2-1 — `write_prefix_length_desc` silently rounds/truncates non-divisible `prefixIncludesPrefixLength` unit conversions
- **Location**: [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L760-L769)
- **DFDL Citation**: §12.3.5 (`dfdl:prefixIncludesPrefixLength`)
- **Current Behavior**: `units_from_bits` rounds bits up via `div_ceil(8)` for `Bytes` and truncates via `checked_div(parent_cb)` for `Characters` (e.g., an 8-bit prefix on a 16-bit UTF-16BE character-unit element becomes `0`).
- **Required**: Non-divisible `prefixIncludesPrefixLength` unit conversion must raise an SDE.
- **Trigger**: `xs:string`, `encoding="UTF-16BE"`, `lengthUnits="characters"`, `prefixIncludesPrefixLength="yes"`, `prefixLengthType="xs:unsignedByte"` emits length `2` instead of `SDE` when unparsing `"AB"`.

### P2-2 — `unparse_bounded_nil_bytes` ignores `encodingErrorPolicy="error"` when encoding `pad_char`
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2611-L2612)
- **DFDL Citation**: §11.1 (`dfdl:encodingErrorPolicy="error"`)
- **Current Behavior**: Encodes `pad_ch_str` via `encode_text_string` without checking `props.encoding_error_policy_error` / `find_unmappable_char`.
- **Required**: Raise an Unparse Error if `pad_ch` is unmappable under dynamic/effective encoding with `encodingErrorPolicy="error"`.
- **Trigger**: Nillable `xs:string` with dynamic encoding `US-ASCII`, `encodingErrorPolicy="error"`, `textStringPadCharacter="é"`, `nilValue="%#r00;"` emits `0x3F` padding instead of erroring.

---

## Domain 2: Parser Core, Points of Uncertainty, Backtracking, Groups, Arrays, Hidden Groups & Layers (§7, §9, §14–§17, §21–§22)

### P0-2 — `dfdl:inputValueCalc` escalates non-fatal `ExpressionError` to fatal `SchemaDefinition`, breaking PoU backtracking
- **Location**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L213-L230)
- **DFDL Citation**: §9.3.1, §17, §23.5.3
- **Current Behavior**: Rewrites any `eval_expr` error where `e.kind != DFDLErrorKind::Parse` (including `ExpressionError` for absent optional paths or OOB array indexing) to fatal `DFDLErrorKind::SchemaDefinition`, aborting enclosing PoUs instead of backtracking. *(Check TDML suites for any explicit IVC SDE expectations before changing `"Schema Definition Error"` propagation.)*
- **Required**: Runtime IVC expression errors (absent node, OOB index, cast/div-by-zero) are Processing Errors and must backtrack.
- **Trigger**: Choice branch 1 has an IVC element `{ ../optSibling + 1 }` when `optSibling` is absent: aborts parse with fatal SDE rather than backtracking to branch 2.

### P0-3 — `dfdl:assert` (`evaluate_asserts`) misclassifies expression evaluation errors for `recoverableError` and `processingError`
- **Location**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L593-L616)
- **DFDL Citation**: §7.3.1, §9.3.1, §23.5.3
- **Current Behavior**: (1) `failureType="recoverableError"` swallows non-fatal evaluation errors (`eval_expr` `Err`) into `validation_errors` and continues (`continue`) instead of raising a Processing Error. (2) `failureType="processingError"` promotes `ExpressionError` containing `"does not exist"` into fatal `SchemaDefinition`. *(Verify against Daffodil assert SDE tests during fix.)*
- **Required**: Only a clean `false` result from a `recoverableError` assert is recoverable; evaluation errors are always Processing Errors, and missing optional paths during runtime evaluation are backtrackable Processing Errors.
- **Trigger**: `<dfdl:assert test="{ 1 idiv 0 eq 0 }" failureType="recoverableError"/>` silently passes; `<dfdl:assert test="{ ../optElem eq 1 }"/>` aborts instead of backtracking when `optElem` is absent.

### P0-4 — Optional zero-length elements with `emptyElementParsePolicy="treatAsEmpty"`, `dfdl:discriminator`, or explicit separator slots are rolled back and deleted
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L418-L439), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L876-L878), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L952-L977)
- **DFDL Citation**: §9.3.3, §9.4.2.2, §13.11, §16.1
- **Current Behavior**: (1) EOF fast path (`L418-L439`) returns `Ok(0)` for `minOccurs == 0` simple elements without evaluating `dfdl:discriminator`, `dfdl:assert`, `setVariable`, `newVariableInstance`, `default`, or `emptyElementParsePolicy="treatAsEmpty"`. (2) `L952-L977` rolls back `builder` and `variable_map` whenever `elem_consumed_zero && count >= min_occurs` without preserving discriminated/known-to-exist elements or `treatAsEmpty` slots.
- **Required**: Discriminated or `treatAsEmpty` zero-length optional simple elements remain in the infoset and retain variable mutations; discriminators/asserts execute at EOF.
- **Trigger**: Separated sequence (`separator=","`, `separatorSuppressionPolicy="never"`) `[a, opt(xs:string, minOccurs="0", emptyElementParsePolicy="treatAsEmpty"), b]` on `"foo,,bar"` deletes `<opt/>` after parsing `""`.

### P0-5 — Required `dfdl:inputValueCalc` and non-represented elements in unordered sequences always fail `minOccurs`
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L289-L392), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L416-L435), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L527-L555)
- **DFDL Citation**: §14.3, §17
- **Current Behavior**: `parse_element_with_separators_inner` returns `Ok(0)` for non-represented/IVC elements (so ordered sequences don't count a separator slot), and `parse_unordered_sequence` stores `0` into `counts[idx]`, failing `parsed_cnt < elem.min_occurs` when `minOccurs >= 1`.
- **Required**: Non-represented/IVC members must satisfy `minOccurs` in unordered sequences using their produced occurrence count.
- **Trigger**: Unordered sequence containing `<xs:element name="calc" type="xs:int" dfdl:inputValueCalc="{ ../a + 1 }"/>` (`minOccurs="1"`) always fails `minOccurs`.

### P0-6 — `dfdl:newVariableInstance` and `dfdl:setVariable` evaluation order violated on Sequence, Choice, and GroupRef
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L920), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L975-L987), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1432-L1444), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2015-L2028)
- **DFDL Citation**: §7.8, §7.9, §9.5.1
- **Current Behavior**: `evaluate_dynamic_bo_enc` (`L920`) and pattern discriminators/asserts (`L975-L982`, `L1432-L1439`, `L2015-L2023`) run **before** `execute_new_variable_instances` and `execute_set_variables`.
- **Required**: On sequences, choices, and groupRefs, `newVariableInstance` runs before property expressions, pattern asserts/discriminators, and `setVariable`; `setVariable` runs before representation property expressions.
- **Trigger**: `<xs:sequence dfdl:encoding="{$enc}">` with `<dfdl:setVariable ref="enc" value="UTF-16BE"/>` reads outer `$enc` first and fails `setVariable` with `"Cannot set variable 'enc' after reading"`.

### P0-7 — Missing required scalar (`minOccurs="1" maxOccurs="1"`) element in unordered sequence is silently accepted when `occursCountKind="parsed"` is inherited
- **Location**: [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L527-L555)
- **DFDL Citation**: §14.3, §16.1
- **Current Behavior**: Exempts any element with `OccursCountKind::Parsed` from the missing `minOccurs` Parse Error even when `elem.min_occurs == 1 && elem.max_occurs == Some(1)` (scalar).
- **Required**: `occursCountKind` does not apply to scalar elements (`minOccurs=1, maxOccurs=1`); a missing scalar in an unordered sequence must raise a Parse Error.
- **Trigger**: Unordered sequence inheriting `occursCountKind="parsed"` with required scalar `req` and array `arr`: input containing only `arr` succeeds with `req` missing.

### P0-8 — Zero-length array occurrence loop guards permit infinite loops for `stopValue`, `%ES;` separators, and nillable `%ES;` unordered arrays
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L978-L990), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L271-L293)
- **DFDL Citation**: §16.1.5, §16.2
- **Current Behavior**: (1) Finite-`maxOccurs` `OccursCountKind::StopValue` arrays bypass forward-progress break guards if an occurrence consumes 0 bits (e.g., 0-char pattern match); (2) `has_next_sep` calls `peek_literal_delimiter("%ES;")`, always returning `true` for `%ES;` separators; (3) `unordered.rs:272` exempts `last_is_nilled` from zero-consumption breaks without a `maxOccursBounds` limit.
- **Required**: Enforce §16.2 forward-progress termination on zero-length speculative occurrences.
- **Trigger**: `occursCountKind="stopValue"` + 0-length pattern, `<xs:sequence dfdl:separator="%ES;">` with nillable `%ES;` unbounded array, or unordered nillable `%ES;` 0-length unbounded array before EOF.

### P1-6 — Separated sequences mishandle empty `<xs:sequence/>` and zero-length nested model groups under `never`, `anyEmpty`, and `trailingEmptyStrict`
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2288), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2398-L2461)
- **DFDL Citation**: §14.1, §14.2.2
- **Current Behavior**: (1) Skips separator matching for `<xs:sequence/>` under `never` (`term_has_representation == false`) while incrementing `represented_members_seen`; (2) unconditionally sets `count_as_represented = true` even when a nested optional group consumes 0 bits under `anyEmpty`; (3) consumes trailing postfix separator on 0-bit nested group under `trailingEmptyStrict`, hiding it from the end-of-sequence strict check (`L1327`).
- **Required**: Empty/zero-bit nested groups must obey `separatorSuppressionPolicy` consistently (`never` consumes slot separator, `anyEmpty` skips empty slot without counting, `trailingEmptyStrict` rejects trailing separators).
- **Trigger**: `anyEmpty` infix sequence `[<sequence><element name="opt" minOccurs="0" initiator="O:"/></sequence>, x(int)]` fails on `"42"` expecting a leading `","`.

### P1-7 — `emptyElementParsePolicy="treatAsAbsent"` bypasses `separatorSuppressionPolicy="trailingEmptyStrict"`
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L895-L940)
- **DFDL Citation**: §14.2.2
- **Current Behavior**: `TreatAsAbsent` runs before the `TrailingEmptyStrict` check (`L928`), rolling back `builder` and executing `break` while leaving the trailing infix separator consumed.
- **Required**: Trailing separators for empty trailing optional elements under `trailingEmptyStrict` must fail with a Parse Error regardless of `emptyElementParsePolicy`.
- **Trigger**: Infix `","` sequence with `trailingEmptyStrict` and `[a, opt(minOccurs="0", emptyElementParsePolicy="treatAsAbsent")]` wrongly accepts `"foo,"`.

### P1-8 — Unbounded and `occursCountKind="parsed"` non-string arrays fail on interior empty occurrences under `separatorSuppressionPolicy="anyEmpty"`
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L1086-L1102)
- **DFDL Citation**: §14.2.2, §16.1
- **Current Behavior**: Skipping interior empty occurrences on failed scalar parse is gated on `OccursCountKind::Implicit && elem.max_occurs.is_some_and(...)`, excluding `maxOccurs="unbounded"` (`max_occurs == None`) and `OccursCountKind::Parsed`.
- **Required**: Skip interior empty separated occurrences under `anyEmpty` for unbounded `implicit` and `parsed` arrays.
- **Trigger**: Infix `","` sequence with `anyEmpty`, `<xs:element name="n" type="xs:int" minOccurs="0" maxOccurs="unbounded"/>` fails on `"1,,2"` with left-over data.

### P1-9 — `execute_set_variables` promotes runtime conversion errors (`"Cannot convert"`) to fatal `SchemaDefinition`
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L655-L662)
- **DFDL Citation**: §7.9, §9.3.1, §23.5.3
- **Current Behavior**: Promotes `Parse` errors matching `"Cannot convert"` in `dfdl:setVariable` expressions to fatal `SchemaDefinition`.
- **Required**: Runtime conversion errors during `dfdl:setVariable` expression evaluation are backtrackable Processing Errors.
- **Trigger**: Branch 1 sets `$n` to `{ xs:int(.) }` after parsing `"abc"`: aborts instead of backtracking to Branch 2.

### P1-10 — Layers (`Transformed` and `InPlace`) leak outer `in_scope_delimiters` and `in_scope_terminators` into the isolated layer stream
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1057-L1076), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1241-L1313), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2123-L2124)
- **DFDL Citation**: §12.3.2, `dfdlx:layer` stream isolation
- **Current Behavior**: Neither `run_sub_engine` (`L2123-L2124`) nor `InPlace` layer execution (`L1271-L1313`) clears outer enclosing delimiters/terminators.
- **Required**: A layer's decoded/bounded byte stream must isolate inner delimited items from outer stream delimiters (matching `explicit`/`prefixed` complex elements).
- **Trigger**: Sequence (`separator=","`) containing a `base64_MIME` or `fixedLength` layer whose inner decoded content `"a,b"` is parsed as a delimited string prematurely stops at `"a"`.

### P1-11 — `occursCountKind="expression"` omits `.with_enclosing_lengths(...)` and its fast-path ignores namespaces and array-step ambiguity
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L120-L185), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L216-L230)
- **DFDL Citation**: §16.1.2, §23.5.2
- **Current Behavior**: Does not attach `.with_enclosing_lengths(&self.enclosing_complex_elements)` when evaluating `occursCount`; its `../a/b` fast-path ignores QName namespaces and silently picks the last occurrence on unindexed array steps.
- **Required**: Full expression context (including enclosing complex lengths) and strict namespace + array-step path rules.
- **Trigger**: `{ dfdl:contentLength(.., 'bytes') idiv 4 }` in `dfdl:occursCount` inside an explicit-length complex parent fails.

### P1-12 — `dfdl:occursIndex()` and IVC `minOccurs`/`maxOccurs` validation miscount by ignoring namespaces and counting hidden elements
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L304-L308), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L368), [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L444-L448), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L105-L109)
- **DFDL Citation**: §14.5, §16, §23.5.2.3
- **Current Behavior**: Calls `builder.count_child_occurrences(&elem.name.local_name)`, counting hidden-group elements and elements with different namespaces sharing the same local name.
- **Required**: Count occurrences matching QName and excluding hidden elements (and in `unordered.rs`, use per-member `counts[idx]`).
- **Trigger**: Hidden group with `<xs:element name="item"/>` before visible array `<xs:element name="item"/>` causes `dfdl:occursIndex()` to start at `2`.

### P1-13 — Nested separated sequence with `trailingEmptyStrict` sharing outer separator falsely fails on outer sequence's trailing separator
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1327-L1336), [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L1138)
- **DFDL Citation**: §14.2.2
- **Current Behavior**: Unconditionally runs `peek_one_or_more_separators_to_group_end(sep)` at inner sequence end, mistaking the enclosing outer sequence's `,` separator (preceding sibling `opt_c`) for a trailing separator of the inner sequence.
- **Required**: `trailingEmptyStrict` only applies to trailing separators belonging to that inner sequence.
- **Trigger**: Outer sequence (`separator=","`) with `[inner_seq(separator=",", trailingEmptyStrict, members=[a, b]), opt_c(minOccurs="0")]` fails on `"1,2,"`.

### P2-3 — Early `?` return on `execute_new_variable_instances` leaks `delim_encoding`, `delim_ignore_case`, and drops `dynamic_overrides`
- **Location**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L57-L97)
- **DFDL Citation**: §7.8, §9.3.1
- **Current Behavior**: Mutates `delim_encoding`/`delim_ignore_case` and takes `dynamic_overrides` before `execute_new_variable_instances?`, skipping restoration if NVI fails inside a PoU.
- **Trigger**: Optional element with `encoding="UTF-16BE"` and failing NVI default expression corrupts enclosing sequence's `delim_encoding`.

### P2-4 — Unordered sequence exits immediately at EOF before attempting required zero-length / `%ES;`-nil / defaulted members
- **Location**: [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L190-L193)
- **DFDL Citation**: §14.3, §9.4.2
- **Current Behavior**: Breaks at `self.reader.is_eof()` before attempting remaining unsatisfied members capable of zero-length / `%ES;`-nil representation.
- **Trigger**: Unordered `[a(init="A:"), b(minOccurs="1", nillable="true", nilValue="%ES;")]` on `"A:1"` fails `minOccurs` on `b` at EOF.

### P2-5 — `is_last_member` ignores trailing non-represented members (`inputValueCalc` / empty groups) in infix-separated sequences
- **Location**: [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2226), [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L2239)
- **DFDL Citation**: §12.3.2, §14.2, §17
- **Current Behavior**: Computes `is_last_member` via raw index `member_idx == seq.members.len() - 1` rather than last represented member, leaving the infix separator active on the last represented scalar when an IVC element follows it.
- **Trigger**: Infix `","` sequence `[a, b(delimited), calc(inputValueCalc="...")]` on `"foo,bar,baz"` stops `b` at `"bar"` and fails with left-over `",baz"`.

### P2-6 — Non-represented / IVC element with `occursCountKind="fixed"` and `maxOccurs="0"` (`minOccurs="0"`) evaluates once instead of zero times
- **Location**: [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L292-L302)
- **DFDL Citation**: §16.1.1
- **Current Behavior**: Computes `OccursCountKind::Fixed => elem.min_occurs.max(1)` without checking `elem.max_occurs == Some(0)`.
- **Trigger**: `minOccurs="0" maxOccurs="0" occursCountKind="fixed" inputValueCalc="{ 1 }"` produces 1 occurrence instead of 0.

### P2-7 — `VariableMap::get_variable` / `get_variable_validated` strip `dfdl:` prefix before lookup
- **Location**: [variables.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L357-L363), [variables.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L690-L694), [variables.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L781-L785)
- **DFDL Citation**: §7.4
- **Current Behavior**: Strips the `dfdl:` prefix and calls `QName::local(local)` before `find_var_index_by_qname`, which refuses to match predefined DFDL variables without `prefix == Some("dfdl")`.
- **Trigger**: `vmap.get_variable("dfdl:encoding")` returns `None` instead of resolving `{http://www.ogf.org/dfdl/dfdl-1.0/}encoding`.

---

## Domain 3: Delimiters, Escape Schemes, Text Strings, Padding/Trimming, Pattern, Nils & HexBinary (§6.3, §12.2–§12.3, §13.2, §13.15–§13.16, §19)

### P0-9 — Escape schemes wrongly applied to non-`xs:string` simple text types on parse and unparse
- **Location**: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L161), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L373), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L826), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L352-L354)
- **DFDL Citation**: §13.2.1 Table 40 (`dfdl:escapeSchemeRef`)
- **Current Behavior**: Both `read_text_payload` and `unparse_text_value_for_type` apply `props.escape_scheme` to all simple text types (`xs:int`, `xs:decimal`, `xs:boolean`, `xs:date`, etc.) instead of restricting it to `xs:string` (unlike `unparser/mod.rs:1487`).
- **Required**: `dfdl:escapeSchemeRef` applies **strictly** to `xs:string`; inherited escape schemes must be ignored on all non-string text types.
- **Trigger**: Default `<dfdl:format escapeSchemeRef="tns:csvQuotes"/>` (`generateEscapeBlock="always"`, quotes `"`): unparsing `<count>42</count>` (`xs:int`) emits `"42"` instead of `42`, and parsing `"42"` strips quotes to `42` instead of failing.

### P1-14 — Unparser does not isolate `active_delimiters` for bounded complex / explicit-choice elements, and escapes/conflict-checks outer delimiters on bounded simple strings
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1068-L1097), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1454-L1540), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2257), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2353-L2359), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L626-L640), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1295-L1296)
- **DFDL Citation**: §12.2, §12.3.2, §13.2.1
- **Current Behavior**: Unparser never clears `active_delimiters` across `explicit`/`prefixed`/`pattern` complex elements or `choiceLengthKind="explicit"`, and checks/escapes outer delimiters on `explicit`/`implicit`/`prefixed`/`pattern` simple strings (parser also runs `validate_escape_delim_conflicts` against outer delimiters in `unescape_bounded_text`).
- **Required**: Isolate enclosing delimiters across fixed/bounded complex and choice boundaries; bounded simple strings (`lengthKind != delimited`) must not escape or conflict with outer delimiters.
- **Trigger**: Sequence (`separator=","`) containing an `explicit` 3-byte `xs:string` with `escapeCharacter="\"` and value `"a,b"` unparses `"a\,b"` (4 bytes -> Unparse Error).

### P1-15 — `generateEscapeBlock="whenNeeded"` wrongly generates an escape block (or fails) when text contains `escapeBlockEnd`
- **Location**: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L180-L188) (`L185`)
- **DFDL Citation**: §13.2.1 Table 41
- **Current Behavior**: Includes `text.contains(block_end)` in `needs_block` under `GenerateEscapeBlock::WhenNeeded`.
- **Required**: `whenNeeded` triggers an escape block only when data begins with `escapeBlockStart`, contains an in-scope delimiter, or contains an `extraEscapedCharacters` char.
- **Trigger**: `escapeBlockStart="["`, `escapeBlockEnd="]"`, no `escapeEscapeCharacter`, `generateEscapeBlock="whenNeeded"`, unparsing `"a]b"` fails instead of emitting `"a]b"`.

### P1-16 — `escapeBlock` parsing fails whenever multi-character `escapeBlockEnd` starts with `escapeEscapeCharacter`
- **Location**: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L501-L550), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1015-L1054), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1220-L1257)
- **DFDL Citation**: §13.2.1
- **Current Behavior**: Rollback after failing to match `escapeBlockEnd` after `escapeEscapeCharacter` only triggers when `eec == be`, not when multi-char `be.starts_with(eec)`, causing closing `"]]"` to consume the first `]` as `eec` and leave `"]"` unclosed.
- **Required**: Unescaped multi-char `escapeBlockEnd` starting with `eec` must close the escape block cleanly.
- **Trigger**: `escapeBlockStart="[["`, `escapeBlockEnd="]]"`, `escapeEscapeCharacter="]"` fails to parse `"[[hello]]"` with `Unclosed escape block`.

### P1-17 — Delimited `escapeBlock` parsing silently accepts trailing non-pad characters after `escapeBlockEnd`
- **Location**: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L552-L562), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1055-L1066)
- **DFDL Citation**: §13.2.1
- **Current Behavior**: After consuming `escapeBlockEnd` + trailing pad chars, delimited loops immediately `break` without verifying EOF or an active delimiter follows.
- **Required**: Non-pad trailing text after `escapeBlockEnd` before delimiter/EOF is a Parse Error (as already enforced in `unescape_bounded_text`).
- **Trigger**: Input `'"abc"def'` in delimited escape-block string returns `"abc"` and leaks `"def"` into the next field instead of failing.

### P1-18 — `escapeKind="escapeCharacter"` + `textTrimKind="padChar"` trims pad characters AFTER unescaping, destroying escaped pad characters
- **Location**: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L596-L732), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1077-L1135), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L1293-L1355), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L38-L52)
- **DFDL Citation**: §13.2, §13.2.1
- **Current Behavior**: Escape removal strips `escapeCharacter` first and returns `already_trimmed = false`, so `parse_scalar.rs` subsequently strips unescaped trailing/leading pad chars.
- **Required**: Trim pad characters before unescaping so escaped pad chars are preserved.
- **Trigger**: `textTrimKind="padChar"`, `textStringPadCharacter="*"`, `textStringJustification="left"`, `escapeCharacter="\"`: `"ab\**"` returns `"ab"` instead of `"ab*"`.

### P1-19 — Binary `nilKind="literalValue"` matches prefix bytes on `delimited`/`endOfParent`, and mismatches parse/unparse padding on fixed binary nils
- **Location**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1066-L1079), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1184-L1196), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2606-L2628)
- **DFDL Citation**: §13.15
- **Current Behavior**: Binary `EndOfParent` / `Delimited` nillable fields leave `bounded_bits_opt = None`, matching `nilValue` as a prefix without checking delimiter/EOF boundary; fixed binary unparsing pads short `nilValue` with `fillByte` while parsing rejects it (`consumed != b`).
- **Required**: `literalValue` nil must span the full element content region up to delimiter/parent-end/explicit length consistently across parse and unparse.
- **Trigger**: Binary `xs:hexBinary`, `lengthKind="delimited"`, `separator=","`, `nilKind="literalValue"`, `nilValue="%#rFF;"` matches `[0xFF, 0xAA, b',']` as `nil` leaving `0xAA` unconsumed.

### P1-20 — Unparsing `nilKind="literalValue"` truncates overlong `nilValue` under `truncateSpecifiedLengthString="yes"` and pads complex nils with string padChar
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2402-L2422), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2498-L2499), [element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L528-L558), [element/text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L634-L663)
- **DFDL Citation**: §13.4.2, §13.15
- **Current Behavior**: `unparse_nil_payload` routes both strings and complex nils through `write_padded_text` with `DfdlValue::String("")`, allowing `truncateSpecifiedLengthString` to clip overlong `nilValue`s and applying string padding to complex nils.
- **Required**: `nilValue` exceeding element length must raise an Unparse Error; complex nil unused bits must use `fillByte`.
- **Trigger**: `xs:string` (`length="4"`, `truncateSpecifiedLengthString="yes"`, `nilValue="NULLVALUE"`) emits `"NULL"` instead of an Unparse Error.

### P1-21 — `xs:hexBinary` with `lengthKind="endOfParent"` divides remaining bits by `encoding` char width when `lengthUnits="characters"` is inherited
- **Location**: [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L873-L884), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L802-L813), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L872-L907)
- **DFDL Citation**: §12.3.6, §13.16
- **Current Behavior**: Evaluates `EndOfParent` using `lengthUnits` + `eff_encoding_char_width_bits` (`avail_bits / char_bits`), then interprets that count as bytes.
- **Required**: `dfdl:lengthUnits` does not apply to `lengthKind="endOfParent"`; `xs:hexBinary` consumes all remaining parent bits/bytes.
- **Trigger**: `<dfdl:format encoding="UTF-16BE" lengthUnits="characters"/>`, 8-byte parent, child `xs:hexBinary` (`lengthKind="endOfParent"`) reads only 4 bytes instead of 8.

### P1-22 — `is_empty_element_content_unparse` misapplies `emptyValueDelimiterPolicy` for `generateEscapeBlock="always"` empty strings and defaulted `ElementState::Empty`
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2748-L2795) (`L2779`, `L2781`)
- **DFDL Citation**: §9.2.2, §12.3.1, §13.2.1
- **Current Behavior**: Treats `String("")` under `generateEscapeBlock="always"` and defaulted non-string `ElementState::Empty` items as zero-bit empty representations, omitting required initiators/terminators.
- **Required**: Both emit non-zero wire content and require full delimiters regardless of `emptyValueDelimiterPolicy`.
- **Trigger**: `xs:string` (`initiator="["`, `terminator="]"`, `emptyValueDelimiterPolicy="none"`, `generateEscapeBlock="always"` quotes `"`) unparses `""` as `""` instead of `[""]`.

### P1-23 — Complex element dynamic `terminator` expression re-parses evaluated literal as `{expr}` syntax
- **Location**: [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L1904-L1909), [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L174-L191)
- **DFDL Citation**: §6.3, §12.2
- **Current Behavior**: Calls `validate_dfdl_property_entities` (which re-runs `PropertySyntax::parse`) instead of `validate_dfdl_property_entities_evaluated`.
- **Required**: Evaluated delimiter results are string literal lists, never expression syntax.
- **Trigger**: Complex element with `terminator="{ ../delim }"` where `../delim == "{"` aborts with unterminated-expression SDE.

### P2-8 — `implicit_string_length` falls back to `dfdl:length` under `lengthKind="implicit"` and silently treats missing `xs:maxLength`/`xs:length` as delimited
- **Location**: [properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L789-L795), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L887-L891), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L234), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L451-L460)
- **DFDL Citation**: §12.3.3
- **Current Behavior**: Reads `self.length` fallback or falls through to delimited scan instead of requiring `xs:maxLength`/`xs:length` facet (SDE).
- **Trigger**: `<dfdl:format length="4"/>` + `xs:string` (`lengthKind="implicit"`, no facets) reads 4 bytes instead of SDE.

### P2-9 — Dynamic delimiter and escape-character expressions drop `in_scope_namespaces` during parser evaluation
- **Location**: [delimiters/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs#L79), [delimiters/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs#L171-L173), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L860), [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L306)
- **DFDL Citation**: §12.2, §13.2.1, §23.1
- **Current Behavior**: Passes `None` for `namespaces` and does not fall back to `current_props.in_scope_namespaces`, failing QName-prefixed variables/paths.
- **Trigger**: `<xs:sequence dfdl:separator="{ $tns:sep }">` fails prefix resolution for `$tns:sep`.

### P2-10 — Entity validation accepts standalone `%WSP*;` in `separator` (hanging `peek_*_separators_to_group_end`) and accepts `%ES;` combined with other characters
- **Location**: [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L245-L254), [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L1092-L1164)
- **DFDL Citation**: §6.3.1.2 Table 2, §14.2 Table 49
- **Current Behavior**: `dfdl:separator="%WSP*;"` + `trailingEmptyStrict` hangs infinitely (`consumed == 0` in `while !is_eof()`); `foo%ES;bar` passes entity validation.
- **Trigger**: `<xs:sequence dfdl:separator="%WSP*;" dfdl:separatorSuppressionPolicy="trailingEmptyStrict">` on `"abc"` hangs.

### P2-11 — `match_literal_delimiter` and ASCII stop-table scanning fail on any streaming `ByteSource` returning `None` from `peek_slice`
- **Location**: [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L699-L726), [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L734-L778), [delim_scan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs#L29-L69)
- **DFDL Citation**: §12.2
- **Current Behavior**: Fast paths return `Err` / `false` instead of falling back to buffered/streaming byte reads when `peek_bytes` returns `None`.
- **Trigger**: Streaming `ByteSource` without `peek_slice` override fails delimiter detection.

### P2-12 — `lengthKind="pattern"` on simple binary elements lacks SDE enforcement of `ISO-8859-1` / text representation
- **Location**: [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L631-L646), [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L754-L769), [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L727-L783)
- **DFDL Citation**: §12.3.5 / DFDL-12-088R
- **Current Behavior**: Simple binary `xs:int` or `UTF-8` `xs:hexBinary` with `lengthKind="pattern"` compiles without SDE and decodes binary bytes through UTF-8 (`0xFF -> U+FFFD`).
- **Trigger**: `xs:hexBinary` with `encoding="UTF-8"` and `lengthPattern="[\x00-\xFF]{2}"` on `[0xFF, 0xFE]` succeeds with empty bytes instead of SDE.

### P2-13 — `nilKind="logicalValue"` unparse silently emits raw text fallback when `nilValue` is invalid or on complex elements
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2447-L2468)
- **DFDL Citation**: §13.15
- **Current Behavior**: Falls through to `write_padded_text(decoded, ...)` instead of raising an SDE/Unparse Error.
- **Trigger**: `xs:int`, `representation="binary"`, `nilKind="logicalValue"`, `nilValue="BAD"` emits ASCII `"BAD"` instead of erroring.

---

## Domain 4: Text Numbers, Zoned Decimals, Rounding & Booleans (§13.5, §13.6, §13.10, §13.14)

### P0-10 — Redundant pad-character trimming *after* affix/sign stripping corrupts parsed numbers and accepts invalid interior padding
- **Location**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L447-L453), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L822-L828), [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L973-L982), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L161-L167)
- **DFDL Citation**: §13.2.1, §13.6.3
- **Current Behavior**: Trims pad characters a second time from `body_str` *after* pattern prefixes, suffixes, and signs are stripped (while `parse_scalar.rs:161-167` gates parse-time pad char selection on `textPadKind == PadChar`).
- **Required**: Outer padding must be trimmed strictly before pattern affix/sign resolution; interior `*x` padding belongs exclusively to pattern tokens.
- **Trigger**: `xs:int`, `length="9"`, `textPadKind="padChar"`, `textTrimKind="padChar"`, `textNumberJustification="left"`, `textNumberPadCharacter="0"`, `textNumberPattern="000'USD'"`. Unparsing `100` emits `"100USD000"`; parsing back strips outer zeros -> `"100USD"` -> strips `"USD"` -> strips trailing `"00"` from `"100"` -> corrupts `100` to `1`.

### P0-11 — Synthetic default `textStandardDecimalSeparator="."` hijacks `textStandardGroupingSeparator="."` when decimal separator is omitted
- **Location**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L84-L91), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L485-L496), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L870-L881), [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L1022-L1027), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L459-L465)
- **DFDL Citation**: §13.6.1
- **Current Behavior**: Synthesizes `dec_sep = "."` when omitted and `textStandardGroupingSeparator="."` is set, then splits on `decimal_sep` before stripping grouping separators.
- **Required**: When `textNumberPattern` contains no decimal point or `@`, `'.'` must be parsed solely as grouping separator.
- **Trigger**: `textNumberPattern="#,##0"`, `textStandardGroupingSeparator="."` on `"1.234"` fails `xs:int` and silently corrupts `xs:decimal` `1234` into `1.234`.

### P1-24 — ICU `*0` pad escape in `textNumberPattern` fails to parse zero (`"0000"`) and corrupts trailing zeros (`"1000"`)
- **Location**: [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L624-L681) (`strip_pattern_affixes_and_pad`)
- **DFDL Citation**: §13.6.1
- **Current Behavior**: Unconditionally strips all matching leading/trailing pad characters via `trim_start_matches(ch)` / `trim_end_matches(ch)` without preserving required pattern digits.
- **Trigger**: `xs:int`, `textNumberPattern="*0###0"` fails on `"0000"`; `textNumberPattern="###0*0"` corrupts `"1000"` into `1`.

### P1-25 — Significant-digit `@` patterns fail to parse integer values formatted with zero fractions (`"1.00"`)
- **Location**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L498-L502), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L169-L178), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L243-L318), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1063-L1087)
- **DFDL Citation**: §13.6.1
- **Current Behavior**: Allows `.00` on integers only if `pat_body.contains('.')`, rejecting `@`-formatted integers (`"1.00"` under `"@@@"`).
- **Trigger**: `xs:int` with `textNumberPattern="@@@"` unparses `1` -> `"1.00"` and fails to parse `"1.00"` back.

### P1-26 — Lax float/double parsing hardcodes `ignore_case = true` for `NaN`/`Infinity` and allows affixes/signs on `NaN`
- **Location**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L356-L364), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L712-L717)
- **DFDL Citation**: §13.6.1 (`textStandardNaNRep`, `textStandardInfinityRep`, `ignoreCase`)
- **Current Behavior**: Hardcodes `true` for `ignore_case` in lax float parsing and strips signs/affixes before `NaN` detection.
- **Trigger**: `ignoreCase="no"`, `textNumberCheckPolicy="lax"`, `textStandardNaNRep="N/A"` wrongly accepts `"n/a"` and `"-N/A"`.

### P1-27 — Zoned `validate_zoned_pattern_tokens` rejects valid `#` optional digit placeholders
- **Location**: [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L161-L174)
- **DFDL Citation**: §13.6.1.2
- **Current Behavior**: Rejects `'#'` in `core`, even though `#` is explicitly permitted by §13.6.1.2 and already inspected at lines `210, 404, 408`.
- **Trigger**: `textNumberRep="zoned"`, `textNumberPattern="###0+"` fails compilation/runtime with SDE.

### P1-28 — EBCDIC zoned decimal decoder omits valid alternate positive zone nibble `0xA` (`0xA0..=0xA9`)
- **Location**: [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L14-L69)
- **DFDL Citation**: §13.6.4
- **Current Behavior**: Handles EBCDIC nibbles `0xF`, `0xC`, `0xD`, `0xE`, `0xB`, omitting positive alternate `0xA`.
- **Trigger**: IBM037 zoned bytes `[0xF1, 0xF2, 0xA3]` (`"12t"` = `+123`) fail with `Invalid zoned digit: t`.

### P1-29 — `textOutputMinLength` uses `lengthUnits` instead of characters for `lengthKind` `delimited`/`pattern`/`endOfParent`
- **Location**: [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L386), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L399-L449), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L866-L890)
- **DFDL Citation**: §13.2.1, §13.6.3
- **Current Behavior**: Measures `textOutputMinLength` in bytes/bits when `lengthUnits="bytes"|"bits"`, appending odd stray fill bytes to UTF-16 output.
- **Trigger**: `xs:int`, `lengthKind="delimited"`, `lengthUnits="bytes"`, `encoding="UTF-16BE"`, `textOutputMinLength="5"`, value `42` emits malformed 5 bytes instead of 10-byte `"00042"`.

### P1-30 — `textStandardNaNRep` and `textStandardInfinityRep` are double-decoded for DFDL character entities on unparse
- **Location**: [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L203-L233), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L760-L767)
- **DFDL Citation**: §6.3.1, §13.6.1
- **Current Behavior**: Decoded during property resolution and decoded a second time in `unparse_text_value_for_type`.
- **Trigger**: `textStandardNaNRep="%%SP;"` parses `"%SP;"` as `NaN` but unparses `" "` (space).

### P1-31 — Strict parsing rejects negative-subpattern whitespace affixes when positive subpattern has no whitespace
- **Location**: [pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L333-L343)
- **DFDL Citation**: §13.6.1
- **Current Behavior**: Rejects whitespace whenever `!affix_has_whitespace(pos_pre, pos_suf)` before inspecting `second_part_opt`.
- **Trigger**: `textNumberPattern="0000; -0000"` (`strict`, `textTrimKind="none"`) unparses `-42` -> `" -0042"`, which fails to parse back.

### P2-14 — Unsigned integer parsing rejects quoted literal `'-'` positive prefixes via raw `val_str.trim().starts_with('-')`
- **Location**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L665-L680)
- **DFDL Citation**: §13.6.1
- **Trigger**: `xs:unsignedInt`, `textNumberPattern="'-'000"` unparses `42` -> `"-042"` and fails to parse back.

### P2-15 — Non-base-10 strict integer parsing trims arbitrary whitespace whenever `textTrimKind != none`
- **Location**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L199-L206), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L262-L269), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L909-L915)
- **DFDL Citation**: §13.6.1, §13.2.1
- **Trigger**: `textStandardBase="16"`, `textNumberCheckPolicy="strict"`, `textTrimKind="padChar"`, `textNumberPadCharacter="0"` accepts `"  FF"` instead of failing.

### P2-16 — `*x` pad escape format width counts virtual `V`/`P` chars; `pattern_has_unquoted_char` misses `*`-escaped `'E'`; `V`/`P` checks `.` before affix stripping
- **Location**: [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L673-L688), [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1598-L1602), [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L932)
- **DFDL Citation**: §13.6.1
- **Trigger**: `*0####V00` pads `12.34` to 7 chars (`"0001234"`) instead of 6 (`"001234"`); `*E#,##0` enables scientific exponent; `'USD.'000V00` rejects `"USD.12345"`.

### P2-17 — `textStandardDecimalSeparator` rejects valid whitespace-separated lists of single characters
- **Location**: [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L76-L91), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs#L259-L264), [number_text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_text.rs#L427-L465)
- **DFDL Citation**: §13.6.1
- **Trigger**: `textStandardDecimalSeparator=". ,"` fails with SDE `"Length of string must be exactly 1 character"`.

---

## Domain 5: Binary Numbers, Packed/BCD/IBM4690, IEEE/IBM390 Floats & Calendars (§13.7–§13.9, §13.11–§13.13)

### P0-12 — `binaryNumberRep="bcd"` silently parses empty (0-byte) input as `0`
- **Location**: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L159-L218), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L588-L624)
- **DFDL Citation**: §13.7.1.4, §12.3.7.2
- **Current Behavior**: `read_nibble_bytes` returns `Ok(vec![])` for 0-byte `lengthUnits="bytes"` and empty `lengthKind="delimited"`, and `BinaryNumberRep::Bcd` never checks `bytes.is_empty()` (`norm` defaults to `"0"`), returning `0`.
- **Required**: BCD requires at least one nibble; empty BCD content must raise a Parse Error.
- **Trigger**: Delimited BCD element (`terminator=";"`) on input `";"` returns `0` instead of a Parse Error.

### P0-13 — Signed binary integer unparse range check allows unsigned sign-bit overflow whenever `dfdl:outputValueCalc` is present
- **Location**: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L72-L79), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L221-L226)
- **DFDL Citation**: §13.7.1, §17
- **Current Behavior**: Sets `allow_unsigned_ovc = props.output_value_calc_prop.is_some()`, widening signed max to `2^bits - 1` so positive overflow values serialize with the sign bit set. *(Verify existing TDML OVC bit-pack tests before tightening.)*
- **Required**: Signed two's complement range `[-2^(bits-1), 2^(bits-1)-1]` must hold regardless of `outputValueCalc`.
- **Trigger**: 4-bit signed `xs:int` with `outputValueCalc="{ 10 }"` silently writes `0b1010` (`-6` on re-parse).

### P1-32 — 4-bit (1-nibble, zero-digit) `packed` numbers and `packed` calendars are accepted as `0` / `00:00:00`
- **Location**: [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L160-L188), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1250-L1258), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1322-L1380), [calendar/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/binary.rs#L107-L113), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1368-L1399)
- **DFDL Citation**: §13.7.1.2, §13.13
- **Current Behavior**: 4-bit packed prepends `0x00` pad byte to `0xC`, parsing `0` / `00:00:00`, and unparser allows 4-bit `0` -> `0xC`.
- **Required**: Packed decimal requires at least 1 digit nibble + 1 sign nibble (>= 8 bits).
- **Trigger**: `binaryNumberRep="packed"`, `length="4"`, `lengthUnits="bits"` parses `0xC` as `0`.

### P1-33 — Unparsing negative-year (BCE) dates via `binaryCalendarRep="bcd"|"packed"|"ibm4690Packed"` silently strips `'-'`
- **Location**: [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1005-L1011)
- **DFDL Citation**: §13.13
- **Current Behavior**: `collect_binary_calendar_digits` filters `if b.is_ascii_digit()`, silently turning `"-0044"` into `"0044"`.
- **Required**: Reject non-digit formatted output with an Unparse Error.
- **Trigger**: Unparsing `Date("-0044-03-15")` as BCD silently writes AD `0044-03-15`.

### P1-34 — Implicit `xs:dateTime` accepts a timezone between the date and `'T'` even in `strict` mode
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1921-L1973)
- **DFDL Citation**: §13.11
- **Trigger**: `calendarPatternKind="implicit"`, `calendarCheckPolicy="strict"`, `"2024-01-01ZT12:00:00"` succeeds instead of raising Parse Error.

### P1-35 — ICU calendar pattern symbols `Q`/`q` (quarter) and `A` (milliseconds in day) are treated as literals
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L594-L1050), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L438-L1033)
- **DFDL Citation**: §13.11 Table 42
- **Trigger**: `calendarPattern="A"` formats `"01:00:00"` as `"A"` instead of `"3600000"`; `calendarPattern="yyyy-'Q'Q"` formats `2024-08-15` as `"2024-QQ"` instead of `"2024-Q3"`.

### P1-36 — `calendarCheckPolicy="strict"` misses `k=0` validation, `w`/`W`/`F` validation when `d` is present, `M` vs `w` check, and year `0` with Era `G`
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L645-L673), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L867-L872), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1054-L1057), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1112), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1162-L1165), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1301-L1316)
- **DFDL Citation**: §13.11 Table 42
- **Trigger**: Under `strict`, `"00:30:00"` passes `kk:mm:ss`; `"2024-01-01 W99"` passes `yyyy-MM-dd 'W'ww`; `"BC 0000-01-01"` returns `0001-01-01`.

### P1-37 — `consume_calendar_tz_prefix` greedily swallows adjacent numeric/colon fields after timezone symbols
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1539-L1578)
- **DFDL Citation**: §13.11
- **Trigger**: `calendarPattern="XXyyyyMMdd"` on `"+053020240115"` or `"XXX:yyyy-MM-dd"` on `"+05:30:2024-01-15"` swallows the date digits into the TZ token and fails.

### P1-38 — Timezone offset parsers accept malformed double-signed offsets (`++5:00`, `-+5`, `+05:+0`), and implicit strict mode accepts non-XSD offsets
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1356-L1404), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1620-L1647), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L74-L123)
- **DFDL Citation**: §13.11
- **Trigger**: `"2024-01-15++5:00"` and implicit `strict` `"12:00:00z"` / `"12:00:00+0530"` succeed instead of failing.

### P1-39 — Parse/unparse asymmetry for negative proleptic years with `'y'`, and `'Y'` overwriting `'y'` when both appear
- **Location**: [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L445-L463), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L715-L754)
- **DFDL Citation**: §13.11
- **Trigger**: Negative year formatted with `yyyy-MM-dd` (`"-2012-01-01"`) fails parse (sign only accepted for `'u'`); `"2024-12-30 W2025-01"` overwrites `2024` with `2025`.

### P1-40 — `parse_calendar_from_text_with_opts` unconditionally trims whitespace before `textCalendarPadCharacter` trimming
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1702-L1723)
- **DFDL Citation**: §13.2.1, §13.12
- **Trigger**: `textTrimKind="padChar"`, `textCalendarPadCharacter="*"`, `calendarCheckPolicy="strict"` accepts `"  **2024-01-15  "` instead of rejecting outer spaces.

### P2-18 — Fractional seconds `'S'` truncated to 3 digits on parse, and `parse_xs_date_time_wall_ms` accepts `24:00:00.0005`
- **Location**: [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L176-L188), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L223-L224), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1008-L1017)
- **DFDL Citation**: §13.11
- **Trigger**: `"12:34:56.000456"` with `HH:mm:ss.SSSSSS` drops `.000456` completely; `"2020-01-01T24:00:00.0005Z"` passes `24:00:00` zero-fraction check.

### P2-19 — `decode_ibm390_f32` overflows finite IBM390 short floats (`> f32::MAX`) to `±Infinity` instead of Parse Error
- **Location**: [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L702-L716), [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L749-L751), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L771-L777)
- **DFDL Citation**: §13.8
- **Trigger**: `binaryFloatRep="ibm390Hex"`, `xs:float`, `[0x7F, 0xFF, 0xFF, 0xFF]` parses as `INF` (which then fails unparse).

### P2-20 — Runtime/prefixed invalid lengths for `float`, `double`, `boolean`, and binary calendars return `SchemaDefinition` instead of `Parse`/`Unparse` Error
- **Location**: [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L480-L492), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L695-L703), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L758-L787), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L1179-L1187), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L409-L417), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L483-L512), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1056-L1072), [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1193-L1201)
- **DFDL Citation**: §12.3.7.2, §13.8–§13.9, §13.13
- **Trigger**: `xs:float` with dynamic `length="{ ../len }"` (`../len = 2`) aborts PoUs with fatal `SchemaDefinition`.

### P2-21 — Calendar timezone table gaps, `VV` ignoring infoset TZ offset, `Z`/`X` strict count checks, and hardcoded `calendarCenturyStart`
- **Location**: [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L43-L69), [calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs#L918-L926), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L745-L751), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1459), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1484-L1490)
- **DFDL Citation**: §13.11
- **Trigger**: `Europe/Zurich` fails lookup; `VV` ignores infoset offset mismatch; `Z`/`ZZZ`/`z` strict widths unchecked; `calendarCenturyStart` uses hardcoded `1900+cs..2000+cs-1`.

---

## Domain 6: Unparser Core, Suspensions, Groups/Separators, OVC/IVC & Expression Runtime (§7.7, §14–§18, §20, §23)

### P0-14 — `measure_element_content_core` truncates measured bytes by `start_bit_offset / 8` despite `BitWriter::with_bit_offset` starting with an empty sink
- **Location**: [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1414-L1419), [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1540-L1545), [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1622-L1662), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1098-L1112), [bitstream.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L651-L666)
- **DFDL Citation**: §23.5.3.1 (`dfdl:contentLength`, `dfdl:valueLength`)
- **Current Behavior**: `BitWriter::with_bit_offset(VecByteSink::new(), ..., start_bit_offset)` starts with an empty sink (no `start_bit_offset / 8` leading zero bytes), yet `validation.rs:1543-1544` slices `all_bytes.get(start_bit_offset / 8..)` — dropping the element's own encoded bytes and returning `0` whenever `start_bit_offset / 8 >= all_bytes.len()`.
- **Required**: Decode all encoded payload bytes (skipping only sub-byte `start_bit_offset % 8` padding bits).
- **Trigger**: `header` (6 UTF-8 bytes -> bit 48), `body` (`"éé"`, 4 UTF-8 bytes), `after` with `outputValueCalc="{ dfdl:contentLength(../body, 'characters') }"`: returns `0` instead of `2`.

### P0-15 — Forward `dfdl:contentLength` / `dfdl:valueLength` silently falls back to bit `0`, and `unparsed_start_bits` is not merged back from sub-unparsers
- **Location**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1038-L1048), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2711), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3586), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3767), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4043), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L956), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2268)
- **DFDL Citation**: §20.1, §23.5.3.1
- **Current Behavior**: Forward `contentLength`/`valueLength` queries default `start_bit_off` to `0` (`unwrap_or(0)`) instead of suspending when alignment depends on the target's actual bit offset, and sub-unparsers never propagate `sub.unparsed_start_bits` back into `self.unparsed_start_bits`.
- **Trigger**: 4-bit OVC `len` (`{ dfdl:contentLength(../payload, 'bits') }`) before complex `payload` containing an 8-bit-aligned byte (`4` pad + `8` data = `12` bits) measures `8` bits instead of `12`.

### P1-41 — Non-represented sequences, choices, and group refs emit spurious separators in separated sequences on unparse
- **Location**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L18-L36), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1423-L1431), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1676-L1774)
- **DFDL Citation**: §14.2.2
- **Current Behavior**: `is_non_repr_ivc` applies `!term_has_representation` only to `TermKind::Element(_)`, so statement-carrier empty sequences or IVC-only nested groups emit separators (`1,,2`).
- **Trigger**: Infix `","` sequence `[a, <sequence><setVariable ref="v" value="1"/></sequence>, b]` unparses `"1,,2"` while parser parses `"1,2"`.

### P1-42 — `dfdl:valueLength(elem, 'characters')` on variable-width text non-string simple elements includes padding (returns `contentLength`)
- **Location**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L906-L934), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L1056-L1139), [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L1496-L1499)
- **DFDL Citation**: §23.5.3.1
- **Current Behavior**: Routes non-string UTF-8 elements (`xs:int`, `xs:decimal`, `xs:boolean`, etc.) into `measure_element_content_chars_ex`, whose underlying `unparse_simple_payload` always applies padding regardless of `include_element_unused`.
- **Trigger**: UTF-8 `xs:int`, `length="6"`, `textPadKind="padChar"`, value `42`: `dfdl:valueLength(../n, 'characters')` returns `6` instead of `2`.

### P1-43 — Speculative tail capture after a suspended OVC with `dfdl:setVariable` poisons variable state for downstream readers and skips replay on variable updates
- **Location**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3440-L3456), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3584), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3651), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4031-L4095), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4180-L4189), [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs#L209-L251)
- **DFDL Citation**: §7.7, §20
- **Current Behavior**: Speculative tail reads `$v`'s stale default (`Defined -> Read`), propagates `Read` back to `self.active_variable_map` causing `execute_set_variables_after_ovc` to fail with SDE, and fixed-width OVC updates skip tail replay (`any_width_mismatch` ignores `seg0_var_updates`).
- **Trigger**: Fixed-width `a` (`outputValueCalc="{ ../c }"`, `setVariable ref="v" value="{ . }"`) followed by `b` (`outputValueCalc="{ $v }"`) and `c = 42` (`$v` default `10`) fails with SDE.

### P1-44 — `eval_ovc_for_path` evaluates `dfdl:outputValueCalc` during parsing, resolves terms by local name, and skips target-type coercion
- **Location**: [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L864-L900), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1211), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1295), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1307), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1333)
- **DFDL Citation**: §17.2, §23.2
- **Current Behavior**: Missing `!ctx.is_parsing` guard, resolves via `find_term_by_name(clean_seg)` instead of `find_term_by_path(norm)`, and returns uncoerced values.
- **Trigger**: During parse, an empty/absent `/root/a/x` returns `/root/b/x`'s `outputValueCalc` value.

### P1-45 — `fn:not(path)` breaks forward OVC suspension, masks `Nil` Processing Errors, and silently accepts query-style multi-element paths
- **Location**: [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L345-L399)
- **DFDL Citation**: §20, §23.2, §23.5.2
- **Current Behavior**: Empty matches return `ebv = false` (`fn:not` -> `true`) instead of suspending on forward OVC; `Nil` returns `ebv = false` instead of PE; multi-element paths return `false` instead of SDE.
- **Trigger**: `{ if (fn:not(../val)) then 0 else 1 }` where `val` is a forward OVC `5` prematurely returns `0` without suspending.

### P1-46 — `dfdl:emptyValueDelimiterPolicy` is ignored on `dfdl:outputValueCalc` elements
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1590-L1614), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2763-L2765)
- **DFDL Citation**: §12.2, §17.2
- **Current Behavior**: Emits `initiator` before evaluating OVC and returns `Ok(false)` from `is_empty_element_content_unparse` whenever `output_value_calc_prop.is_some()`.
- **Trigger**: `xs:string`, `initiator="["`, `terminator="]"`, `emptyValueDelimiterPolicy="none"`, `outputValueCalc="{ '' }"` unparses `"[]"` instead of `""`.

### P1-47 — Static expression type errors use non-fatal `DFDLErrorKind::TypeError`, downgrading SDEs into backtrackable PEs / Unparse Errors
- **Location**: [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L107), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L152), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1112), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1182), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1205), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1263), [error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs#L140-L146), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1661)
- **DFDL Citation**: §2.3, §23.3
- **Current Behavior**: `DFDLError::is_fatal()` does not treat `TypeError` as fatal, letting `<dfdl:discriminator test="{ 'abc' eq 1 }"/>` backtrack instead of raising SDE.

### P1-48 — XPath 2.0 `xs:float` vs `xs:decimal` comparison promotion, scientific-notation `xs:decimal(double)`, and unary `-xs:decimal('+5.5')`
- **Location**: [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L140-L148), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1174-L1179), [operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L1254-L1260), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1309-L1311), [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L420-L435)
- **DFDL Citation**: §23.3, §23.5.1, XPath 2.0 §B.1
- **Current Behavior**: `float eq decimal` promotes `float` to `f64` instead of `decimal` to `f32` (`xs:float(0.1) eq 0.1` -> `false`); `xs:decimal(xs:double(1e6))` emits `"1.0E6"` breaking `ExactDecimal::parse`; unary `-` on `Decimal("+5.5")` emits invalid `Decimal("-+5.5")`.

### P1-49 — Expression grammar rejects valid XPath spacing before `(` and reserves element names `true`, `false`, and `not`
- **Location**: [dfdl_expression.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest#L9-L38)
- **DFDL Citation**: §18.5.1, §23.2, XPath 2.0 §A.1
- **Current Behavior**: Rejects `if ($c) then(1) else(2)` / `$a eq(1)` and matches bare `true`, `false`, `not` as keywords instead of `child::true` / `child::false` / `child::not` element paths.
- **Trigger**: `{ ./true + 1 }` / `{ true + 1 }` or `{ if ($c) then(1) else(2) }` fails parse/evaluates wrong AST.

### P1-50 — Required hidden nillable element without `useNilForDefault="yes"` silently defaults to `Nil`
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L585-L591), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1606-L1609)
- **DFDL Citation**: §14.5, §9.4.2.2
- **Current Behavior**: Uses `(use_nil_for_default() || eff_default.is_none())` for hidden elements, emitting nil even with `useNilForDefault="no"`.
- **Trigger**: Required hidden element with `nillable="true"`, `useNilForDefault="no"`, no default/OVC silently emits nil instead of erroring.

### P1-51 — Partial `dfdl:outputValueCalc` array in an ordered sequence (`0 < present < minOccurs`) aborts with Unparse Error instead of synthesizing remaining occurrences
- **Location**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1819-L1824), [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2195-L2208)
- **DFDL Citation**: §16, §17.2
- **Current Behavior**: Checks `eff_def.is_none() && !can_use_nil_default && !can_def_complex` without `!has_ovc`, failing whenever `0 < present < minOccurs`.
- **Trigger**: `minOccurs="3" maxOccurs="3" outputValueCalc="{ dfdl:occursIndex() }"` with 1 `<a>` present aborts instead of emitting `1, 2, 3`.

### P1-52 — `occursCountKind="parsed"` direct Choice branch caps occurrences at `maxOccurs`, causing fatal Unparse Error
- **Location**: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L561-L569), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2360-L2370)
- **DFDL Citation**: §15, §16.1.4
- **Current Behavior**: Applies `find_child_elements_range_capped(..., el.max_occurs)` directly inside Choice branch unparsing, leaving remaining items unconsumed (`Unconsumed infoset element`).
- **Trigger**: `<xs:choice><xs:element name="x" minOccurs="1" maxOccurs="2" occursCountKind="parsed"/></xs:choice>` with 3 `<x>` items fails unparse.

### P1-53 — Suspended required empty simple OVC element with `separatorPosition="postfix"` wrongly suppresses its postfix separator
- **Location**: [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L4161-L4176)
- **DFDL Citation**: §14.2.3
- **Current Behavior**: `suppress_seg0_leading_postfix` suppresses the postfix separator whenever `*ovc_bits == 0` under `anyEmpty` / `trailingEmpty` / `trailingEmptyStrict` even when `is_required == true`.
- **Trigger**: Required `a` (`minOccurs="1"`, `outputValueCalc="{ ../b }"`, `b = ""`) in `postfix`, `separator=","`, `anyEmpty` drops `","`.

### P2-22 — `fn:count(arr[5]/child)` throws `Path index out of range` instead of returning `0`
- **Location**: [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L365-L392), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L329)
- **DFDL Citation**: §23.2, §23.5.2
- **Current Behavior**: Suppresses out-of-bounds predicates only on the final step (`is_last_step`), erroring on non-final step predicates in `fn:count`/`fn:exists`/`fn:empty`.

### P2-23 — Simple and nil prefixed unparse sub-engines do not roll back side-effect state on error/suspension
- **Location**: [unparser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs#L60-L82), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2029-L2050)
- **DFDL Citation**: §12.3.5, §20
- **Current Behavior**: Copies `active_variable_map` and `ovc_values` without checkpoint/rollback snapshots on sub-engine errors/suspensions (unlike complex prefixed elements at `unparser/mod.rs:2261-2293`).

### P2-24 — Shadowed XML namespace prefix lookup returns outermost binding instead of innermost binding
- **Location**: [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L155), [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L174), [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L286), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L671), [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L763)
- **DFDL Citation**: §23.2, XML Namespaces 1.0 §6.1
- **Current Behavior**: Uses `.iter().find(...)` instead of `.iter().rev().find(...)` across `in_scope_namespaces`.

### P2-25 — Built-in function edge-case violations (`fn:substring`, `xs:boolean`, `dfdl:testBit`/`dfdl:setBits`, `fn:matches`)
- **Location**: [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L906-L915), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1167-L1173), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1869-L1879), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L2410), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L2442-L2456)
- **DFDL Citation**: §18.5.5, §23.5.1–§23.5.3, XSD §3.2.2.1
- **Current Behavior**: `fn:substring` silently defaults invalid non-numeric `$start`/`$len`; `xs:boolean(" true ")` fails without XSD whitespace collapse; `testBit`/`setBits` reject `xs:integer`/`xs:nonNegativeInteger` (`DfdlValue::Decimal`) args; `fn:matches` performs literal `contains` rather than SDE / regex matching.

---

## Recommended Remediation Plan (Waves PU12–PU17)

| Wave | Domain | Findings Included | Mandatory Verification Gates |
| :--- | :--- | :--- | :--- |
| **PU12** | IO, Encodings & Framing | `P0-1`, `P1-1..P1-5`, `P2-1..P2-2` | `cargo check --no-default-features`, `clippy -D warnings`, workspace unit tests, `dfdl-tests --release` (`0` failures) |
| **PU13** | Parser Core, PoUs, Groups & Layers | `P0-2..P0-8`, `P1-6..P1-13`, `P2-3..P2-7` | Same 4 gates + verify TDML assert/IVC SDE cases (`P0-2`, `P0-3`) |
| **PU14** | Delimiters, Escapes, Text, Nils & HexBinary | `P0-9`, `P1-14..P1-23`, `P2-8..P2-13` | Same 4 gates + delimit/escape/nil roundtrip tests |
| **PU15** | Text Numbers, Zoned, Rounding & Booleans | `P0-10..P0-11`, `P1-24..P1-31`, `P2-14..P2-17` | Same 4 gates + ICU pattern / EBCDIC zoned / `textOutputMinLength` tests |
| **PU16** | Binary Numbers & Calendars | `P0-12..P0-13`, `P1-32..P1-40`, `P2-18..P2-21` | Same 4 gates + verify `P0-13` against TDML binary OVC tests |
| **PU17** | Unparser, Suspensions & Expressions | `P0-14..P0-15`, `P1-41..P1-53`, `P2-22..P2-25` | Same 4 gates + `contentLength`/`valueLength`, variable suspension & XPath tests |
