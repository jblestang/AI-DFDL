# ARCHITECTURE.md — DFDL Engine Architecture & Design Specification

## 1. System Overview

This engine is a production-oriented, panic-free Data Format Description Language (DFDL 1.0) parser, unparser, schema compiler, and optional native JIT compiler written in Rust. Its 16 core crates target `#![no_std]` + `alloc` environments while optional host crates provide CLI tooling, benchmarking, payload generation, Cranelift JIT acceleration, and conformance testing.

The workspace is structured as a strict **6-layer acyclic DAG**:

```mermaid
graph TD
    subgraph "Layer 0 — Leaf Crates (no internal deps)"
        dfdl-encodings
        dfdl-xml
        dfdl-regex
    end

    subgraph "Layer 1 — Shared Foundation"
        dfdl-types
    end

    subgraph "Layer 2 — Physical I/O & Infoset Model"
        dfdl-io
        dfdl-infoset
    end

    subgraph "Layer 3 — Core Vocabulary, SIR & Shared Kernel"
        dfdl-core
        dfdl-sir
        dfdl-kernel
    end

    subgraph "Layer 4 — Runtime Evaluators, Engines & Compile-Time HIR"
        dfdl-expression
        dfdl-parser
        dfdl-unparser
        dfdl-validator
        dfdl-layers
        dfdl-hir
    end

    subgraph "Layer 5 — Schema Compiler"
        dfdl-schema
    end

    subgraph "Layer 6 — Host / std Crates & Tools"
        dfdl-jit
        dfdl-fallback-conformance
        dfdl-tests
        dfdl-dump
        dfdl-benchmark
        dfdl-example
        dfdl-payload-generator
    end

    dfdl-types --> dfdl-xml
    dfdl-io --> dfdl-types
    dfdl-infoset --> dfdl-types
    dfdl-core --> dfdl-encodings
    dfdl-core --> dfdl-xml
    dfdl-core --> dfdl-regex
    dfdl-core --> dfdl-types
    dfdl-core --> dfdl-io
    dfdl-core --> dfdl-infoset
    dfdl-sir --> dfdl-core
    dfdl-kernel --> dfdl-core
    dfdl-kernel --> dfdl-sir
    dfdl-expression --> dfdl-core
    dfdl-expression --> dfdl-sir
    dfdl-expression --> dfdl-kernel
    dfdl-hir --> dfdl-core
    dfdl-hir --> dfdl-sir
    dfdl-hir --> dfdl-expression
    dfdl-parser --> dfdl-core
    dfdl-parser --> dfdl-sir
    dfdl-parser --> dfdl-kernel
    dfdl-parser --> dfdl-expression
    dfdl-parser --> dfdl-xml
    dfdl-unparser --> dfdl-core
    dfdl-unparser --> dfdl-sir
    dfdl-unparser --> dfdl-kernel
    dfdl-unparser --> dfdl-expression
    dfdl-validator --> dfdl-core
    dfdl-validator --> dfdl-sir
    dfdl-layers --> dfdl-core
    dfdl-schema --> dfdl-hir
    dfdl-schema --> dfdl-sir
    dfdl-schema --> dfdl-expression
    dfdl-schema --> dfdl-xml
    dfdl-jit --> dfdl-parser
    dfdl-jit --> dfdl-unparser
```

## 2. Workspace Crate Boundaries

### Core `#![no_std]` + `alloc` Crates (16 crates)
- **`dfdl-encodings`** (L0): Panic-free DFDL 1.0 §11 character encoding registry and codecs (`#![forbid(unsafe_code)]`, `#![no_std]` + `alloc`, zero external dependencies).
- **`dfdl-xml`** (L0): Streaming, panic-free XML parser (`#![no_std]`). Depends only on `xmlparser`.
- **`dfdl-regex`** (L0): DFDL 1.0 §19 regular expression compiler and VM (`#![no_std]` + `alloc`).
- **`dfdl-types`** (L1): Shared foundation types (`DFDLError`, `DFDLErrorKind`, `ErrorClass` Level-2 taxonomy incl. `LimitKind::SkipLength`, `DFDLErrorCode`, `DFDLResult`, `QName`, `Namespace`, `SourceLocation`, `BitOffset`, `ByteOffset`, `SymbolId`, `UnqualifiedPathStepPolicy`, `BinaryNumberCheckPolicy`, `ResourceLimits`, and pure numeric/decimal utility helpers). Zero internal workspace dependencies; targeted `#[non_exhaustive]` on user-facing extensible error/policy enums. Workspace MSRV (`rust-version = "1.98.1"`) is centralized in root `Cargo.toml` `[workspace.package]`.
- **`dfdl-io`** (L2): Transactional bit/byte I/O streams (`io`) and binary/text wire codecs (`codec`). Depends only on `dfdl-types`.
- **`dfdl-infoset`** (L2): Pure DFDL Infoset data model (`InfosetDocument`, `InfosetElement`, `InfosetNode`, `InfosetArena`, `DfdlValue`, `DfdlSimpleType`, `ElementState`, calendar/PUA helpers, `iso_calendar`, and `is_valid_decimal_lexical`). Depends only on `dfdl-types`.
- **`dfdl-core`** (L3a): Expression AST/parser/path/variables/function-signature metadata (`expr::{ast,parser,path,variables,fn_signatures}`), property vocabulary & entity codecs (`expr::properties::{entities,keys,parsers}`), encoding/regex/infoset re-exports, and layer/state/`ValidationMode` contracts (`kernel::{layer,state,ValidationMode}`). Zero normal or dev dependencies on `dfdl-xml`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`, or `dfdl-jit`, and zero `icu_*` or `jiff` dependencies.
- **`dfdl-sir`** (L3b): Pure compiled Semantic IR (`SemanticSchema`, `SemanticTerm`, SIR plan pools, `capability`, `arena_eligibility`, `path_match`, `common`, `types`). Depends only on `dfdl-core`, `dfdl-types`, `dfdl-io`, `dfdl-infoset`, and `pest`; zero `icu_*` or `jiff` dependencies.
- **`dfdl-kernel`** (L3c): Direction-agnostic runtime primitives (`shared::{binary_scalar,calendar,coercion,delimiters,framing,iso_calendar,numbers,rounding}`). Sole workspace owner of `icu_datetime`, `icu_locale_*`, `icu_provider`, and `jiff`.
- **`dfdl-expression`** (L4): DFDL 1.0 §18 / XPath 2.0 expression evaluator, built-in function library (`fn:`, `xs:`, `dfdl:`, `dfdlx:`, `math:`), `ExprContext`, `FunctionRegistry`, and `ContentLengthMeasurer` trait dispatch. Zero external crate dependencies and zero normal or dev dependencies on `dfdl-hir`.
- **`dfdl-hir`** (L4): Compile-time High-Level Schema IR (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`), `PropertyStore`/`PropertyScope`/`PropertyMeta`/resolution engine, `SchemaBuilder`, structural/SIR validation (`ir::validation`), static path/expression validation (calling `dfdl-expression` directly for constant folding and UDF resolution), and `SemanticLowerer` (HIR → SIR lowering). Cross-IR `verify_invariants` runs automatically in debug/test builds (`#[cfg(any(debug_assertions, test))]`) and remains callable directly for verification, while pure-SIR invariants run unconditionally in release builds via `SemanticSchema::verify_self_invariants()` (`AUD-M02`); `ResolvedProperties::lookup_dfdl_property` is test-gated (`#[cfg(any(test, feature = "test-helpers"))]`).
- **`dfdl-parser`** (L4): Streaming backtracking DFDL 1.0 parser engine (`ParserEngine`, direct `parse_into_arena`, `stringAsXml` validation unified on Layer-0 `dfdl_xml::validate_well_formed_xml_document`). Depends on `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, and `dfdl-xml` (`dfdl-hir` is `[dev-dependencies]` only; direct `xmlparser` dependency removed).
- **`dfdl-unparser`** (L4): Streaming suspension-replay DFDL 1.0 unparser engine (`UnparserEngine`, direct `unparse_arena`, `UNPARSER_CONTENT_MEASURER`). Depends on `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, and `dfdl-expression` (`dfdl-hir` is `[dev-dependencies]` only).
- **`dfdl-validator`** (L4): Portable zero-allocation fixed-binary streaming validator (`PortableValidator`, `ValidatorPlan`, `ValidatorConfig`, `ValidationOutcome`, `ProcessingFailure`). Depends solely on `dfdl-core` and `dfdl-sir` (zero `dfdl-kernel`, `icu_*`, or `jiff`; `dfdl-hir` is `[dev-dependencies]` only).
- **`dfdl-layers`** (L4): Concrete DFDL `dfdlx:layer` transforms (`gzip`, `base64`, `lineFold`, `ipv4Checksum`, `ais`, `byteswap`, `fixedLength`, `checkDigit`, `boundaryMark`). Depends on `dfdl-core` and `miniz_oxide`.
- **`dfdl-schema`** (L5): XSD and DFDL schema compiler (`#![no_std]` + `alloc`). Consumes XML events from `dfdl-xml`, resolves property inheritance via `dfdl-hir`, validates expressions via `dfdl-expression`, and outputs `CompiledSchema` / `SemanticSchema` IR objects (engine crates are `[dev-dependencies]` only).

### Optional Host / `std` Crates (NOT `#![no_std]`)
- **`dfdl-jit`**: Cranelift-based native decoder/encoder JIT compiler for eligible fixed/choice binary schemas.
- **`dfdl-fallback-conformance`**: Optional host/`std` mandatory-property and no-default conformance suite across **7** TDML files (`01_no_property_defaults.tdml`..`07_unparser_conformance.tdml`) verifying GFD.240 §10 required properties and absence of processor defaults.
- **`dfdl-tests`**: Integration suite, Apache Daffodil TDML conformance runner, `escape_scheme_conformance`, `differential_backend_parity` (27 schemas, 950 vectors across 4 parse + 3 unparse backends), `fast_path_differential_parity`, and deterministic `fuzz_smoke` suite.
- **`dfdl-dump`**: CLI binary (`dfdl-dump`) that compiles a DFDL schema file, parses a binary input file, and emits the resulting XML Infoset.
- **`dfdl-benchmark`**: Benchmarking and validation harness using FakeTDL messaging assets (thread-safe, panic-safe allocation tracking).
- **`dfdl-example`**: Concrete domain examples (Eurocontrol ASTERIX, STANAG 5602, ADEXP, Control).
- **`dfdl-payload-generator`**: DFDL-driven valid and anomalous payload / PCAP generator (`dfdl-pcap-gen`).
- **`fuzz/`** (excluded from main workspace): `cargo-fuzz` harness with 9 libFuzzer targets (`fuzz_xml`, `fuzz_schema`, `fuzz_parser`, `fuzz_regex`, `fuzz_layers`, `fuzz_differential_parity`, `fuzz_expression`, `fuzz_unparser_arbitrary`, and host-only `fuzz_jit`).

### Engine Tunables & Operational Limits
- **`truncate_datetime_to_millis`** (default `false`): Opt-in `RuntimeTunables` / `SchemaCompiler::with_truncate_datetime_to_millis` / `ParserEngine::set_truncate_datetime_to_millis` flag (TDML tunable `truncateDateTimeToMillis`). When `false`, text/binary `xs:dateTime` parsing preserves full sub-millisecond fractional digits (up to 9 digits); when `true`, fractional seconds are truncated to millisecond precision for JVM `XMLGregorianCalendar` / Apache Daffodil compatibility.
- **`disallow_extensions`** (`SchemaCompiler::with_disallow_extensions`, default `false`): Rejects proprietary `dfdlx:*` attributes with `SchemaDefinition` for strict GFD.240 compilation.
- **`max_schema_bytes`** (`SchemaCompiler::with_max_schema_bytes`, default `10 MiB`): Bounds schema input size at compiler entry, propagates into `ResourceLimits`, and bounds `layer_exec.rs` schema loading.
- **`reference_year`** (`ParserEngine::set_reference_year` / `with_reference_year`, optional): Pins the sliding window reference year for `dfdl:calendarCenturyStart` (GFD.240 §13.11) across text and BCD calendars.
- **`max_regex_steps`** (`ResourceLimits::max_regex_steps`, default `16_000_000`): Bounds regex VM execution steps (aligned with `dfdl_regex::DEFAULT_MAX_STEPS` and 1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES`) independently from XPath `max_expression_work` (`100_000`). See [OPERATIONAL_LIMITS.md](OPERATIONAL_LIMITS.md) for full sizing and limit tables.

## 3. Core Architectural Constraints & Rules

1. **Acyclic Crate DAG**: Dependency cycles are strictly prohibited across all workspace crates:
   - `dfdl-encodings`, `dfdl-xml`, and `dfdl-regex` are leaf crates (no internal workspace dependencies).
   - `dfdl-types` has zero internal workspace dependencies. `dfdl-io` and `dfdl-infoset` depend only on `dfdl-types`.
   - `dfdl-core` has zero normal or dev dependencies on `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`, or `dfdl-jit`.
   - `dfdl-expression` has zero normal or dev dependencies on `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator`.
   - `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator` operate purely on lowered SIR and have zero normal dependencies on `dfdl-hir` or one another.
2. **`no_std` Isolation**: All **16** core crates (`dfdl-encodings`, `dfdl-xml`, `dfdl-regex`, `dfdl-types`, `dfdl-io`, `dfdl-infoset`, `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`) MUST check cleanly with `--no-default-features` both on the host and on bare-metal target `thumbv7m-none-eabi`. `dfdl-fallback-conformance` is an optional host/`std` crate.
3. **Panic Freedom**: Workspace Clippy lints deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects` in production code. Core crates enforce `#![forbid(unsafe_code)]` and `#![warn(missing_docs)]`.
4. **Allocation Boundaries**: Dynamic memory growth in core paths uses fallible `try_reserve` / `try_push` and `ResourceLimits` bounds rather than unchecked unbounded growth.
5. **Concurrency & Threading Model (`AUD-H01`)**:
   - `SemanticSchema` stores immutable `VariableDefinitions` and is **`Send + Sync`**, so a single compiled `SemanticSchema` can be shared safely across worker threads via `Arc<SemanticSchema>`. Runtime engines lazily instantiate per-invocation `VariableMap` instances only when needed.
   - Compile-time `CompiledSchema` (HIR) remains `Send` (`!Sync`).
   - `ParserEngine<'a>` and `UnparserEngine<'a>` are single-invocation `!Send + !Sync` cursors intended to live on one thread per parse/unparse call.
   - `InfosetArena`, `ValidatorPlan`, `PortableValidator`, `JitDecoder`, and `JitEncoder` are `Send + Sync` and safe to share across threads.
   - Global layer and UDF registries (`GLOBAL_REGISTRY_STATE`, `GLOBAL_FN_REGISTRY_STATE`) are protected by poison-recovering `std::sync::Mutex` with lock-free `AtomicBool` fast paths.
