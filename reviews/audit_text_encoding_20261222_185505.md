# DFDL 1.0 Text Encoding Audit — `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-core` / `dfdl-encodings`

- **Timestamp**: `2026-12-22 18:55:05 +0100` (`20261222_185505`)
- **Workspace**: `/Users/jean-baptiste/AI-DFDL`
- **Scope**: Read-only DFDL 1.0 (§11, §12.1.2, §12.1.3, §12.3, §13.2, §13.9, §13.15, §15.1.2, §18.5.3) audit of text encoding usage across `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-core`, and `dfdl-encodings` (plus the 1-line simplification in `crates/dfdl-unparser/src/element/text/padding.rs`).

---

## 1. Summary

| Crate | High | Medium | Low | Total |
|---|---:|---:|---:|---:|
| `dfdl-parser` | 3 | 3 | 2 | **8** |
| `dfdl-unparser` | 4 | 4 | 1 | **9** |
| `dfdl-validator` | 1 | 2 | 0 | **3** |
| `dfdl-core` & `dfdl-encodings` | 1 | 4 | 1 | **6** |
| **Total** | **9** | **13** | **4** | **26** |

Also applied the requested simplification in [padding.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/text/padding.rs#L341-L342) to use `eff_encoding.is_variable_width_with_utf16(utf16_width == Utf16Width::Variable)`.

---

## 2. `dfdl-parser` Findings

1. **[High] Direct-arena standalone `TextString` silently skips all `textTrimKind="padChar"` trimming (and bypasses pad-byte eligibility)**
   - Locations: [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/arena.rs#L1603-L1639), [arena_eligibility.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/arena_eligibility.rs#L712-L718)
   - Root cause: HIR lowering converts `TextTrimKind::PadChar` into `Head`/`Tail`/`Both`/`None` before storing `PhysicalCodecPlan::TextString.trim_kind`, so `trim_kind == TextTrimKind::PadChar` is always `false`. Standalone fixed-length ASCII strings return untrimmed padded values, and non-ASCII raw-byte pads (e.g. `%#r80;`) bypass the eligibility gate.
   - DFDL 1.0: §13.2.

2. **[High] `Ucs2Be` / `Ucs2Le` misclassified as 1-byte code units in `read_text_payload`**
   - Location: [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/read_payload.rs#L385-L417) (propagating to [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/escape.rs#L1581-L1593))
   - Root cause: `enc.is_utf16()` excludes `Ucs2Be`/`Ucs2Le`, yielding `unit_bytes = 1` / `unit_bits = 8` instead of `enc.code_unit_bytes().unwrap_or(1)` (`2` / `16`). Delimited plain and escaped scans advance 1 byte at a time, allowing false mid-character delimiter/escape matches at odd offsets.
   - DFDL 1.0: §11, §12.3.2.

3. **[High] `read_one_char_on` omits `Ucs2Be` / `Ucs2Le`, breaking `%WSP*;` / `%WSP+;` / `%WSP;` and `dfdl:ignoreCase="yes"` in UCS-2**
   - Location: [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/delimiters/scanning.rs#L427-L505)
   - Root cause: UCS-2 falls into the single-byte `_ =>` arm, reading 1 byte and decoding it to `U+FFFD`.
   - DFDL 1.0: §6.3.1, §11, §12.2.

4. **[Medium] `read_one_char_on` single-byte arm uses lossy `decode_text_bytes` instead of `decode_text_bytes_strict`**
   - Location: [scanning.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/delimiters/scanning.rs#L495-L503)
   - Root cause: Invalid `Ascii` (`0x80..=0xFF`) and `Cp1252` (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) bytes return `Ok("\u{FFFD}")` instead of `None` + rollback.
   - DFDL 1.0: §11.2, §12.3.2.

5. **[Medium] Pattern length, pattern asserts/discriminators, and nil decoding ignore `dfdl:utf16Width="fixed"`**
   - Locations: [length.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/length.rs#L493), [asserts.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/asserts.rs#L350), [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil.rs#L1447)
   - Root cause: Calls non-`utf16_width`-aware decode functions, replacing `utf16Width="fixed"` lone surrogates with `U+FFFD` instead of preserving them via PUA.
   - DFDL 1.0: §11.2.

6. **[Medium] `read_byte_delimited_escaped` ignores `utf16Width="variable"` in `EscapeCharacter` and steps fixed `unit_bytes` in `EscapeBlock`**
   - Location: [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/escape.rs#L1587-L1593), [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/escape.rs#L1780-L1790)
   - Root cause: Steps by `unit_bytes` instead of `read_one_delimited_char_unit`, splitting UTF-8 multi-byte scalars and variable UTF-16 surrogate pairs.
   - DFDL 1.0: §11, §13.2.1.

7. **[Low] `read_nil_text_delimited` steps by fixed `code_unit_bytes` instead of variable-width character units**
   - Location: [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil.rs#L888-L925)
   - DFDL 1.0: §12.3.2, §13.15.

8. **[Low / Latent] `parse_binary_string` ignores `encodingErrorPolicy`, sub-byte `required_bit_order`, and multi-byte/sub-byte `LengthUnits`**
   - Location: [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/binary.rs#L1945-L2037)
   - Note: Unreachable from normal HIR lowering (forces `xs:string` to `Representation::Text`).
   - DFDL 1.0: §11.2, §11.3, §12.3.2.

---

## 3. `dfdl-unparser` Findings

1. **[High] Direct-arena `TextString` / `FixedAsciiString` fails on valid `textPadKind="none"` under-length strings, `textStringJustification="none"`, and `textTrimKind="head"`**
   - Locations: [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs#L1979-L2030) (also `379-403`, `2154-2163`, `2241-2253`, `2306-2314`)
   - Root cause: Zero-fallback direct-arena path rejects valid under-length `textPadKind="none"` strings instead of writing `fillByte` octets in `ElementUnused`, rejects `textStringJustification="none"` under `textPadKind="padChar"`, and ignores `textTrimKind="head"` pad placement.
   - DFDL 1.0: §12.1.3, §13.2.1.

2. **[High] Direct-arena path skips 8-bit Mandatory Text Alignment before static ASCII initiators on binary/complex elements and bypasses `fillByte` validation**
   - Locations: [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs#L1798-L1810), [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/arena.rs#L1341-L1348)
   - Root cause: `arena_align_writer(8, ...)` only runs for `PhysicalCodecPlan::TextString`, not binary/complex elements with static ASCII initiators; `fill_byte_defined` / `fill_byte_unmappable` are never checked.
   - DFDL 1.0: §12.1.2, §12.1.3.

3. **[High] `dfdl:valueLength` truncation check mismeasures sub-byte encodings under `lengthUnits="bytes"`**
   - Location: [measure.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/measure.rs#L968-L971)
   - Root cause: Calls `encode_text_string(&esc_s, eff_enc_ref).len()`, which emits 1 unpacked byte per sub-byte character instead of packed `bits / 8`.
   - DFDL 1.0: §11.4, §12.3.2, §18.5.3.

4. **[High] `dfdl:contentLength` / `dfdl:valueLength` in `'characters'` overcounts partial trailing bits and omits fixed 4-byte UTF-32 handling**
   - Locations: [measure.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/measure.rs#L1208), [measure.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/measure.rs#L1407-L1425)
   - Root cause: Uses `measured.div_ceil(8)` (fabricating an extra byte on partial bits) and omits `eff_enc.is_utf32()` (`bytes.len() / 4`), causing trailing unused bytes to decode as `U+FFFD`.
   - DFDL 1.0: §11.2, §18.5.3.

5. **[Medium] `count_payload_length_units` misclassifies `Ucs2Be` / `Ucs2Le`**
   - Location: [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/lib.rs#L2883-L2905)
   - Root cause: Checks `eff_enc.is_utf16()` (excluding `Ucs2Be`/`Ucs2Le`), causing odd trailing bytes to overcount as `U+FFFD` or fall back to `aligned.len()`.
   - DFDL 1.0: §11.1, §12.3.4.

6. **[Medium] `unparse_bounded_nil_bytes` assumes fixed `encoding_unit_bits` bytes/char for variable-width encodings under `lengthUnits="characters"` / `textOutputMinLength`**
   - Location: [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/nil.rs#L448), [nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/nil.rs#L532-L629)
   - Root cause: Does not reject variable-width `textPadKind="none"`, miscomputes target byte width for multi-byte UTF-8 nil/pad chars, and line 448 omits `encode_text_string_with_utf16_width`.
   - DFDL 1.0: §12.3.2, §13.2.1, §13.15.

7. **[Medium] Text prefix with `lengthUnits="characters"` and `textPadKind="none"` does not reject variable-width encodings**
   - Locations: [prefix_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/prefix_payload.rs#L85-L104), [prefix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/prefix.rs#L310-L315)
   - Root cause: Silently fills variable-width prefix numbers instead of raising an Unparse Error; `measure_prefix_text_wire_len` counts each remaining fill byte as 1 character for UTF-16/UTF-32.
   - DFDL 1.0: §12.3.4, §13.2.1.

8. **[Medium] Dynamic `dfdl:encoding` allows 1-bit-aligned `Packed8Bit*` encodings and eagerly rejects unmappable inherited `fillByte`**
   - Location: [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/lib.rs#L1361-L1408)
   - Root cause: `is_sub_byte()` returns `false` for `Packed8Bit*` (where `code_unit_bytes().is_none()`); `find_unmappable_char` fails eagerly even when no fill byte is emitted.
   - DFDL 1.0: §11.1, §11.4, §12.1.3.

9. **[Low] `truncate_encoded_whole_chars` bypasses `encode_text_string_with_utf16_width`**
   - Location: [encoding_helpers.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/text/encoding_helpers.rs#L493) (also `507`)
   - DFDL 1.0: §11.2.

---

## 4. `dfdl-validator` Findings

1. **[High] `PortableValidator` does not enforce 8-bit Mandatory Text Alignment for `WireKind::AsciiString` (nor byte alignment for `WireKind::HexBinary`), truncating `abs_start / 8`**
   - Locations: [plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs#L760-L788), [plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs#L1311-L1365), [engine.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/engine.rs#L963-L975), [engine.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/engine.rs#L1013-L1025)
   - Root cause: Under `alignmentKind="manual"` with `alignment="1"` `alignmentUnits="bits"`, `abs_start % 8 != 0` slips past capability/plan checks and silently validates the wrong byte range via `abs_start / 8`.
   - DFDL 1.0: §12.1.1, §12.1.2.

2. **[Medium] Accepts `choiceDispatchKey` targeting an `AsciiString` slot, then always fails at runtime with `NoMatchingChoiceBranch`**
   - Locations: [capability.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/capability.rs#L1487-L1518), [plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs#L995-L1035), [engine.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/engine.rs#L647-L656), [state.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state.rs#L404-L417)
   - Root cause: Stores `CompactScalar::ByteRange`, while `read_dispatch_int_key` only handles `Unsigned`/`Signed` and returns `Ok(None)`.
   - DFDL 1.0: §15.1.2.

3. **[Medium] Capability vs. compiler mismatch for `AsciiString` with `encodingErrorPolicy="replace"` and `fixed`/`enumeration` facets**
   - Locations: [capability.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/capability.rs#L1333-L1370) vs [plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs#L1349-L1359)
   - Root cause: `analyze_capability` returns `Supported`, then `ValidatorPlan::compile_subtree` rejects it.

---

## 5. `dfdl-core` & `dfdl-encodings` Findings

1. **[High / Known Tradeoff] UTF-16 `utf16Width="fixed"` PUA remapping (`U+E800..=U+EFFF`) collides with legitimate BMP PUA characters**
   - Locations: [utf16.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/utf16.rs#L223-L285), [utf16.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/utf16.rs#L346-L375), [encoding_impl.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/encoding_impl.rs#L334-L345)
   - Root cause: Lone surrogates mapped to `U+E800..=U+EFFF` (`AUD-F10`) collide with valid `U+E800..=U+EFFF` scalars, which `encode_utf16_with_width` unconditionally rewrites to raw surrogate bytes `0xD800..=0xDFFF`. `EncodingKind::encode_into` diverges by not inverting PUA.
   - DFDL 1.0: §11, §11.2.

2. **[Medium] `decode_utf16_with_offsets_and_width(..., utf16_variable = false)` collapses surrogate pairs into 1 character / 1 offset**
   - Location: [utf16.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/utf16.rs#L289-L343)
   - DFDL 1.0: §11 (`utf16Width="fixed"`).

3. **[Medium] `encoding_error_to_dfdl` maps `EncodingError::UnmappableChar` to `DFDLErrorKind::Parse` instead of `DFDLErrorKind::Unparse`**
   - Location: [encoding.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding.rs#L80-L85)
   - DFDL 1.0: §7.1, §11.2.

4. **[Medium] `validate_and_decode_text_boolean_reps` ignores `utf16Width="fixed"` under `lengthUnits="characters"`**
   - Location: [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L1278-L1284)
   - Root cause: Uses `tok.chars().count()` instead of UTF-16 code units for supplementary scalars.
   - DFDL 1.0: §11, §13.9.

5. **[Medium] Conflicting `utf16Width` defaults across base `dfdl-encodings` APIs**
   - Locations: [encoding_impl.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/encoding_impl.rs#L38-L43), [utf16.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/utf16.rs#L215-L217), [kind.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-encodings/src/kind.rs#L942-L945)
   - Root cause: Non-`_with_utf16_width` decode/malformed/peek wrappers default to `utf16Width="variable"`, while `is_variable_width()` and DFDL 1.0 §11 default to `"fixed"`.

6. **[Low] `dfdl-core::encoding` omits `Ucs2Encoding` from top-level re-exports**
   - Location: [encoding.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding.rs#L29-L48)

---

## 6. Confirmed-Good Areas

- **Unsignaled `"UTF-16"` / `"UTF-32"` / `"UCS-2"` / `"UCS-4"` name resolution**: Resolves strictly to big-endian independent of `dfdl:byteOrder` per GFD-R-P.240 §11; BOMs are never auto-stripped; bare `"EBCDIC"` is rejected; `ISO-8859-1` and `CP1252` remain distinct.
- **Primary text decoding (`dfdl-parser`)**: `trim_and_decode_text_bytes` and `read_sub_byte_text_payload` consistently enforce `encodingErrorPolicy`, `utf16Width="fixed"`, raw-byte pad checks, and byte-boundary `required_bit_order` switching/restoration.
- **Dynamic override scoping (`dfdl-parser` & `dfdl-unparser`)**: Properly saved/restored across elements, statements, and errors.
- **Non-ASCII / variable-width / sub-byte gating (`dfdl-validator`)**: `PortableBinaryValidator` strictly restricts `TextString` to static `Ascii` whole-byte fixed-length fields and never elides `NonAsciiChar` checks in `can_skip`.
- **UCS-2 surrogate rejection, UTF-32 validation, and `mandatory_alignment_bits()`**: Accurate across `dfdl-encodings`.
- **Sub-byte unparsing & delimiter emission (`dfdl-unparser`)**: Properly handles `encodingErrorPolicy`, `required_bit_order`, `%#rXX;`, and `%ES;`/`%WSP*;` MTA suppression.
- **Complex element `lengthUnits="characters"` guards & OVC `has_value_independent_bit_width`**: Correctly use `is_variable_width_with_utf16`.
