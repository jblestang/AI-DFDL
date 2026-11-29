# Multi-Domain Review: DFDL 1.0 Section 11–17 & Section 13 Property Category Reorganization

- **Date:** 2026-11-29 19:47:33 +01:00
- **Scope:**
  - `crates/dfdl-core/src/expr/properties/keys.rs`
  - `crates/dfdl-core/src/expr/properties/mod.rs`
  - `crates/dfdl-core/src/expr/properties/resolution/` (`mod.rs`, `framing.rs`, `length.rs`, `text.rs`, `string.rs`, `number_text.rs`, `number_binary.rs`, `boolean.rs`, `calendar.rs`, `nil.rs`, `groups.rs`, `calc.rs`, `extensions.rs`, removing monolithic `resolution.rs`)
  - `crates/dfdl-core/src/schema/ir.rs`

---

## 1. Reorganization Summary

Reorganized all DFDL property keys, IR enums/structs, `ResolvedProperties` fields, and property resolution logic into canonical OGF DFDL 1.0 Specification sections without adding or removing any property or altering resolution semantics:

1. **§11 Properties Common to Both Content and Framing:** `byteOrder`, `bitOrder`, `encoding`, `utf16Width`, `encodingErrorPolicy`, `outputNewLine`, `ignoreCase` (`resolution/framing.rs`).
2. **§12.1–§12.2 Framing & Delimiter Properties:** `alignment`, `alignmentUnits`, `alignmentKind`, `leadingSkip`, `trailingSkip`, `fillByte`, `initiator`, `terminator`, `documentFinalTerminatorCanBeMissing`, `emptyValueDelimiterPolicy`, `emptyElementParsePolicy` (`resolution/framing.rs`).
3. **§12.3 Length Calculation Properties:** `lengthKind`, `length`, `lengthUnits`, `lengthPattern`, `prefixLengthType`, `prefixIncludesPrefixLength` (`resolution/length.rs`).
4. **§13.1 Properties Common to All Simple Types:** `representation` (`resolution/framing.rs`).
5. **§13.2–§13.3 Properties Common to Text Representation, Escape Scheme (§13.2.1) & Bidi (§13.3):** `textPadKind`, `textTrimKind`, `textOutputMinLength`, `escapeScheme*`, `textBidi` check (`resolution/text.rs`).
6. **§13.4 Properties Specific to String:** `textStringJustification`, `textStringPadCharacter`, `truncateSpecifiedLengthString` (`resolution/string.rs`).
7. **§13.5–§13.6 Properties Specific to Number (Common & Text Representation):** `decimalSigned`, `textNumberRep`, `textNumberPattern`, `textNumberCheckPolicy`, `textNumberJustification`, `textNumberPadCharacter`, `textNumberBase` / `textStandardBase`, `textStandardDecimalSeparator`, `textStandardGroupingSeparator`, `textStandardExponentRep`, `textStandardInfinityRep`, `textStandardNaNRep`, `textStandardZeroRep`, `textNumberRounding`, `textNumberRoundingMode`, `textNumberRoundingIncrement`, `textZonedSignStyle` (`resolution/number_text.rs`).
8. **§13.7–§13.8 Properties Specific to Number & Float/Double with Binary Representation:** `binaryNumberRep`, `binaryDecimalVirtualPoint`, `binaryPackedSignCodes`, `binaryFloatRep` (`resolution/number_binary.rs`).
9. **§13.9–§13.10 Properties Specific to Boolean (Text & Binary Representation):** `textBooleanTrueRep`, `textBooleanFalseRep`, `textBooleanJustification`, `textBooleanPadCharacter`, `binaryBooleanTrueRep`, `binaryBooleanFalseRep` (`resolution/boolean.rs`).
10. **§13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation):** `calendarPatternKind`, `calendarPattern`, `calendarCheckPolicy`, `calendarTimeZone`, `calendarObserveDST`, `calendarFirstDayOfWeek`, `calendarDaysInFirstWeek`, `calendarCenturyStart`, `calendarLanguage`, `textCalendarJustification`, `textCalendarPadCharacter`, `binaryCalendarRep`, `binaryCalendarEpoch` (`resolution/calendar.rs`).
11. **§13.15–§13.16 Properties for Nillable Elements:** `nilKind`, `nilValue`, `nilValueDelimiterPolicy`, `useNilForDefault` (`resolution/nil.rs`).
12. **§14 Sequence Groups, §15 Choice Groups & §16 Arrays and Optional Elements:** `sequenceKind`, `separator`, `separatorPosition`, `separatorSuppressionPolicy`, `initiatedContent`, `hiddenGroupRef`, `is_hidden`, `floating`, `choiceLengthKind`, `choiceLength`, `choiceDispatchKey`, `choiceBranchKey`, `choiceBranchKeyRanges`, `occursCountKind`, `occursCount`, `minOccurs`, `maxOccurs` (`resolution/groups.rs`).
13. **§17 Calculated Value Properties & §7 Assertions / Discriminators / Variables:** `inputValueCalc`, `outputValueCalc`, `asserts`, `discriminator*`, `setVariables`, `newVariableInstances` (`resolution/calc.rs`).
14. **Extensions (`dfdlx:`, `daf:`) & XSD Facets:** `parseUnparsePolicy`, `facets`, `repType`, `repValues`, `repValueRanges`, `layer*`, `suppressSchemaDefinitionWarnings`, `checkConstraints`, `stringAsXml`, `in_scope_namespaces`, `enumeration` (`resolution/extensions.rs`).

---

## 2. Multi-Domain Review Remarks

- **Strict No-Add / No-Remove Parity:** Verified `PropertyKey` contains the exact 100 variants and `ResolvedProperties` keeps all 129 flat public fields unchanged (zero downstream caller breakage).
- **DFDL 1.0 Specification Alignment:** Section numbers and subsections (`§13.1`–`§13.16`) match OGF DFDL 1.0 / ISO/IEC 23415, distinguishing shared vs text-only vs binary-only property groups (notably `§13.8 Float/Double Binary`, `§13.9 Boolean Text`, `§13.10 Boolean Binary`, `§13.11–§13.13 Calendar`).
- **Rust / `#![no_std]` / Safety:** Zero `unwrap`/`expect`/`panic`/unchecked indexing introduced (`RUSTFLAGS="-D warnings"` clean across `--workspace --all-targets` and `-p dfdl-core --no-default-features`; zero clippy warnings in all modified/new property files).

---

## 3. Verification Metrics

- `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets`: passed (0 warnings).
- `RUSTFLAGS="-D warnings" cargo check -p dfdl-core --no-default-features`: passed (0 warnings).
- `cargo clippy -p dfdl-core --no-deps --lib`: 0 warnings across `properties/*` and `schema/ir.rs`.
- `RUSTFLAGS="-D warnings" cargo test -p dfdl-core -p dfdl-schema -p dfdl-regex -p dfdl-jit -p dfdl-xml -p dfdl-dump -p dfdl-benchmark`: all passed (`dfdl-core`: 305 + 4 doc-tests, `dfdl-schema`: 124, `dfdl-regex`: 15, `dfdl-jit`: 9 + 3, `dfdl-xml`: 9, `dfdl-dump`: 9, `dfdl-benchmark`: 16).
- `cargo test -p dfdl-tests -- test_property test_ock_implicit_24 test_dfdlschema_gif test_dfdlschema_syslog test_dfdlschema_jpeg test_dfdlschema_mil_std_2045`: 5 passed, 0 failed.
- `graft build`: indexed 182 files (3487 nodes, 4489 edges).
