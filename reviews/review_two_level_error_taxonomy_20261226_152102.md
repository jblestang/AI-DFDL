# Review: Two-Level Error Taxonomy (`DFDLErrorSubtype` + `is_runtime_sde`) & Structured TDML Error Matching

**Date:** 2026-12-26T15:21:02+01:00
**Branch:** `feature/Linear_Bytecode_IR`
**Scope:** `dfdl-types`, `dfdl-core`, `dfdl-io`, `dfdl-infoset`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-schema`, `dfdl-parser`, `dfdl-unparser`, `dfdl-tests`, `dfdl-fallback-conformance`

---

## 1. Summary of Changes

Implemented Option B (Flat Level-1 `DFDLErrorKind` + Grouped Level-2 `DFDLErrorSubtype` + `is_runtime_sde: bool`) to eliminate brittle substring matching against AI-DFDL's own diagnostic prose in `crates/dfdl-tests/src/tdml/error_match.rs` without churning ~3,935 existing `DFDLErrorKind` call sites:

1. **Level-2 Taxonomy (`crates/dfdl-types/src/error.rs`, re-exported from `dfdl-types` and `dfdl-core`)**:
   - Added 4 compact, fieldless, `#[non_exhaustive]`, `#[repr(u8)]`, `Copy` enums:
     - `SdeKind` (21 variants including `MissingRequiredProperty`, `InvalidPropertyValue`, `EmptyOrWhitespaceProperty`, `IncompatiblePropertyForType`, `InvalidRegex`, `InvalidNumberPattern`, `InvalidCalendarPattern`, `InvalidZonedProperty`, `InvalidEntity`, `InvalidLengthFacetRestriction`, `CircularDefineFormat`, `CircularReference`, `UndefinedVariable`, `ExpressionSyntax`, `UnsupportedExpression`, `PastRootNavigation`, `UnboundPrefix`, `TypeMismatch`, `NonDfdlSchema`, `AmbiguousChoice`, `Other`)
     - `ProcessingKind` (23 variants shared between `Parse` and `Unparse` per DFDL 1.0 §3.2, including `InsufficientData`, `DelimiterMismatch`, `SeparatorMismatch`, `AssertionFailed`, `MinOccursNotMet`, `UnorderedSequenceDuplicateScalar`, `ConversionFailed`, `ValueOutOfRange`, `IntegerDivByZero`, `InvalidPackedNibble`, `BcdNegativeValue`, `InvalidZonedData`, `InvalidNumberFormat`, `InvalidCalendarData`, `InvalidBooleanLexical`, `MissingNode`, `NodeHasNoValue`, `NotSimpleValue`, `ArrayIndexOutOfRange`, `NotByteAligned`, `FnError`, `TwoByteSwapOddLength`, `Other`)
     - `ValidationKind` (9 variants)
     - `LimitKind` (9 variants including `YearOutOfRange`, `PestCallLimit`, `TunableLimit`)
   - Added `DFDLErrorSubtype` wrapper (`size_of::<DFDLErrorSubtype>() == 2`, `Option<DFDLErrorSubtype>` verified `<= 4` bytes).
   - Added `pub subtype: Option<DFDLErrorSubtype>` and `pub is_runtime_sde: bool` on `DFDLError`.
   - Added `DFDLErrorCode::to_subtype()`, auto-populating `subtype` in `with_code()` (only when `None`) and `ProcessingKind::InsufficientData` in `with_shortage_bits()` (only when `None`).
   - Added typed constructors (`sde`, `sde_static`, `runtime_sde`, `runtime_sde_static`, `parse`, `parse_static`, `unparse`, `unparse_static`, `validation`, `validation_static`, `limit`, `limit_static`), builders (`with_subtype`, `with_*_kind`, `with_runtime_sde`), accessors (`subtype()`, `*_kind()`, `is_runtime_sde()`), and semantic classifiers (`is_sde()`, `is_parse_error()`, `is_unparse_error()`, `is_processing_error()`).
   - Preserved `subtype` and `is_runtime_sde` in `wrap_message` and `with_kind_and_message`.
   - Mapped `dfdl_xml::XmlError` variants in `From<XmlError>`.

2. **Structured TDML Error Matching (`crates/dfdl-tests/src/tdml/error_match.rs`)**:
   - **Tiers 0–3**: Retained unchanged for TDML wildcards and literal/normalized payload substrings (element/property names, `%...;` entities, custom assertion message bodies).
   - **Tier 4**: Replaced `err_lower.contains("assert") || err_lower.contains("checkconstraints")` with `ProcessingKind::AssertionFailed | ValidationKind::CheckConstraints | DFDLErrorKind::Validation`.
   - **Tier 5**: Replaced string-grepping `is_schema_def_kind` / `is_parse_kind` / `is_unparse_kind` with `err.is_sde()` / `err.is_parse_error()` / `err.is_unparse_error()`, and replaced `err_lower.contains("fn:error")` for `FOER0000` with `err.processing_kind() == Some(ProcessingKind::FnError)`.
   - **Tier 6**: Replaced all 17 two-sided prose bridges with `matches_daffodil_phrase_by_subtype(err, &exp_lower)`, which inspects **only** `(err.kind, err.subtype)` and `exp_lower`. Zero `err_lower.contains(...)` checks remain in Tiers 4–6.
   - Added negative regression tests proving untyped errors containing bridge keywords (`"length"`, `"year"`, `"fn:error"`, etc.) no longer match Tiers 4–6, and verified `is_runtime_sde` + `ExpressionError` subtype classification.

3. **Producer & Wrapper Fixes Across Core Crates**:
   - Tagged producer sites across `dfdl-core`, `dfdl-infoset`, `dfdl-io`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-schema`, `dfdl-parser`, and `dfdl-unparser`.
   - Fixed 5 real subtype/metadata-dropping wrappers (`DFDLError::new` → `e.wrap_message` / `e.with_kind_and_message`):
     - `crates/dfdl-parser/src/element/occurrence/ivc.rs` (also sets `.with_runtime_sde()`)
     - `crates/dfdl-parser/src/element/mod.rs:1815` (`Failed to populate`)
     - `crates/dfdl-parser/src/lib.rs` (`preserve_fatal_or_parse`, `format_variable_stmt_error`)
     - `crates/dfdl-schema/src/compiler/lower/element/mod.rs:188,296` (`on element '...'`)
     - `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs:923,932` (`on element '...'`)

---

## 2. Real DFDL 1.0 Conformance Bugs Uncovered & Fixed

Removing Tier 5's `err_lower.contains("path")` heuristic immediately exposed genuine DFDL 1.0 §3.2 / §23.5.3 classification bugs where `MissingNode` (`ExpressionError`) was NOT being promoted to a Runtime SDE (and therefore could backtrack at Points of Uncertainty or report the wrong error class):

1. `crates/dfdl-parser/src/element/mod.rs` — `dfdl:occursCount` expression (`occursCountSDENotPE1` in `discriminator.tdml`)
2. `crates/dfdl-parser/src/element/checks/length.rs` — dynamic `dfdl:length` expression (`length_to_nonexistent_is_sde` in `dfdl-fallback-conformance/tdml/04_paths.tdml`)
3. `crates/dfdl-parser/src/text/parse_scalar.rs` — dynamic `textStandardDecimalSeparator`, `textStandardGroupingSeparator`, `textStandardExponentRep` (`TextNumberProps.tdml`)
4. `crates/dfdl-parser/src/element/checks/mod.rs` — dynamic `textBooleanTrueRep`, `textBooleanFalseRep`, `textStandardExponentRep`, `calendarLanguage`, `calendarTimeZone`, and `byteOrder`/`encoding` AST evaluations in `evaluate_dynamic_overrides`

All now promote `DFDLErrorCode::MissingNode` to `DFDLErrorKind::SchemaDefinition` with `is_runtime_sde = true` via `with_kind_and_message` (preserving the original `subtype`/`code` and diagnostic wording).

---

## 3. Domain Review Remarks

### DFDL 1.0 §3.2 Conformance
- **Strength**: `ProcessingKind` is shared between `Parse` and `Unparse`, mirroring GFD.240 §3.2 cleanly, and `is_runtime_sde` cleanly distinguishes compile-time SDE from Runtime SDE without doubling `SdeKind`.
- **Strength**: `SdeKind::InvalidZonedProperty` matches `textNumberPattern` SDE wording in `error_match.rs` since zoned pattern errors are specializations of `InvalidNumberPattern`.
- **Follow-up (Low)**: `ExpressionError` still exists as a Level-1 `DFDLErrorKind` for backward compatibility, though all expression sites inspected now carry a Level-2 `Sde(_)` or `Processing(_)` subtype. Future Option-C migration can retire `DFDLErrorKind::ExpressionError` once external/test callers are updated.

### Rust / `#![no_std]` / Memory Layout
- **Strength**: All 4 sub-enums are `#[repr(u8)]`, `#[non_exhaustive]`, `Copy`, and zero-allocation; `size_of::<DFDLErrorSubtype>() == 2`. All `new_static` constructors remain `const fn`.
- **Strength**: Zero `unsafe`, zero panics, zero clippy warnings under `-D warnings` (including workspace denies).
- **Follow-up (Low)**: A few minor uncategorized wrapper sites remain in `crates/dfdl-parser/src/delimiters/scanning.rs` and `crates/dfdl-parser/src/groups/choice.rs` that still call `DFDLError::new(DFDLErrorKind::Parse, ...)`. Convert them to `wrap_message` incrementally if downstream callers need exact subtype preservation across delimiter/choice aggregation.
- **Follow-up (Low)**: `crates/dfdl-parser/src/element/checks/asserts.rs:802` (`is_dot_pattern` `RecoverableError` validation push) should also receive `.with_validation_kind(ValidationKind::CheckConstraints)` for parity with lines 861 and 1439.
- **Follow-up (Low)**: `crates/dfdl-parser/src/text/parse_scalar.rs` and `crates/dfdl-parser/src/element/checks/mod.rs` repeat the `MissingNode -> Runtime SDE` `.map_err(...)` closure inline; consider extracting a small `promote_missing_node_to_rsde(e: DFDLError) -> DFDLError` helper during the next cleanup pass.

### TDML Harness Soundness
- **Strength**: `error_match.rs` no longer matches AI-DFDL's message prose in Tiers 4–6. Improving diagnostic wording in core crates can no longer silently break or falsely satisfy Tier 4–6 TDML checks.
- **Strength**: Tier 0a/0b continue to reject `ImplementationLimit` and `InternalInvariant`.

---

## 4. Verification Matrix

| Check | Result |
|---|---|
| `cargo check -p <13 core crates> --no-default-features` | PASS (0 errors, 0 warnings) |
| `cargo clippy -p <15 crates> --all-targets -- -D warnings` | PASS (0 errors, 0 warnings) |
| `cargo test -p dfdl-types` | PASS (19/19 unit + 2 doctests) |
| `cargo test -p dfdl-core -p dfdl-io -p dfdl-infoset -p dfdl-sir -p dfdl-kernel -p dfdl-expression --release` | PASS |
| `cargo test -p dfdl-hir -p dfdl-schema -p dfdl-parser -p dfdl-unparser --release` | PASS |
| `cargo test -p dfdl-fallback-conformance --release` | PASS (7/7 suites, incl. `paths`) |
| `cargo test -p dfdl-tests --tests --release` | PASS (all integration test binaries) |
| `cargo test -p dfdl-tests --lib --release` | PASS (209/209, 2 ignored; all 4,687 Daffodil TDML cases green, 0 failures) |
