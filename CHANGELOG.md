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
