# ARCHITECTURE.md — DFDL Engine Architecture & Design Specification

## 1. System Overview

This engine is a production-oriented, panic-free Data Format Description Language (DFDL 1.0) parser, unparser, schema compiler, and optional native JIT compiler written in Rust. Its core crates target `#![no_std]` + `alloc` environments while optional host crates provide CLI tooling, benchmarking, payload generation, Cranelift JIT acceleration, and conformance testing.

```mermaid
graph TD
    XML[XML Schema / Annotations] -->|dfdl-xml| AST[XML Event / Token Stream]
    AST -->|dfdl-schema| IR[Compiled Schema IR]
    IR -->|dfdl-core| Kernel[Parse & Unparse Execution Kernel]
    IR -->|dfdl-jit| JIT[Cranelift Native Decoder / Encoder]
    DataIn[Binary / Text Physical Input] -->|dfdl-core I/O| Kernel
    Kernel -->|dfdl-core Infoset| Infoset[DFDL Infoset Events / Tree]
    Infoset -->|dfdl-core I/O| DataOut[Binary / Text Physical Output]

    subgraph "Core no_std + alloc Crates"
        dfdl-encodings
        dfdl-xml
        dfdl-regex
        dfdl-core
        dfdl-schema
        dfdl-layers
    end

    subgraph "Host / std Crates & Tools"
        dfdl-jit
        dfdl-tests
        dfdl-dump
        dfdl-benchmark
        dfdl-example
        dfdl-payload-generator
    end
```

## 2. Workspace Crate Boundaries (12 Crates)

### Core `#![no_std]` + `alloc` Crates
- **`dfdl-encodings`**: Panic-free DFDL 1.0 §11 character encoding registry and codecs (`#![forbid(unsafe_code)]`, `#![cfg_attr(not(any(feature = "std", test)), no_std)]` + `alloc`, zero external dependencies). Provides the strongly-typed `Copy` `EncodingKind` enum, canonical name/alias resolution, byte/sub-byte codecs (ASCII, UTF-8/16/32, ISO-8859-1/13, CP1252, EBCDIC variants, packed ASCII/hex/bits/octal), and delimiter/alignment metadata.
- **`dfdl-xml`**: Streaming, panic-free XML parser (`#![no_std]`). Transforms raw byte streams into structured XML events with namespace resolution and precise source locations. Contains zero DFDL or XSD domain logic. Depends only on `xmlparser`.
- **`dfdl-regex`**: DFDL 1.0 §19 regular expression compiler and VM (`#![no_std]` + `alloc`). Compiles DFDL patterns with Java 7 ∩ ICU semantics using `regex-syntax` for Unicode character classes.
- **`dfdl-core`**: Core domain types, typed diagnostics (`DFDLError`, `DFDLErrorCode`), panic-free utilities, transactional bit/byte I/O streams, DFDL Infoset model, compiled schema IR (`CompiledSchema`), parse/unparse execution kernel, property resolution rules, expression parser/evaluator, and `stringAsXml` validation. Depends on `dfdl-encodings`, `dfdl-xml`, `dfdl-regex`, `xmlparser`, `pest`/`pest_derive`, `jiff`, and `icu_*`. (`#![forbid(unsafe_code)]`, `#![cfg_attr(not(any(feature = "std", test)), no_std)]`).
- **`dfdl-schema`**: XSD and DFDL schema compiler (`#![no_std]` + `alloc`). Consumes XML events from `dfdl-xml`, builds XSD component graphs, resolves property inheritance and scoping, compiles DFDL expression strings, and outputs `CompiledSchema` IR objects for `dfdl-core`. Depends on `dfdl-core` and `dfdl-xml`.
- **`dfdl-layers`**: Concrete DFDL `dfdlx:layer` transforms (`gzip`, `base64`, `lineFold`, `ipv4Checksum`, `ais`, `byteswap`, `fixedLength`, `checkDigit`, `boundaryMark`). Depends on `dfdl-core` and `miniz_oxide` (`no_std` + `alloc`).

### Optional Host / `std` Crates
- **`dfdl-jit`**: Cranelift-based native decoder/encoder JIT compiler for eligible fixed/choice binary schemas. Depends on `dfdl-core` and `dfdl-schema`.
- **`dfdl-tests`**: Integration suite, Apache Daffodil TDML conformance runner, and specification test vectors.
- **`dfdl-dump`**: CLI binary (`dfdl-dump`) that compiles a DFDL schema file, parses a binary input file, and emits the resulting XML Infoset.
- **`dfdl-benchmark`**: Benchmarking and validation harness using FakeTDL messaging assets.
- **`dfdl-example`**: Concrete domain examples (Eurocontrol ASTERIX, STANAG 5602, ADEXP, Control).
- **`dfdl-payload-generator`**: DFDL-driven valid and anomalous payload / PCAP generator (`dfdl-pcap-gen`).

## 3. Core Architectural Constraints & Rules

1. **Acyclic Crate DAG**: Dependency cycles are strictly prohibited:
   - `dfdl-encodings`, `dfdl-xml`, and `dfdl-regex` are leaf crates (no internal workspace dependencies; `dfdl-encodings` also has zero external dependencies).
   - `dfdl-core` depends on `dfdl-encodings`, `dfdl-xml`, and `dfdl-regex`, and does NOT depend on `dfdl-schema`, `dfdl-layers`, or `dfdl-jit`.
   - `dfdl-schema` and `dfdl-layers` depend on `dfdl-core` (and `dfdl-schema` depends on `dfdl-xml`).
   - Host crates (`dfdl-jit`, `dfdl-tests`, `dfdl-dump`, `dfdl-benchmark`, `dfdl-example`, `dfdl-payload-generator`) sit above the core crates.
2. **`no_std` Isolation**: Core production crates (`dfdl-encodings`, `dfdl-core`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`, `dfdl-layers`) MUST check cleanly with `--no-default-features` both on the host and on bare-metal target `thumbv7m-none-eabi`.
3. **Panic Freedom**: Workspace Clippy lints deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects` in production code. `dfdl-encodings` and `dfdl-core` enforce `#![forbid(unsafe_code)]`.
4. **Allocation Boundaries**: Dynamic memory growth in core paths uses fallible `try_reserve` / `try_push` and `ResourceLimits` bounds rather than unchecked unbounded growth.
