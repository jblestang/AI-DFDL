# OPERATIONAL_LIMITS.md — Operational Sizing, Memory & Limits Guide

## 1. Memory Model & Buffer-in-Memory Constraints (`AUD-F21`)

AI-DFDL's 16 core crates are `#![no_std]` + `alloc` with `#![forbid(unsafe_code)]`, **but** the current I/O traits (`dfdl-io::io::source::ByteSource` and `sink::ByteSink`) operate over contiguous in-memory buffers (`SliceByteSource`, `BoundedSource`, and `VecByteSink`):

- **Input buffer:** Full message bytes must be resident in RAM (`input_bytes`).
- **Infoset / Arena memory:** `InfosetDocument` or reusable `InfosetArena` materializes parsed nodes (`infoset_bytes`). For fixed/eligible binary schemas, prefer `DirectArenaParser` (`size_of::<DirectArenaParser>() <= 64` bytes stack footprint, enforced by unit test) or zero-allocation `PortableValidator`.
- **Backtracking & speculative lookahead:** Points of uncertainty retain snapshots bounded by `ResourceLimits::max_backtrack_bytes`.
- **Unparser output buffer:** `VecByteSink` buffers emitted bytes in RAM; enforce an explicit ceiling via `VecByteSink::with_max_bytes(cap)` / `set_max_bytes(cap)` so unparse output cannot grow unbounded.

**Rule of thumb for sizing RAM per concurrent message:**

```text
peak_ram ≈ input_bytes + infoset_or_arena_bytes + min(input_bytes, max_backtrack_bytes) + output_bytes + schema_memory
```

For memory-constrained embedded targets, cap message sizes at ingestion, reuse `InfosetArena` across messages, and set tight `ResourceLimits` values (plus `VecByteSink::with_max_bytes`) prior to execution.

> **Post-audit roadmap:** Ring-buffered streaming `ByteSource` (window bounded by `max_backtrack_bytes`) and segmented `DataOutputStream` suspensions across arbitrary choice/alignment boundaries are deferred until after the external audit.

## 2. Known Execution-Model Limitations

- **Root `<xs:choice>` forward-reference `outputValueCalc` suspensions (GFD.240 §20):** Supported via a bounded fixed-point replay loop (`MAX_CHOICE_SUSPENSION_PASSES = 4`, gated by `max_suspension_replays`) inside `dfdl-unparser/src/groups/choice.rs` (`unparse_choice_with_suspensions`). Non-convergent or truly undefined forward references return a non-retryable `Unparse` deadlock error.
- **38-digit `xs:decimal` expression arithmetic (GFD.240 §24):** Expression arithmetic operates up to 38 decimal digits. Division (`idiv`) exceeding 38 digits fails explicitly with `ArithmeticOverflow` rather than silently falling back to lossy `f64` (division by zero returns `IntegerDivByZero`).
- **Calendar two-digit year window (`calendarCenturyStart`, GFD.240 §13.11):** Uses a configurable `reference_year` (`ParserEngine::set_reference_year` / `with_reference_year` / `parse_into_arena_with_reference_year`). When unset, reads the current system UTC year under `std`, and falls back to `DEFAULT_REFERENCE_YEAR = 2026` under `#![no_std]` (or if the system clock precedes the Unix epoch) (`AUD-M11`).
- **Non-portable JVM extensions:** JVM `ServiceLoader` layers (`JavaSpiLayer`) and custom Java validators (`CustomSpiValidator`) are intentionally unsupported in Rust.
- **Experimental / non-core crates outside audit certification boundary:** `dfdl-jit` (host-only Cranelift JIT) and `dfdl-payload-generator` are optional companion crates excluded from the core DFDL 1.0 audit boundary.
- **Schema thread-sharing (`AUD-H01`):** `SemanticSchema` stores immutable `VariableDefinitions` and is `Send + Sync`, so a single compiled `SemanticSchema` can be shared safely across worker threads via `Arc<SemanticSchema>` (each `ParserEngine`/`UnparserEngine` instantiates a per-run `VariableMap` only when needed). Compile-time `CompiledSchema` (HIR) remains `Send` (`!Sync`). `InfosetArena`, `ValidatorPlan`, `PortableValidator`, `JitDecoder`, and `JitEncoder` are also `Send + Sync`.

## 3. `ResourceLimits` Reference (`dfdl-types/src/limits.rs`)

All runtime limits are enforced inclusively (`value <= limit` allowed; `limit + 1` returns `DFDLErrorKind::ImplementationLimit`). Reaching an implementation limit **never** downgrades silently to a backtrackable `Parse` error.

| Field | Default | Enforced Scope |
| :--- | :--- | :--- |
| `max_nesting_depth` | `256` | Schema component, infoset, `DirectArenaParser`/`Unparser`, and `ParserEngine`/`UnparserEngine` recursion depth |
| `max_array_occurrences` | `65_536` | Per-element array occurrence count (`occursCountKind="fixed"`, `"expression"`, `"parsed"`, `"stopValue"`). Checked per iteration in represented loops to preserve EOF parity between `ParserEngine` and `DirectArenaParser`. |
| `max_backtrack_bytes` | `16_777_216` (16 MiB) | Speculative lookahead and backtracking window across points of uncertainty |
| `max_expression_work` | `100_000` | Abstract work-step budget shared across XPath/DFDL expression evaluation and nested predicates |
| `max_regex_steps` | `16_000_000` | VM step budget for `dfdl:lengthPattern` and pattern assertions/discriminators (aligned with `dfdl_regex::DEFAULT_MAX_STEPS` and 1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES`, independently tunable from `max_expression_work`) |
| `max_infoset_nodes` | `500_000` | Total Infoset nodes permitted per parsed or unparsed document |
| `max_schema_bytes` | `10_485_760` (10 MiB) | Raw schema input byte ceiling enforced at `SchemaCompiler` entry, propagated via `resource_limits()`, and enforced in `layer_exec.rs` |
| `max_skip_length_in_bytes` | `1_024` (1 KiB) | `dfdl:leadingSkip` and `dfdl:trailingSkip` byte cap (`DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`), emitted as `ImplementationLimit(LimitKind::SkipLength)` (`AUD-H01`) |
| `max_suspension_replays` | `1_024` | Global unparser suspension replay iteration ceiling |

## 4. Parser, Codec & Third-Party Boundary Caps

| Subsystem / Boundary | Limit / Policy | Enforcement Location |
| :--- | :--- | :--- |
| `VecByteSink` output buffer | Caller-configured `with_max_bytes` / `set_max_bytes` | `crates/dfdl-io/src/io/sink.rs` |
| `pest` PEG parsers (5 grammars) | `MAX_PEST_INPUT_BYTES = 65_536`, `pest::set_call_limit(100_000)` | `entity_parser.rs`, `calendar_pattern.rs`, `calendar_props.rs`, `number_pattern/{mod,diagnostics}.rs` |
| `dfdl-regex` backtracking undo stack | `DEFAULT_MAX_UNDO_ENTRIES = 131_072` | `crates/dfdl-regex/src/vm.rs` *(skips undo logging when `backtrack_stack` is empty, keeping linear reluctant scans O(1); `JPEG` 6/6 and `JPEG-main` 2/2 pass)* |
| `regex-syntax` property lookup | `64`-byte ASCII allowlist, `72`-byte snippet cap, `ParserBuilder::nest_limit(4)` | `crates/dfdl-regex/src/unicode.rs` |
| `jiff` timezone database | Bundled rearguard TZDB only (`jiff/std` disabled); `64`-byte ASCII allowlist; zero host `TZ`/`TZDIR`/`/usr/share/zoneinfo` FS reads | `crates/dfdl-kernel/Cargo.toml`, `crates/dfdl-kernel/src/shared/calendar/tz.rs` |
| `miniz_oxide` gzip / raw DEFLATE | `MAX_GZIP_DECOMPRESSED_BYTES = 64 MiB` (inflate & upfront deflate/gzip input cap), heap-boxed `CompressorOxide`, `try_reserve_exact`, zero-progress stall guard | `crates/dfdl-layers/src/gzip.rs` |
| Bounded layers (`byteSwap`, `checkDigit`, `fixedLength`) | `MAX_LAYER_BUFFER_LEN = 64 MiB` (`ImplementationLimit` raised on oversized parse/unparse windows) | `crates/dfdl-layers/src/lib.rs` |
| `file:` blob URI streaming & validation (`std`) | `MAX_BLOB_URI_BYTES = 4_096`, `DEFAULT_MAX_BLOB_READ_BYTES = 64 MiB` (tightened to `max_hex_binary_length_in_bytes` and explicit `dfdl:length`), percent-decodes `%XX` sequences with fallible allocation and Windows `/C:` normalization, streams actual file bytes in 8 KiB chunks into `unparse_binary_hex_binary`; fails closed with `Unparse` under `#![no_std]` | `crates/dfdl-unparser/src/element/validation.rs`, `crates/dfdl-unparser/src/element/binary/mod.rs` |
| Pattern assertion lookahead | `MAX_PEEK = 65_536` chars (`ImplementationLimit` raised when match hits truncation boundary) | `crates/dfdl-parser/src/element/checks/asserts.rs` |
| `dfdl:lengthPattern` lookahead | `1 MiB` buffer window (`ImplementationLimit` raised on truncated full-buffer match) | `crates/dfdl-parser/src/element/checks/length.rs` |
| `stringAsXml` embedded XML validation | `max_depth = limits.max_nesting_depth`, DTD/XXE prohibited, duplicate attrs & prefix matching via `dfdl-xml` (`ImplementationLimit(LimitKind::XmlLimit)` on depth/size caps, `AUD-B03`) | `crates/dfdl-xml/src/reader.rs`, `crates/dfdl-parser/src/element/checks/xml_validate.rs` |
| Nested `dfdl:lengthKind="prefixed"` chains | `MAX_PREFIX_LENGTH_NESTING_DEPTH = 8` plus cycle detection (`CircularReference` SDE); `MAX_PASSES = 10` unparser convergence cap | `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs`, `crates/dfdl-unparser/src/framing/prefix/loop_exec.rs` |
| Recursive content-length measurement | Stack-linked `MeasureEvalFrame` cycle detection (`Unparse(DeadlockedSuspension)`) + heap-boxed `UnparserEngine` honoring `ResourceLimits::max_nesting_depth` (`ImplementationLimit(NestingDepth)`) | `crates/dfdl-unparser/src/measure.rs`, `crates/dfdl-expression/src/context/mod.rs` |
| `dfdl-schema` compile-time graph caps | `MAX_COMPILE_SCHEMA_TERMS = 100_000`, `MAX_COMPILE_GRAPH_DEPTH = 256`, `MAX_COMPILE_FIXED_POINT_ITERS = 1_024`, `MAX_COMPILE_PROPERTY_BINDINGS = 16_384` | `crates/dfdl-types/src/limits.rs` |
| `dfdl-jit` host record buffer | `MAX_JIT_RECORD_BYTES = 16 MiB`, `JitRecordLayout::validate()` fail-closed gate | `crates/dfdl-jit/src/layout.rs` |

## 5. Error Classification Guarantees

- Exhaustion of any limit above produces `DFDLErrorKind::ImplementationLimit` (never silently coerced to `Parse` inside `<xs:choice>` or occurrence loops).
- Invalid dynamic delimiters or disallowed extension attributes (`SchemaCompiler::with_disallow_extensions(true)`) produce `DFDLErrorKind::SchemaDefinition`.
- Dropped validation diagnostics under bounded diagnostic buffers are counted via `validation_errors_dropped` rather than silently discarded.
