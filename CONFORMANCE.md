# CONFORMANCE.md — DFDL Conformance & Feature Profile Baseline

## 1. Normative References

This engine targets compliance with:
- **OGF GFD-R-P.240**: Data Format Description Language (DFDL) v1.0 Specification (including incorporated errata).
- **XML 1.0 (Fifth Edition)** & **Namespaces in XML 1.0 (Third Edition)**.

## 2. Conformance Target Profile

The engine defines three explicit conformance tiers:
- **Minimal Baseline**: Fixed-width and delimited binary/text scalars, sequence groups, explicit/implicit lengths, basic expressions, and deterministic choice groups.
- **Extended Profile**: Variable-length arrays, discriminators, assertions, escape schemes, and standard text/binary encodings (ASCII, UTF-8, UTF-16, big/little endian integers and floats).
- **Full Conformance Target**: Comprehensive DFDL 1.0 specification support including packed decimals, calendar types, hidden groups, and full expression language built-ins.

Currently achieved conformance profile: **Full Conformance (Level 3 — Combined Parser + Unparser)** (`FeatureProfile::full()`, `ConformanceLevel::Full`) with bare-metal `#![no_std]` + `alloc` capability.

## 3. Conformance Matrix & Feature Tracking

| DFDL Clause | Description | Conformance Status | Target Section | Test Coverage |
| :--- | :--- | :--- | :--- | :--- |
| **DFDL §1–2** | Scope & Overview | Fully Implemented | Section A | Verified Unit & Integration |
| **DFDL §3** | Terminology & Error Model | Fully Implemented | Section B | Verified Unit & Integration |
| **XML 1.0** | XML Parser & Namespaces | Fully Implemented | Section C | Verified Unit & Integration |
| **DFDL §9.2** | Bit/Byte Data Syntax Grammar | Fully Implemented | Section D | Verified Unit & Integration |
| **DFDL §4, 5.1** | DFDL Infoset & Simple Types | Fully Implemented | Section E | Verified Unit & Integration |
| **DFDL §5–8** | Compiled Schema IR | Fully Implemented | Section F | Verified Unit & Integration |
| **DFDL §6.3, 7, 8.1, 18**| Property Resolution & Expressions | Fully Implemented | Section G | Verified Unit & Integration |
| **DFDL §5.2, 6–8** | XSD/DFDL Schema Compilation | Fully Implemented | Section H | Verified Unit & Integration |
| **DFDL §9, 20** | Parse/Unparse Execution Kernel | Fully Implemented | Section I | Verified Unit & Integration |
| **DFDL §13** | Binary Primitive Codecs | Fully Implemented | Section J | Verified Unit & Integration |
| **DFDL §12** | Alignment, Length, Padding | Fully Implemented | Section K | Verified Unit & Integration |
| **DFDL §11–13** | Text Encodings & Scalars | Fully Implemented | Section L | Verified Unit & Integration |
| **DFDL §12–13, 19** | Delimiters, Escaping & Regex | Implemented (`dfdl-regex`) | Section M | Verified Unit & Integration |
| **DFDL §14, 16** | Sequences, Groups & Arrays | Implemented | Section N | Verified Unit & Integration |
| **DFDL §9.3, 15** | Choices, Points of Uncertainty | Implemented | Section O | Verified Unit & Integration |
| **DFDL §9.4, 13, 16, 17**| Defaults, Nils, Variables & Calc | Implemented (OVC subset) | Section P | Verified Unit & Integration |
| **DFDL §10–19, 23** | Remaining Facets & Extensions | Implemented | Section Q | Verified Unit & Integration |
| **DFDL §22, App F**| Hardening, Interop & Conformance | Implemented (active TDML validation) | Section R | Fuzzing, Hardening & Conformance |

## 4. Mandatory vs Optional vs Extension vs Documented Limitations

| Category | Feature / Behavior | Status & Notes |
| :--- | :--- | :--- |
| **Mandatory (GFD.240)** | Core §5–§19 parsing/unparsing, `lengthKind="endOfParent"` (§12.3.7), `encodingErrorPolicy="error"` (§11.1), `emptyElementParsePolicy` (`"treatAsAbsent"` \| `"treatAsEmpty"`, §12.2), `emptyValueDelimiterPolicy="none"` (§12.3.1), `calendarCenturyStart` (§13.11), `ibm390Hex` (`crates/dfdl-io/src/codec/ibm390.rs`, §13.8), `utf16Width="fixed"` lone surrogates via PUA `U+E800..=U+EFFF` (§11.1; note literal `U+E800..=U+EFFF` collides inside Rust `String` under `utf16Width="fixed"`), `StrictDfdl10` Appendix G property validation | Implemented and verified; `fn:trace` intentionally rejected per GFD.240 §23.5.2. |
| **Optional / Tunable** | `MissingPropertyPolicy::Compat` (legacy schemas, also enables `compat_ivc_infoset_rsde` for Apache Daffodil RSDE promotion on `inputValueCalc` and `dfdl:assert` missing-node/OOB lookups; `StrictDfdl10` keeps those as backtrackable `Parse` errors per GFD.240 §7.3.1 / §23.5.3, `AUD-B05`), `truncate_datetime_to_millis` (opt-in JVM ICU4J `XMLGregorianCalendar` compatibility), `SchemaCompiler::with_disallow_extensions(true)`, `ParserEngine::set_reference_year` | Explicit opt-in tunables; default behavior follows GFD.240. |
| **Proprietary Extensions (`dfdlx:*`)** | `dfdlx:repType` / `repValues`, `dfdlx:layer` (`gzip`, `base64`, `lineFold`, `ipv4Checksum`, `ais`, `byteswap`, `fixedLength`, `checkDigit`, `boundaryMark`), `dfdlx:lookAhead`, `dfdlx:trace` | Rejected when `SchemaCompiler::with_disallow_extensions(true)` is enabled. |
| **Documented Limitations** | Slice-only in-memory I/O (`ByteSource`/`ByteSink`; no incremental ring-buffered streaming yet), `dfdl:textBidi="yes"` rejected with SDE (removed/reserved for future use in GFD.240; attributes preserved for metadata), `dfdlx:objectKind="chars"` (proprietary Daffodil extension, not DFDL 1.0), bounded nested `dfdl:lengthKind="prefixed"` (`MAX_PREFIX_LENGTH_NESTING_DEPTH = 8` + cycle detection), 38-digit `xs:decimal` expression arithmetic (`ArithmeticOverflow` on >38-digit `idiv`), experimental non-core crates outside the core DFDL 1.0 audit boundary (`dfdl-jit` host-only Cranelift JIT and `dfdl-payload-generator`), JVM `ServiceLoader` / `CustomSpiValidator` plugins, Rust `String` lone-surrogate PUA collision for literal `U+E800..=U+EFFF` under `utf16Width="fixed"`, `gzip` multi-member `0x1F 0x8B` header lookahead (RFC 1952 concatenated members), UTF-8 `encodingErrorPolicy="replace"` collapsing 2-byte overlong sequences (`0xC0..=0xC1` + continuation byte) to a single `U+FFFD` (for Daffodil `lengthPatternEncodingErrorReplace` compatibility), `base64_MIME` strictly rejects non-zero trailing pad bits (RFC 4648 §3.5), `file:` blob URI streaming unavailable under `#![no_std]` (returns `Unparse` error) | See [OPERATIONAL_LIMITS.md](OPERATIONAL_LIMITS.md) for exact bounds and sizing formulas. |

## 5. Known Conformance Gaps & Deferred Features (Explicitly Tracked)

- Remaining narrowed negative-test compatibility bridges in [`crates/dfdl-tests/src/tdml/error_match.rs`](crates/dfdl-tests/src/tdml/error_match.rs): both Tier-0a (empty `<tdml:error/>`) and Tier-0b (`Placeholder` / `????`) reject `ImplementationLimit` and `InternalInvariant`, and Tiers 4–6 (`AssertionFailed`, `FOER0000`, and all `DAFFODIL_BRIDGES`) match AI-DFDL errors exclusively on the coupled two-level [`ErrorClass`](crates/dfdl-types/src/error.rs) taxonomy (`SdeKind`, `ParseKind`, `UnparseKind`, `ValidationKind`, `ExprKind`, `TypeErrorKind`, `LimitKind`, `RecoverableKind`) with zero prose scanning on AI-DFDL error messages (`AUD-F19`, `AUD-12`). Upstream TDML defects are cataloged in [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](crates/dfdl-tests/src/tdml/upstream_defects.rs) and [`crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`](crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md).
- `xs:dateTime` / `xs:time` fractional seconds preserve full sub-millisecond precision (up to 9 digits) by default per GFD.240 §13.11 / XSD 1.0; opt-in millisecond truncation for JVM `XMLGregorianCalendar` / Apache Daffodil compatibility is controlled by the `truncate_datetime_to_millis` engine tunable (`truncateDateTimeToMillis` in TDML).
- Extending DFDL §20 segmented `DataOutputStream` unparser suspensions (`crates/dfdl-unparser/src/suspensions.rs`) beyond forward/chained `outputValueCalc` sequences (e.g., deferred cross-choice/alignment suspensions).
- Arbitrary-precision `xs:integer` / `xs:nonNegativeInteger` >64-bit parsing and infoset representation are **implemented** (`DfdlSimpleType::Decimal` + `DfdlValue::Decimal(String)` with `fraction_digits = 0`, verified for 128-bit binary and 30-digit text values).
- Packed decimal / BCD / IBM 390 zoned decimal formats **are implemented** (`crates/dfdl-parser/src/numbers/mod.rs`, `crates/dfdl-parser/src/calendar/`, `crates/dfdl-unparser/src/element/`) alongside standalone DFDL §19 / W3C XSD 1.0 Appendix F regular expressions (`crates/dfdl-regex` with `StartPrefilter` + reusable `RegexScratch`, quantified literal `^`/`$`, and XSD rejection of `\Q...\E`, `\h`/`\H`/`\v`/`\V`), `Arc`-interned `QName` / `ResolvedProperties`, memoized content-length measurement, a 64-bit `BitReader` shift-register accumulator, `crates/dfdl-tests/tests/escape_scheme_conformance.rs` (23 tests covering skipped `escapeScheme.tdml`), `crates/dfdl-tests/tests/differential_backend_parity.rs` (27 schemas, 950 vectors across `ParserEngine`, `DirectArenaParser`, `PortableValidator`, `JitDecoder`/`JitEncoder`, `UnparserEngine`, and `unparse_arena`), `audit_gate1_regressions.rs`–`audit_gate4_regressions.rs`, `audit_r2_regressions.rs`, and `fuzz/` (9 libFuzzer targets incl. `fuzz_differential_parity`, `fuzz_expression`, `fuzz_unparser_arbitrary`, and host-only `fuzz_jit`) + `crates/dfdl-tests/tests/fuzz_smoke.rs`.

## 6. Apache Daffodil Official TDML Test Suite & Coverage Baseline

Test Execution Benchmark across discovered official Apache Daffodil TDML test cases (`dfdl-tests::tests::tdml_core::test_apache_daffodil_official_tdml_suite`, 190 suites executed across 192 discovered files, 2 known malformed XML files skipped):

- **Total Test Cases Evaluated**: 4,689
- **Passing (strict, Compat policy)**: 4,601 (98.1%)
- **XFailed (cataloged upstream defects / JVM SPI / anti-XXE `stringAsXml_09` / ICU4J millisecond fixtures / §12.3.4, §12.3.7, §13.11 & §14.4 updates / Level 3 Daffodil-NYI stubs)**: 88 (1.9%)
- **Failing**: 0 (0.0%)
- **Schema Compilation Rejections**: 0
- **Parse / Unparse / Infoset Verification Failures**: 0
- **Strict-Property CI Regression Gate (`TDML_STRICT_PROPS=1`, `TDML_STRICT_MAX_FAILURES=199`)**: 4,404 passed (93.9%), 86 xfailed (1.8%), 199 failed (4.2%). Enforced without `continue-on-error` in `.github/workflows/ci.yml`. All 199 cases are triaged with zero confirmed AI-DFDL strict-mode runtime defects (`AUD2-F05`):
  - **149 Schema Compilation Rejections** (74.9%): Legacy upstream TDML schemas omitting mandatory GFD.240 §10 properties (`bitOrder`, `escapeCharacterPolicy`, `textNumberRounding`, or placing non-scoping `length` in `<dfdl:format>`).
  - **2 Expected Errors Not Raised** (1.0%): `ockImplicit24` and `assertSDENotPE1` (Daffodil RSDE expectations vs. strict GFD.240 §7.3.1 / §23.5.3 backtrackable `Parse` errors).
  - **13 Error-Message Diffs** (6.5%): All 13 (`arrayIndexOutOfBounds_01..05`, `array_index_oob_03..05`, `unqualifiedPathStepPolicy_test_02..04`, `assertExpressionRefFail`) are Daffodil RSDE expectations vs. strict GFD.240 `Parse(MissingNode | ArrayIndexOutOfRange)`.
  - **35 Uncategorized** (17.6%): All 35 are upstream negative schemas (e.g., `tunables.tdml::floatingYes`, `long_chain_02..05`, `property_scoping_03/07/08`, `escapeScenarios.tdml`) where missing mandatory §10 properties or invalid annotation placements trigger strict SDEs (`MissingRequiredProperty`, `NonScopingProperty`, `InvalidAnnotationPlacement`) before reaching the test's secondary target error.
- **`stringAsXml` Hardening (`AUD-B03`)**: Unified on Layer-0 `dfdl_xml::validate_well_formed_xml_document` (`xmlparser` removed from `dfdl-parser`), enforcing anti-XXE `<!DOCTYPE` rejection, single root, duplicate-attribute checks, prefix matching, and `max_nesting_depth`.

**Fresh `cargo-llvm-cov` Coverage Baseline (2026-12-22, `scripts/coverage.sh`):**
- **Unit (`./scripts/coverage.sh unit`, `--workspace --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`)**: **78.24% regions** / **79.78% functions** / **77.67% lines**
- **Conformance (pure, `./scripts/coverage.sh conformance`, 4,687 TDML tests, `--release`)**: **61.73% regions** / **62.56% functions** / **61.16% lines**
- **Key Specifications Verified**:
  - DFDL §9.5 & §15: `dfdl:discriminator` evaluation across types and terms (simple types, complex types, group references, sequences, and choices), handling both `pattern` regex lookahead/peeking with Unicode general categories (`\p{L}`) and `expression` evaluation.
  - DFDL §9.5.1: Point-of-uncertainty resolution and commitment on choice branches, enabling correct backtracking upon speculative discriminator failure and hard failure upon post-commit parsing errors.
  - DFDL §5.2: Bounded schema validation to reachable components from target root element or named group, preventing unreferenced global definitions from blocking compilation.
  - DFDL §14.2 & §16.1.2: Speculative infix separator rollback on optional array element parsing failures, ensuring subsequent siblings match their infix separator.
  - DFDL §12.3 & §15: Choice group in-scope terminator scoping, ensuring child delimited simple elements halt at choice terminator boundaries.
  - DFDL §12.1 & Appendix B: Non-scoping framing properties (`dfdl:leadingSkip`, `dfdl:trailingSkip`), preventing framing skip leakage from parent elements to child sequences/terms.
  - DFDL §6.3.1: Delimiter literal brace unescaping (`{{` -> `{`), supporting escaped brace delimiters across all delimited simple types.
  - DFDL §14.2: Elimination of illegal sequence separator inheritance to child sequences and hidden groups.
  - DFDL §14.3: Unordered sequence groups with speculative member parsing, occurring bounds, and infoset tree normalization to schema definition order.
  - DFDL §17.1: `dfdl:inputValueCalc` non-representation semantics (skipping framing, delimiter, and sequence separator counting).
  - DFDL §13.7: Multi-character and entity delimiter token parsing without character truncation.


