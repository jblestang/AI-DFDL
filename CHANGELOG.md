# Changelog

All notable changes to AI-DFDL are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Root repository governance documentation (`README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, `CHANGELOG.md`).
- Workspace split introducing `dfdl-sir` and `dfdl-kernel` alongside `#![no_std]` + `alloc` core crates and fuzzing targets under `fuzz/`.
- Progressive zero-copy lookahead windows for `dfdl:lengthKind="pattern"` and exact EOF probing for pattern assertions/discriminators (`AUD-03`).
- Bounded file reads for schema and binary payload inputs in `dfdl-dump` (`AUD-03`).
- Expanded differential backend parity coverage for fast-path and `PortableValidator` edge cases (`AUD-02`).

### Fixed
- Counted `xmlns` / `xmlns:*` declarations against `max_attributes` prior to duplicate-prefix scanning in `dfdl-xml` (`AUD-03`).
- Debited `steps_remaining` inside regex lookbehind collection and backreference matching, and propagated EOF-probe metadata through `dfdl-regex` (`AUD-03`).
- Enforced cumulative `max_schema_bytes` across `<xs:include>` and `<xs:import>` resolution (`AUD-03`).
- Eliminated silent pattern truncation past lookahead buffer caps (now returning `ImplementationLimit`) and split multi-byte UTF-8 boundary corruption (`AUD-03`).
- Fixed `@fixed` validation in `FixedBinarySequencePlan`, non-ASCII guard for >256-byte ASCII fields and 8-bit MTA before initiators in `DirectArenaUnparser`, and `max_hex_binary_length_in_bytes` / `ArenaElementState::Empty` handling (`AUD-02`).
- Fixed `PortableValidator` float `@fixed` / `NaN` enumeration semantics and tightened fail-closed eligibility guards for namespaces, `TextPadKind::None`, `TextJustification::None`, `bitOrder` byte boundaries, array `leadingSkip`, complex `FixedBits`, `repType` facets, unaligned `HexBinary`/`AsciiString`, and `BinaryStandardInt` bit widths (`AUD-02`).

### Audit Remediation (Gates 1–4)
- **Gate 1 (`c433197`)**: Remediated `AUD-C01`, `AUD-C02`, `AUD-H02`, `AUD-H03`, `AUD-H09`, `AUD-M04`, `AUD-M05`, and `AUD-M07` (parity masking), adding `audit_gate1_regressions.rs`.
- **Gate 2 (`8e4fb1f`)**: Remediated `AUD-H04`..`AUD-H11`, `AUD-M01`, `AUD-M03`, `AUD-M06`, `AUD-M07`, `AUD-M08`, and `AUD-L01`, adding `audit_gate2_regressions.rs`.
- **Gate 3 (`4979a12`, `b5915b0`)**: Made `SemanticSchema: Send + Sync` via immutable `VariableDefinitions` (`AUD-H01`), promoted pure-SIR invariants into release `verify_self_invariants()` (`AUD-M02`), introduced `RegexFlavor::{Dfdl19, Xsd10}` (`AUD-M10`), added `std` UTC year lookup for `calendarCenturyStart` (`AUD-M11`), fixed expression edge cases (`AUD-M12`), refactored `validate_unparse_value_core` into 8 typed helpers with unified `write_fill_padding` and percent-decoded `file:` blob URIs (`AUD-M09`), and centralized `MAX_LAYER_BUFFER_LEN` (`AUD-M13`).
- **Gate 4 (`8576d9a`)**: Upgraded `fuzz_unparser_arbitrary.rs` to pre-compiled schemas and arbitrary infoset trees, fixed `scripts/fuzz.sh` exit propagation, added `BrokenPipe`-safe stdout/stderr handling in `dfdl-dump`, added 500+ randomized tree/round-trip smoke tests (`AUD-M14`), enabled `cargo vet` `[policy.*]` across all 16 core crates, added `--locked` and `fuzz/Cargo.lock` auditing to CI, removed `[profile.release] debug = true`, added `#[non_exhaustive]` to public error/policy enums (`AUD-M15`, `AUD-L04`), and synchronized governance documentation (excluding out-of-scope `dfdl-jit` and `dfdl-payload-generator`).
- **Round 2 Remediation (`30dddad`)**: Fixed `file:` blob URI unparsing to stream bounded actual file bytes (`MAX_BLOB_URI_BYTES = 4_096`, `DEFAULT_MAX_BLOB_READ_BYTES = 64 MiB`, fallible allocation, fail-closed under `#![no_std]`) through `unparse_binary_hex_binary` with metadata length validation (`R2-H01`, `R2-M03`); completed XSD 1.0 Appendix F regex parsing by emitting literal `^`/`$` during parse (enabling `$+`, `^{2}`, `(^|$)+`) and rejecting `\Q...\E`, `\h`/`\H`/`\v`/`\V` (`R2-H02`); unified scalar coercion and validation via `coerce_and_validate_unparse_scalar` across IVC and regular unparse paths (`R2-M01`); added canonical `bitwise_eq` on `ElementState`, `InfosetElement`, and `InfosetDocument` (`R2-M02`); added `compat_ivc_infoset_rsde` tunable so `StrictDfdl10` backtracks IVC missing-node/OOB errors per GFD.240 §23.5.3 while `Compat` preserves Apache Daffodil RSDE promotion (`R2-M04`); fixed doc drift (`compiler.rs` default policy, `UPSTREAM_TDML_DEFECTS.md`) and added `audit_r2_regressions.rs` (`R2-L02`).
- **Two-Level Error Taxonomy (Option A, Phase 1 & Phase 2)**: Introduced coupled 2-byte `ErrorClass` with 8 Level-2 sub-enums (`SdeKind`, `ParseKind`, `UnparseKind`, `ValidationKind`, `ExprKind`, `TypeErrorKind`, `LimitKind`, `RecoverableKind`) in `dfdl-types` (re-exported from `dfdl-core`) while preserving `pub kind: DFDLErrorKind` and zero `size_of::<DFDLError>()` growth (`<= 88` bytes); migrated all 2,000+ core production `DFDLError::new*` call sites (0 remaining outside out-of-scope `dfdl-jit`/`dfdl-payload-generator`); fixed schema/parser error wrappers to preserve inner `ErrorClass` via `wrap_message`; fixed `R3-M03` (`NotSimpleValue` unconditionally fatal `SdeKind::NotSimpleValue`); replaced all `err_lower.contains(...)` prose scanning in `crates/dfdl-tests/src/tdml/error_match.rs` Tiers 4–6 with a declarative `DAFFODIL_BRIDGES` table keyed strictly on `ErrorClass`; added `error_taxonomy_regressions.rs`.
