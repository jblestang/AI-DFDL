# AI-DFDL Code Tree Expert Audit

**Date**: 2026-11-29 20:22:00 +0100  
**Scope**: Full workspace code tree review across all 11 crates (`162` `.rs` files, `103,268` LOC) from three perspectives:  
1. **Senior Software & Rust Architecture Expert**  
2. **DFDL 1.0 Specification Conformance Expert**  
3. **Systems & Performance Engineering Expert**

---

## 1. Codebase Snapshot & Strengths

### Crate Inventory
| Crate | Files | Rust LOC | Workspace Lint Inheritance | Notes |
|---|---:|---:|:---:|---|
| `dfdl-core` | 90 | 57,042 | Yes | Core IR, expressions, parser/unparser kernel, bitstream, codecs (`#![no_std]` + `alloc`) |
| `dfdl-schema` | 15 | 13,438 | Yes | XSD/DFDL schema compiler and IR lowering (`#![no_std]` + `alloc`) |
| `dfdl-tests` | 2 | 10,544 | Yes | Integration & Apache Daffodil TDML conformance harness |
| `dfdl-payload-generator` | 12 | 4,328 | Yes | Schema-driven valid/anomaly payload & PCAP generator |
| `dfdl-regex` | 7 | 4,179 | Yes | Self-contained DFDL §19 regex compiler & backtracking VM (`#![no_std]` + `alloc`) |
| `dfdl-example` | 9 | 4,131 | Yes | ADEXP / ASTERIX / STANAG 5602 examples & integration tests |
| `dfdl-jit` | 7 | 3,172 | Yes | Cranelift native JIT decoder/encoder for fixed binary & tag-dispatched choices |
| `dfdl-benchmark` | 3 | 1,942 | Yes | FakeTDL JIT vs kernel vs symmetrical native Rust benchmark suite |
| `dfdl-dump` | 2 | 1,620 | Yes | CLI payload-to-XML infoset dumper |
| `dfdl-xml` | 4 | 1,526 | Yes | Streaming `#![no_std]` XML parser foundation |
| `dfdl-layers` | 11 | 1,346 | Yes (Orphaned) | DFDL layers (gzip, base64, byteswap, check_digit, IPv4 checksum, etc.) |
| **Total** | **162** | **103,268** | — | — |

### Architectural Strengths
- **`#![no_std]` discipline works end-to-end**: `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, and `dfdl-layers` all pass `cargo check --no-default-features`.
- **Small `unsafe` surface**: Only 19 `unsafe` tokens appear in the entire 103k LOC repository, isolated exclusively to [crates/dfdl-core/src/kernel/layer.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs) (3) and [crates/dfdl-jit/src/compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs) (16).
- **Zero external `regex` crate dependency**: [crates/dfdl-regex](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/Cargo.toml) implements DFDL 1.0 Section 19 (Java 7 ∩ ICU / UTS #18 Level 1) with an iterative VM, undo log, lookbehinds, atomic groups, possessive quantifiers, and configurable ReDoS step budgets.
- **Strict panic-free workspace lint baseline**: Root [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L16-L28) sets `deny` on `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects`.

---

## 2. P0 — Critical Memory Safety, UB & Build Integrity Findings

### P0-1: Global Layer Registry Use-After-Free & Double-Init Data Race
- **Location**: [crates/dfdl-core/src/kernel/layer.rs#L134-L171](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L134-L171)
- **Severity**: **P0 (Undefined Behavior / Use-After-Free)**
- **Details**:
  - `get_global_registry()` returns `Option<&'static LayerRegistry>` via `unsafe { Some(&*ptr) }` (line 169).
  - `set_global_registry()` atomically swaps `GLOBAL_REGISTRY` and immediately frees the previous heap allocation via `unsafe { let _ = Box::from_raw(old); }` (lines 139–141).
  - Any thread holding a previously returned `&'static LayerRegistry` (for example during `parse_sequence_members`) suffers immediate **use-after-free** whenever `set_global_registry()` is called again.
  - Furthermore, lines 149–157 exhibit an unsynchronized check-then-initialize race when `GLOBAL_REGISTRY` is null on cold startup: two threads can concurrently run `init_fn`, both call `set_global_registry`, and one drops the registry another thread may already be borrowing or about to dereference.
- **Recommendation**:
  - Replace the raw `AtomicPtr<LayerRegistry>` + `&'static` API with `Option<Arc<LayerRegistry>>` guarded by a `Once` / spin-mutex or epoch-safe container compatible with `#![no_std]` + `alloc`, or leak-once semantics (`OnceCell`-equivalent) where registries are immutable after one-time initialization.

### P0-2: Heap Out-of-Bounds Read & Return-Code Collision in `dfdl-jit` Choice Decoder
- **Location**: [crates/dfdl-jit/src/compiler.rs#L432-L479](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L432-L479), [crates/dfdl-jit/src/layout.rs#L136](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L136)
- **Severity**: **P0 (Memory Safety / Out-of-Bounds Heap Read)**
- **Details**:
  1. `layout.min_wire_bytes` for choice schemas is computed as the **minimum** wire size across all branches (`layout.rs:136`). `JitDecoder::decode` only verifies `src.len() >= layout.min_wire_bytes` before calling `decode_fn`. While `JitEncoder` (`compiler.rs:659-662`) validates `dst_len >= branch.min_wire_bytes` inside each matched choice branch, **`JitDecoder` (`compiler.rs:443-468`) omits the corresponding `src_len >= branch.min_wire_bytes` check** (and does not guard `tag_offset < src_len` if `layout.min_wire_bytes == 0`). A short input buffer carrying a tag for a longer branch executes **unbounded heap out-of-bounds reads** in native machine code.
  2. At [crates/dfdl-jit/src/compiler.rs#L476-L479](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L476-L479), an unrecognized tag returns `-(tag as i64)`:
     - Tag `0` returns `0`, which `JitDecoder::decode` (`line 65`) interprets as `Ok(0)`.
     - Tag `1` returns `-1`, misreported as `Err(JitError::BufferTooShort)` (`line 67`).
     - Tag `2` returns `-2`, misreported as `Err(JitError::DestinationTooSmall)` (`line 72`).
- **Recommendation**:
  - Emit a per-branch `src_len < branch.min_wire_bytes` check in `JitDecoder` before reading branch fields (returning `-1`), and check `src_len > tag_offset` before reading the discriminant tag.
  - Offset error codes away from `-1`/`-2`/`0` (e.g., encode unknown tag `t` as `-1000 - t` or return a distinct status/out-param).

### P0-3: Unsound Alignment & Type Invariant Violation in Safe `JitDecoder::get_value` / `JitEncoder::set_value`
- **Location**: [crates/dfdl-jit/src/compiler.rs#L138-L152](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L138-L152), [crates/dfdl-jit/src/compiler.rs#L239-L259](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L239-L259)
- **Severity**: **P0 (Undefined Behavior in Safe Public API)**
- **Details**:
  - Both safe methods take a caller-provided byte slice (`&[u8]` / `&mut [u8]`) with 1-byte alignment, offset by arbitrary `field.dst_offset`, cast to `*const T` / `*mut T`, and execute aligned dereferences (`*ptr` / `*ptr = val`). Any call with an unaligned buffer or odd `dst_offset` triggers immediate **misaligned pointer dereference UB** (and SIGBUS on strict-alignment targets).
  - Because `T` is only bounded by `Copy`, safe callers can pass `bool`, `char`, `NonZeroU32`, `&u8`, or `#[repr(u32)]` enums and produce **invalid bit-pattern UB** from arbitrary wire bytes.
- **Recommendation**:
  - Constrain `T` with a sealed `JitScalar` trait implemented only for fixed-width primitives (`u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`, `i64`, `f32`, `f64`) validated against `field.simple_type`, and use `core::ptr::read_unaligned` / `core::ptr::write_unaligned`.

### P0-4: Misuse of `MachMemFlags::trusted()` on Unaligned Byte Buffers in Cranelift IR
- **Location**: [crates/dfdl-jit/src/compiler.rs#L437-L979](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L437-L979) (specifically lines 437, 456, 641, 669, 865–979, plus scalar/chunked loads & stores)
- **Severity**: **P0 (Codegen Soundness Risk)**
- **Details**:
  - `MachMemFlags::trusted()` enables both `notrap` **and `aligned`** assumptions in Cranelift. Caller `src`/`dst` `&[u8]`/`&mut [u8]` buffers have alignment `1`, while the JIT emits multi-byte (`I16`, `I32`, `I64`) loads and stores at arbitrary wire/record offsets. Emitting aligned flags risks SIGBUS on ARMv7/strict-alignment configs or SIMD instruction folding that assumes 8/16-byte alignment.
- **Recommendation**:
  - Replace `MachMemFlags::trusted()` with `MachMemFlags::new().with_notrap()` for unaligned byte-buffer accesses (zero overhead for scalar `ld`/`st` on x86_64 and AArch64).

### P0-5: Workspace Clippy Baseline Broken (42 Hard Errors Across `dfdl-core` & `dfdl-example`)
- **Location**: Root [Cargo.toml#L20-L28](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L20-L28), observed via `cargo clippy --workspace --lib`
- **Severity**: **P0 (CI / Quality Gate Failure)**
- **Details**:
  - **`dfdl-core`** fails clippy with **33 errors, 16 warnings**:
    - `indexing_slicing` violations in non-test library code: `expr/ast.rs:149-151`, `expr/eval/navigation.rs:555`, `expr/eval/mod.rs:294,361`, `infoset/tree.rs:757`, `kernel/parser/calendar.rs:239,242,1530,1533`, `kernel/parser/delimiters.rs:875,954,983`, `kernel/parser/element.rs:2382`, `kernel/unparser/element.rs:1580-1717`.
    - `arithmetic_side_effects` violations: [crates/dfdl-core/src/io/bitstream.rs#L265](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L265), [#L273](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L273).
    - **Logic bug (`clippy::never_loop`)** in `last_child_element` at [crates/dfdl-core/src/infoset/tree.rs#L1039-L1051](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree.rs#L1039-L1051), where iterating `.children.iter().rev()` unconditionally returns on the first element.
  - **`dfdl-example`** fails clippy with **9 errors** in [crates/dfdl-example/src/lib.rs#L687-L903](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/lib.rs#L687-L903) (`indexing_slicing` and `arithmetic_side_effects`).
  - All other crates (`dfdl-xml`, `dfdl-regex`, `dfdl-schema`, `dfdl-jit`, `dfdl-dump`, `dfdl-benchmark`, `dfdl-payload-generator`, `dfdl-layers`) pass `clippy --no-deps --lib` with 0 errors and 0 warnings.
- **Recommendation**: Fix all 42 library clippy errors, eliminate the 16 warnings, and enforce `cargo clippy --workspace --all-targets` + `dfdl-layers` in CI.

---

## 3. Senior Software & Rust Architecture Review

### 3.1 Workspace Hygiene & Dependency Boundaries
1. **Orphaned Crate (`dfdl-layers`)**:
   - [crates/dfdl-layers/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/Cargo.toml) inherits `[lints] workspace = true` and is used by `dfdl-core` (dev), `dfdl-schema` (dev), `dfdl-dump`, and `dfdl-tests`, yet is **absent from `[workspace] members`** in root [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L3-L14). Workspace-wide `--workspace` commands silently skip its compilation and unit tests.
2. **Unused & Misplaced Dependencies**:
   - `miniz_oxide` is declared in [crates/dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml) despite having **zero references** in `crates/dfdl-core/src/` (gzip layer implementation lives in `dfdl-layers`).
   - `dfdl-core` depends directly on `xmlparser` for `stringAsXml` parsing in [crates/dfdl-core/src/kernel/parser/element.rs#L3520](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L3520), duplicating XML dependency boundaries already encapsulated by `dfdl-xml`.

### 3.2 God-Files & Module Maintainability
While `properties/resolution.rs` was cleanly decomposed into 13 focused submodules, several core modules remain overly large and tightly coupled:
- [crates/dfdl-tests/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/lib.rs) (6,979 LOC) & [crates/dfdl-tests/src/tdml.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml.rs) (3,565 LOC)
- [crates/dfdl-core/src/kernel/parser/element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs) (3,762 LOC)
- [crates/dfdl-core/src/schema/ir.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs) (3,213 LOC)
- [crates/dfdl-schema/src/compiler/lower/element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element.rs) (2,630 LOC)
- [crates/dfdl-core/src/kernel/unparser/element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element.rs) (2,348 LOC)
- [crates/dfdl-core/src/kernel/parser/calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar.rs) (2,260 LOC)

### 3.3 Dual Raw + Compiled Property Representation
In [crates/dfdl-core/src/schema/ir.rs#L1720-L1818](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs#L1720-L1818), `ResolvedProperties` maintains parallel raw strings alongside precompiled properties/ASTs (e.g. `separator`/`separator_prop`, `input_value_calc`/`input_value_calc_prop`, `output_value_calc`/`output_value_calc_prop`, `set_variables`/`set_variables_compiled`, `discriminator`/`discriminator_ast`/`discriminator_regex`). This doubles memory footprint and forces runtime code to handle both fields consistently. Standardizing on a single compiled `DfdlProp<T>` representation at lowering time eliminates fallback drift.

### 3.4 Documentation Drift (`CONFORMANCE.md`)
[CONFORMANCE.md](file:///Users/jean-baptiste/AI-DFDL/CONFORMANCE.md) is out of sync with the codebase:
- Marks all 18 rows of DFDL clauses as **"Fully Implemented"** despite open gaps (e.g. arbitrary-precision `xs:integer`, general unparser DOS suspensions).
- Claims packed/zoned decimal formats are unsupported (§4), even though packed/BCD/zoned decimal support is actively implemented and tested.
- Reports an outdated `3,115 / 4,337 (71.8%)` TDML pass count.

---

## 4. DFDL 1.0 Specification Expert Review

### 4.1 TDML Error Matching Permissiveness (Conformance Inflation Risk)
- **Location**: [crates/dfdl-tests/src/tdml.rs#L1060-L1170](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml.rs#L1060-L1170) (`matches_expected_error`) and [#L2017-L2031](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml.rs#L2017-L2031)
- **Finding**:
  - Negative TDML tests expect specific schema-definition or parse errors, but `matches_expected_error` maps unrelated engine failures onto expected error categories. Examples observed:
    - Expected `"cycle"` matches `"insufficient"` (`L1141`).
    - Expected `"upa violation"` matches *any* `DFDLErrorKind::Unparse` (`L1164`).
    - Expected `"more than one definition"` matches `"unable to parse"` (`L1144`).
    - Expected `"reptype"` matches `"insufficient"` (`L1153`).
    - Expected `"nilvalue"` matches `"insufficient binary data"` or `"unable to parse"` (`L1104`).
    - Expected `"es entity cannot appear"` or `"alignment"+"multiple"` matches `"left over data"` (`L1117`, `L1138`).
- **Impact**: Masks genuine spec-conformance defects behind inflated TDML pass rates. Tightening these matchers to check error `DFDLErrorKind` + exact diagnostic root causes will provide honest conformance tracking.

### 4.2 DFDL §5.1 Simple Types & Value Coercion Gaps
- **Location**: [crates/dfdl-core/src/infoset/value.rs#L12-L47](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L12-L47), [#L95-L143](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L95-L143), [crates/dfdl-schema/src/compiler/lower/element.rs#L798](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element.rs#L798)
- **Findings**:
  1. `DfdlSimpleType` omits `xs:integer` and `xs:nonNegativeInteger` (unbounded arbitrary-precision signed/non-negative integers per DFDL §5.1). `dfdl-schema` collapses them onto 64-bit `Long` / `UnsignedLong`, failing on inputs outside `[-2^63, 2^64-1]`.
  2. In `DfdlSimpleType::coerce_value` (`value.rs:133-139`):
     - `Self::HexBinary` falls into `Self::String | Self::HexBinary` and returns `DfdlValue::String(...)` rather than decoding hex digits into `DfdlValue::HexBinary(Vec<u8>)`.
     - `Self::String` applies `.trim()`, silently mutating string values that contain leading/trailing whitespace.
     - `Decimal`, `DateTime`, `Date`, `Time` accept arbitrary non-empty strings without lexical validation.

### 4.3 DFDL §18.2 Expression Grammar & XPath String Literals
- **Location**: [crates/dfdl-core/src/expr/dfdl_expression.pest#L39-L40](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest#L39-L40), [crates/dfdl-core/src/expr/parser.rs#L280-L284](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs#L280-L284)
- **Findings**:
  - XPath 2.0 / DFDL §18.2 string literals **do not interpret backslashes as escape characters**; quotes inside literals are escaped solely by doubling (`""` or `''`). However, the Pest grammar adds `"\\" ~ ANY`, which both misparses regex/Windows paths ending in `\` and prevents valid closing quotes after `\`.
  - Meanwhile `build_literal` (`parser.rs:282`) slices off outer quotes without collapsing doubled quotes (`""` -> `"`, `''` -> `'`), leaving literal strings with extra quote characters at runtime.

### 4.4 DFDL §18.5.2 `dfdl:valueLength` / `dfdl:contentLength` Scalar Fallback Bugs
- **Location**: [crates/dfdl-core/src/expr/eval/functions.rs#L99-L118](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L99-L118)
- **Findings**:
  - While path-based lookups in `expr/eval/mod.rs:223` resolve tracked lengths, the non-path fallback in `functions.rs:105-116` has multiple spec defects:
    - `DfdlValue::Short(_)` returns `4` bytes instead of `2`.
    - Unsigned ints (`UnsignedByte`, `UnsignedShort`, `UnsignedInt`, `UnsignedLong`), `Float`, and `Boolean` fall into `_ => format!("{}", val).len()` (returning decimal string length rather than representation length).
    - `units == "characters"` returns `byte_len` (`.len()`, UTF-8 byte count) rather than character count (`.chars().count()`).

### 4.5 DFDL §20 Unparser Suspension Model Limits
- **Location**: [crates/dfdl-core/src/kernel/unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [crates/dfdl-core/src/kernel/unparser/suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs), [crates/dfdl-core/src/kernel/unparser/element.rs#L817](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element.rs#L817)
- **Findings**:
  - The unparser lacks a true segmented DataOutputStream + suspension retry queue. Forward-referencing `outputValueCalc`, `newVariableInstance` forward `setVariable` values (`suspensions.rs:80-121`), and `contentLength`-prefixed envelopes rely on eagerly populated `ovc_values` maps and re-entrant subtree measurement (`measure_element_content_bits`). Nested forward references and unparse-time length expressions that depend on later OVC fields remain structurally constrained.

### 4.6 DFDL §19 Regex & `dfdl-jit` Spec Coverage Guardrails
- `dfdl-regex` ([crates/dfdl-regex](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs)) provides strong Section 19 coverage, including lookarounds, atomic groups, possessive quantifiers, backreferences, and `validate_xsd_pattern` facet restrictions.
- `dfdl-jit` ([crates/dfdl-jit/src/layout.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs)) covers fixed-width binary sequences and byte-tag choices, and must strictly reject any schema containing unsupported DFDL properties (`inputValueCalc`, assertions/discriminators outside the tag check, complex alignment skips, non-trivial framing/escapes) so JIT compilation always fails closed to the DFDL kernel rather than silently ignoring properties.

---

## 5. Systems & Performance Expert Review

### 5.1 Hot-Path Expression & Regex Recompilation During Parsing/Unparsing
- **Locations**:
  - Regex compilation in parser hot paths: [crates/dfdl-core/src/kernel/parser/element.rs#L2750](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L2750), [#L2942](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L2942), [#L3217](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L3217) (`DfdlRegex::new(...)` invoked per element instance!).
  - Full Pest expression parsing (`crate::expr::parse_expr`) at runtime across 14+ call sites in [element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L769), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L851), and [unparser/framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L172).
- **Impact**: For `dfdl:lengthPattern` arrays or loop delimiters/expressions, the engine repeatedly re-parses Pest PEG grammars and compiles regex bytecode ASTs on **every element occurrence**, dominating CPU time and allocator churn.
- **Recommendation**: Precompile `length_pattern_regex: Option<Arc<DfdlRegex>>` and all dynamic property expressions in `dfdl-schema` lowering (`Term` IR), eliminating runtime `parse_expr` and `DfdlRegex::new` calls from parsing/unparsing loops.

### 5.2 Cache Footprint of `ResolvedProperties` (129 Inline Fields)
- **Location**: [crates/dfdl-core/src/schema/ir.rs#L1720-L1818](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs#L1720-L1818)
- **Impact**: Every `CompiledTerm` embeds a full 129-field `ResolvedProperties` struct inline (filled with many `Option<String>`, `Vec<_>`, and duplicated raw/compiled fields). On schemas with thousands of terms (e.g., MIL-STD-2045, VMF, STANAG 5602, NITF), this bloats IR memory and reduces CPU L1/L2 cache density during traversal.
- **Recommendation**: Split hot framing/representation fields from cold type-specific property groups (`Option<Box<CalendarProps>>`, `Option<Box<TextNumberProps>>`, `Option<Box<ValidationAssertProps>>`), or intern shared `Arc<ResolvedProperties>` across identical property sets.

### 5.3 Unbounded Layer Buffer Read Amplification & OOM Risk
- **Location**: [crates/dfdl-core/src/kernel/parser/mod.rs#L616-L622](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L616-L622)
- **Details**:
  - On every layer entry, the parser allocates `Vec::with_capacity(rem_bytes)` for **the entire remaining payload** (`self.reader.remaining_bytes()`) and reads it byte-by-byte via `self.reader.read_bits(8)`.
  - Uses fallible-unsafe `Vec::with_capacity` (panics on OOM under `no_std`) and creates $O(\text{layers} \times N)$ copy overhead on large streams containing multiple small layered fields.
- **Recommendation**: Bound layer buffering by `explicit_length` or a layer-declared maximum / streaming `ByteSource` adapter, and use `try_reserve` / `try_push` consistently.

### 5.4 Quadratic Unparser Measurement (`measure_element_content_bits`)
- **Location**: [crates/dfdl-core/src/kernel/unparser/element.rs#L817](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element.rs#L817)
- **Impact**: Measuring an element's length before writing a prefixed length field re-unparses the child subtree into a scratch sink; nesting length-prefixed containers leads to $O(\text{depth}^2)$ or exponential unparse work on deep schemas.
- **Recommendation**: Emit into a segmented write buffer and backpatch length prefixes once child serialization completes.

### 5.5 Bitstream & Infoset Allocation Throughput
- **BitReader (`crates/dfdl-core/src/io/bitstream.rs#L180-L285`)**: Maintains only an 8-bit `bit_buf: u8` and reads `source.read_byte()` per byte, even for aligned multi-byte reads or `SliceByteSource`. Adopting a 64-bit bit accumulator (`u64` refill on `SliceByteSource`) and direct fast-path slice reads removes trait/method dispatch overhead per byte.
- **Infoset `QName` / `String` Cloning**: Repository-wide scan shows `592` `.clone()` calls across `62` files (led by `34` in `kernel/parser/element.rs` and `32` in `properties/store.rs`), plus per-element `QName` string allocations on every parsed node. Interning schema `QName`s (`Arc<str>` / index handles) eliminates heap traffic per scalar node.
- **`dfdl-regex` VM Allocation & Prefilter ([crates/dfdl-regex/src/vm.rs#L91-L120](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L91-L120))**: `vm_search_from` allocates fresh `Vec`s (`initial_slots` and `VmScratch`) per call and steps unprefiltered across all char boundaries. Adding reusable scratch buffers + a first-byte bitmask / literal prefix finder avoids entering the VM on non-matching positions.
- **`dfdl-jit` Choice Dispatch ([crates/dfdl-jit/src/compiler.rs#L443-L471](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L443-L471))**: Linear `if/else` chain for branch tags scales $O(B)$ in branch count; switching to Cranelift `br_table` makes multi-branch message dispatch $O(1)$.

---

## 6. Prioritized Remediation Roadmap

| Priority | Item | Target Location | Expected Impact |
|---|---|---|---|
| **P0** | Eliminate UAF & init race in `GLOBAL_REGISTRY` | [layer.rs#L134-L171](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L134-L171) | Removes UAF UB |
| **P0** | Add per-branch bounds check & fix tag error collision in `JitDecoder` | [compiler.rs#L432-L479](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L432-L479) | Prevents heap OOB read & wrong error codes |
| **P0** | Make `get_value`/`set_value` unaligned-safe & sealed `JitScalar`-bounded | [compiler.rs#L138-L259](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L138-L259) | Removes alignment/validity UB in safe API |
| **P0** | Replace `MachMemFlags::trusted()` with `MachMemFlags::new().with_notrap()` | [compiler.rs#L437-L979](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs#L437-L979) | Fixes unaligned slice load/store assumption |
| **P0** | Fix all 42 `clippy --workspace --lib` errors (incl. `never_loop` at `tree.rs:1041`) | Workspace-wide | Restores workspace lint gate |
| **P1** | Add `dfdl-layers` to `[workspace] members`; remove unused `miniz_oxide` from `dfdl-core` | [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml), [dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml) | Full workspace test/lint coverage |
| **P1** | Tighten `tdml.rs::matches_expected_error` & update `CONFORMANCE.md` | [tdml.rs#L1060-L1170](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml.rs#L1060-L1170), [CONFORMANCE.md](file:///Users/jean-baptiste/AI-DFDL/CONFORMANCE.md) | Accurate DFDL conformance reporting |
| **P1** | Fix XPath string literal unescaping, `valueLength`/`contentLength` scalar fallback, `HexBinary` coercion, `xs:integer` precision | [dfdl_expression.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs), [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs) | Closes core DFDL spec gaps |
| **P2** | Precompile all regexes/expressions into IR & box cold `ResolvedProperties` | [element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs), [ir.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs) | Eliminates per-field compile & shrinks IR |
| **P2** | Add 64-bit `BitReader` accumulator, bounded streaming layer reads, interned `QName`s, regex prefilter, `br_table` JIT dispatch | [bitstream.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs), [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs), [vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs) | Major parse/unparse throughput & memory win |
