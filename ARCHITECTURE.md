# ARCHITECTURE.md — DFDL Engine Architecture & Design Specification

## 1. System Overview

This engine is a production-oriented, panic-free Data Format Description Language (DFDL 1.0) parser, unparser, schema compiler, and optional native JIT compiler written in Rust. Its 14 core crates target `#![no_std]` + `alloc` environments while optional host crates provide CLI tooling, benchmarking, payload generation, Cranelift JIT acceleration, and conformance testing.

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

    subgraph "Layer 3 — Core SIR, Shared Kernel & Expression AST"
        dfdl-core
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
    dfdl-expression --> dfdl-core
    dfdl-hir --> dfdl-core
    dfdl-hir --> dfdl-expression
    dfdl-parser --> dfdl-core
    dfdl-parser --> dfdl-expression
    dfdl-unparser --> dfdl-core
    dfdl-unparser --> dfdl-expression
    dfdl-validator --> dfdl-core
    dfdl-layers --> dfdl-core
    dfdl-schema --> dfdl-hir
    dfdl-schema --> dfdl-expression
    dfdl-schema --> dfdl-xml
    dfdl-jit --> dfdl-parser
    dfdl-jit --> dfdl-unparser
```

## 2. Workspace Crate Boundaries

### Core `#![no_std]` + `alloc` Crates (14 crates)
- **`dfdl-encodings`** (L0): Panic-free DFDL 1.0 §11 character encoding registry and codecs (`#![forbid(unsafe_code)]`, `#![no_std]` + `alloc`, zero external dependencies).
- **`dfdl-xml`** (L0): Streaming, panic-free XML parser (`#![no_std]`). Depends only on `xmlparser`.
- **`dfdl-regex`** (L0): DFDL 1.0 §19 regular expression compiler and VM (`#![no_std]` + `alloc`).
- **`dfdl-types`** (L1): Shared foundation types (`DFDLError`, `DFDLErrorKind`, `DFDLErrorCode`, `DFDLResult`, `QName`, `Namespace`, `SourceLocation`, `BitOffset`, `ByteOffset`, `SymbolId`, `UnqualifiedPathStepPolicy`, `BinaryNumberCheckPolicy`, `ResourceLimits`, and pure numeric/decimal utility helpers). Depends only on `dfdl-xml`.
- **`dfdl-io`** (L2): Transactional bit/byte I/O streams (`io`) and binary/text wire codecs (`codec`). Depends only on `dfdl-types`.
- **`dfdl-infoset`** (L2): Pure DFDL Infoset data model (`InfosetDocument`, `InfosetElement`, `InfosetNode`, `InfosetArena`, `DfdlValue`, `DfdlSimpleType`, `ElementState`, calendar/PUA helpers, `iso_calendar`, and `is_valid_decimal_lexical`). Depends only on `dfdl-types`.
- **`dfdl-core`** (L3): Pure Semantic IR (`SemanticSchema`, `SemanticTerm`, SIR plan pools, `capability`, `arena_eligibility`, `path_match`), direction-agnostic kernel primitives (`kernel::shared`), expression AST/parser/variables/function-signature metadata (`expr::{ast,parser,variables,fn_signatures}`), property vocabulary & entity codecs (`expr::properties::{entities,keys,parsers}`), and layer registry contracts. Zero normal or dev dependencies on `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator`.
- **`dfdl-expression`** (L4): DFDL 1.0 §18 / XPath 2.0 expression evaluator, built-in function library (`fn:`, `xs:`, `dfdl:`, `dfdlx:`, `math:`), `ExprContext`, `FunctionRegistry`, and `ContentLengthMeasurer` trait dispatch. Zero external crate dependencies and zero normal or dev dependencies on `dfdl-hir`.
- **`dfdl-hir`** (L4): Compile-time High-Level Schema IR (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`), `PropertyStore`/`PropertyScope`/`PropertyMeta`/resolution engine, `SchemaBuilder`, static path/expression validation (calling `dfdl-expression` directly for constant folding and UDF resolution), and `SemanticLowerer` (HIR → SIR lowering).
- **`dfdl-parser`** (L4): Streaming backtracking DFDL 1.0 parser engine (`ParserEngine`, direct `parse_into_arena`, XML validation via `xmlparser`). Depends on `dfdl-core`, `dfdl-expression`, and `dfdl-encodings` (`dfdl-hir` is `[dev-dependencies]` only).
- **`dfdl-unparser`** (L4): Streaming suspension-replay DFDL 1.0 unparser engine (`UnparserEngine`, direct `unparse_arena`, `UNPARSER_CONTENT_MEASURER`). Depends on `dfdl-core`, `dfdl-expression`, and `dfdl-encodings` (`dfdl-hir` is `[dev-dependencies]` only).
- **`dfdl-validator`** (L4): Portable zero-allocation fixed-binary streaming validator (`PortableValidator`, `ValidatorPlan`, `ValidatorConfig`, `ValidationOutcome`, `ProcessingFailure`). Depends solely on `dfdl-core` (`dfdl-hir` is `[dev-dependencies]` only).
- **`dfdl-layers`** (L4): Concrete DFDL `dfdlx:layer` transforms (`gzip`, `base64`, `lineFold`, `ipv4Checksum`, `ais`, `byteswap`, `fixedLength`, `checkDigit`, `boundaryMark`). Depends on `dfdl-core` and `miniz_oxide`.
- **`dfdl-schema`** (L5): XSD and DFDL schema compiler (`#![no_std]` + `alloc`). Consumes XML events from `dfdl-xml`, resolves property inheritance via `dfdl-hir`, validates expressions via `dfdl-expression`, and outputs `CompiledSchema` / `SemanticSchema` IR objects (engine crates are `[dev-dependencies]` only).

### Optional Host / `std` Crates
- **`dfdl-jit`**: Cranelift-based native decoder/encoder JIT compiler for eligible fixed/choice binary schemas.
- **`dfdl-tests`**: Integration suite, Apache Daffodil TDML conformance runner, and specification test vectors.
- **`dfdl-dump`**: CLI binary (`dfdl-dump`) that compiles a DFDL schema file, parses a binary input file, and emits the resulting XML Infoset.
- **`dfdl-benchmark`**: Benchmarking and validation harness using FakeTDL messaging assets.
- **`dfdl-example`**: Concrete domain examples (Eurocontrol ASTERIX, STANAG 5602, ADEXP, Control).
- **`dfdl-payload-generator`**: DFDL-driven valid and anomalous payload / PCAP generator (`dfdl-pcap-gen`).

## 3. Core Architectural Constraints & Rules

1. **Acyclic Crate DAG**: Dependency cycles are strictly prohibited across all workspace crates:
   - `dfdl-encodings`, `dfdl-xml`, and `dfdl-regex` are leaf crates (no internal workspace dependencies).
   - `dfdl-types` depends only on `dfdl-xml`. `dfdl-io` and `dfdl-infoset` depend only on `dfdl-types`.
   - `dfdl-core` has zero normal or dev dependencies on `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`, or `dfdl-jit`.
   - `dfdl-expression` has zero normal or dev dependencies on `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, or `dfdl-validator`.
   - `dfdl-parser`, `dfdl-unparser`, and `dfdl-validator` operate purely on lowered SIR and have zero normal dependencies on `dfdl-hir` or one another.
2. **`no_std` Isolation**: All 14 core crates MUST check cleanly with `--no-default-features` both on the host and on bare-metal target `thumbv7m-none-eabi`.
3. **Panic Freedom**: Workspace Clippy lints deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects` in production code. Core crates enforce `#![forbid(unsafe_code)]` and `#![warn(missing_docs)]`.
4. **Allocation Boundaries**: Dynamic memory growth in core paths uses fallible `try_reserve` / `try_push` and `ResourceLimits` bounds rather than unchecked unbounded growth.
