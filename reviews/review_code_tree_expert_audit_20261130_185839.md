# AI-DFDL Expert Code-Tree Audit

- **Timestamp:** `2026-11-30 18:58:39 +01:00`
- **Workspace Snapshot:** 11 crates (`dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-tests`, `dfdl-benchmark`, `dfdl-example`, `dfdl-payload-generator`, `dfdl-dump`, `dfdl-jit`, `dfdl-regex`, `dfdl-layers`), 262 Rust files, 109,183 Rust LOC, 3,613 indexed symbols, 5,303 call-graph edges.
- **Review Lenses:** Senior Software Architecture, OGF DFDL 1.0 Specification Conformance, Performance Engineering, and Memory Safety / Security / Concurrency.

> **Executive Verdict:** The non-JIT workspace (`dfdl-core`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`, `dfdl-layers`) shows strong safety hygiene—zero `unsafe`, `#![no_std]` + `alloc` portability, strict workspace lints, and recent hot-path improvements (`DfdlProp<T>`, `BitReader` 64-bit shift-register fast path, `DynamicPropOverrides`, zero-copy layer peeking). However, this audit identified **18 actionable findings** (**3 P0 Critical**, **5 P1 High**, **7 P2 Medium**, **3 P3 Low**), led by **memory-corruption bugs in `dfdl-jit` sub-byte bitfield codegen**, a **critical TDML test-oracle bypass in `dfdl-tests`**, **an unbounded text buffer allocation DoS in `dfdl-core`**, **asymmetric/no-op layer implementations in `dfdl-layers`**, **arbitrary file read / path traversal in `dfdl-dump`**, and **quadratic unparser / per-field parser bottlenecks**.

---

## 1. Executive Summary & Severity Matrix

| ID | Severity | Lens | Crate / Location | Summary |
|---|---|---|---|---|
| **P0-1** | **P0 Critical** | Safety / Memory Corruption | [`crates/dfdl-jit/src/compiler/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L423-L493), [`crates/dfdl-jit/src/optimizer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L111-L185) | Unfused sub-byte bitfields emit unchecked 4/8-byte OOB heap reads/writes and mis-handle >32-bit/cross-boundary shifts. |
| **P0-2** | **P0 Critical** | Safety & Correctness | [`crates/dfdl-jit/src/compiler/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L31-L155), [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L356-L376) | Missing sign extension on signed bitfields (`is_signed` unused); store widths follow `byte_len` rather than `dst_size`, risking OOB dst writes or uninitialized upper bytes. |
| **P0-3** | **P0 Critical** | Verification / Test Oracle | [`crates/dfdl-tests/src/tdml/infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L17-L53), [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L877) | `TdmlRunner::verify_infoset` falls back to naive substring `.contains()` checks, masking broken values, wrong counts, and nil mismatches. |
| **P1-1** | **P1 High** | Security / DoS | [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L178-L181) | Unbounded `bytes.resize(len, 0)` on explicit-length text fields without checking `remaining_bytes()` or `try_reserve_exact`. |
| **P1-2** | **P1 High** | DFDL / JIT & ABI Portability | [`crates/dfdl-jit/src/compiler/structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L108-L240), [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L391-L463) | Choice codegen drops surrounding sequence fields, hardcodes 1-byte tags, corrupts wire data on encode, assumes implicit lengths, and uses `I64` ABI for `usize`. |
| **P1-3** | **P1 High** | DFDL Layer Conformance | [`crates/dfdl-layers/src/byteswap.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/byteswap.rs#L59-L120), [`ais.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/ais.rs#L14-L51), [`gps_sps.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gps_sps.rs#L13-L87), [`linefold.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/linefold.rs#L79-L86), [`base64.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/base64.rs#L14-L41), [`boundary_mark.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/boundary_mark.rs#L34-L81) | `ByteSwapLayer` only swaps on unparse; `ais`/`gps_sps`/`linefold` unparse are no-op stubs; `base64`/`boundary_mark` silently accept invalid/unbounded inputs. |
| **P1-4** | **P1 High** | Security / Path Traversal | [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L249-L282) | `FilesystemResolver::resolve_schema` passes untrusted `schemaLocation` paths directly to `fs::read_to_string` without canonicalization or root containment. |
| **P1-5** | **P1 High** | DFDL Unparser Conformance | [`crates/dfdl-core/src/kernel/unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L165-L197) | Suspension scratch `BitWriter`s reset bit position to `0` (breaking alignment/MTA), and `sequence_member_has_output` ignores `child_cursor`. |
| **P2-1** | **P2 Medium** | Performance / Complexity | [`crates/dfdl-core/src/kernel/unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L293-L300) | Quadratic $O(M^2 \cdot N)$ trailing-separator scans and $O(K^2)$ state cloning (`VariableMap`, `ovc_values`, `content_length_cache`) across suspensions. |
| **P2-2** | **P2 Medium** | Performance / Allocations | [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L221-L268), [`delim_scan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs#L75-L119) | Per-field `Vec`/`String` allocations and recompilation of delimiters, escape-scheme byte vectors, and ASCII stop tables. |
| **P2-3** | **P2 Medium** | Performance / I/O & Hashing | [`crates/dfdl-core/src/io/bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L468-L481), [`crates/dfdl-layers/src/gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L17-L27) | `BitWriter` uses an 8-bit accumulator (no bulk unaligned writes), `BitReader::rollback` flushes prefetch, and GZIP CRC-32 uses a bit-by-bit loop. |
| **P2-4** | **P2 Medium** | Performance / Memory Layout | [`crates/dfdl-core/src/schema/ir/properties.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L181-L500) | `ResolvedProperties` inlines 158 public fields, bloating term nodes and hurting L1 cache locality. |
| **P2-5** | **P2 Medium** | DFDL / XPath 2.0 Conformance | [`crates/dfdl-core/src/expr/eval/functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L99-L125) | `fn:substring` uses truncation instead of XPath 2.0 `fn:round` and clamps negative starts before computing end offset; `valueLength` falls back to primitive byte widths. |
| **P2-6** | **P2 Medium** | Concurrency (`#![no_std]`) | [`crates/dfdl-core/src/kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L142-L202) | `SpinMutex` spins with `compare_exchange_weak` without a relaxed read-only TTAS inner loop, causing cache-line bouncing. |
| **P2-7** | **P2 Medium** | Memory Layout Waste (`dfdl-jit`) | [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L360-L361) | Destination record cursor uses `dst_size.saturating_sub(1)` bitmasking for alignment on non-power-of-two string/hexBinary lengths. |
| **P3-1** | **P3 Low** | Software Architecture | Workspace (`crates/*/src/*.rs`) | 16 production `.rs` files exceed 1,000 LOC (up to 1,546 LOC), increasing cognitive load and merge conflict risk. |
| **P3-2** | **P3 Low** | Packaging & Lint Hygiene | [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L20) | Cross-crate `include_str!` into `dfdl-benchmark`, direct `&flag[..]` indexing, and concatenated statements on line 20. |
| **P3-3** | **P3 Low** | Build Profile & Hygiene | [`Cargo.toml`](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L32), [`crates/dfdl-tests/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/lib.rs#L8-L15) | `[profile.release] debug = true` bloats binaries; redundant `eq_ignore_ascii_case` checks in `dfdl-layers`; broad crate-level `#[allow]` in `dfdl-tests`. |

---

## 2. Verified Strengths

1. **Workspace-Wide Panic & Overflow Hygiene:** Every one of the 11 member crates inherits `[lints] workspace = true`, strictly denying `clippy::unwrap_used`, `clippy::expect_used`, `clippy::panic`, `clippy::todo`, `clippy::unimplemented`, `clippy::unreachable`, `clippy::indexing_slicing`, and `clippy::arithmetic_side_effects` ([`Cargo.toml`](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L1-L32)).
2. **Quarantined `unsafe` Surface:** `dfdl-core`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`, and `dfdl-layers` contain **zero** `unsafe` blocks; unsafe FFI/JIT codegen is isolated cleanly inside `dfdl-jit`.
3. **`#![no_std]` + `alloc` Discipline:** Core parsing, unparsing, schema IR, XML tokenization, regex VM, and data layers compile without `std`, enabling embedded and constrained runtime deployment.
4. **Recent Hot-Path Improvements:**
   - Pre-compiled `DfdlProp<T>` ASTs avoid runtime expression parsing in element loops ([`properties.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L21-L32)).
   - Sparse `DynamicPropOverrides` avoids cloning `ResolvedProperties` per element ([`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L70-L87)).
   - `BitReader` includes a 64-bit shift-register accumulator plus byte-aligned fast paths ([`bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L94-L301)).
   - Zero-copy layer wrapping via `reader.peek_bytes(rem_bytes)` ([`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L709-L713)) and bounded GZIP inflation capped at `MAX_GZIP_DECOMPRESSED_BYTES` (`64 MiB`, [`gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L12-L13)).

---

## 3. Detailed Findings

### P0-1 [Safety / Memory Corruption — `dfdl-jit`]: Out-of-Bounds Heap Read & Write in Unaligned Sub-Byte Bitfield Codegen

- **Locations:** [`crates/dfdl-jit/src/compiler/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L423-L493), [`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L578-L669), [`crates/dfdl-jit/src/optimizer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L111-L185)
- **Root Cause:**
  1. `JitOptimizer::optimize_fields` checks `start_byte.saturating_add(candidate_word) <= min_wire_bytes` only inside the `FusedBitfields` loop ([`optimizer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L146)). Whenever a sub-byte field is emitted via `OptimizedOp::Scalar` (e.g. `JitOptimizationLevel::Standard`, `group.len() == 1`, or when fusion rejects a candidate word that exceeds `min_wire_bytes`), [`emit_decode_field`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L346-L494) and [`emit_encode_field`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L496-L671) fall through to unconditional 2-byte (`I16`), 4-byte (`I32`), or 8-byte (`I64`) loads and stores at `start_byte` without checking `min_wire_bytes`.
  2. Furthermore, the third branch at [`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L449) and [`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L612) checks `wire_bit_length <= 32` instead of `bit_in_byte + wire_bit_length <= 32`. When `bit_in_byte + wire_bit_length > 32` (for example, a 30-bit field starting at bit offset 5, spanning bits `5..35`), `shift = 32u32.saturating_sub(35) = 0`, silently dropping the high/low bits that spill into byte 4. In the final `else` branch (`L475`, `L644`), `bit_in_byte + wire_bit_length > 64` hits the same saturation bug, and `wire_bit_length > 64` causes shift overflow on `1u64 << wire_bit_length`.
- **Impact:** Out-of-bounds heap/stack memory read and write in safe Rust callers (`JitDecoder::decode` / `JitEncoder::encode`). For example, a 3-byte record (`min_wire_bytes = 3`) containing a 20-bit bitfield emits an `I32` load/store at offset 0 (1-byte OOB); a 5-byte record containing a 40-bit bitfield emits an `I64` load/store (3-byte OOB). Unaligned >32-bit cross-word fields silently corrupt data.
- **Remediation:**
  1. In `JitRecordLayout::from_schema`, reject `wire_bit_length == 0 || wire_bit_length > 64`.
  2. Condition the 4-byte branch on `bit_in_byte.saturating_add(wire_bit_length as u32) <= 32` and add an `<= 64` check before the 8-byte branch.
  3. Never emit a wider load/store than remaining wire/destination bytes allow: pass `min_wire_bytes` / `dst_len` invariants into bitfield emission and emit exact byte-sized (or multi-byte safe bytewise shift/mask) loads/stores when a 2/4/8-byte word load would cross `min_wire_bytes`.

---

### P0-2 [Safety & Correctness — `dfdl-jit`]: Missing Sign Extension on Signed Bitfields & Unchecked `byte_len` vs `dst_size` Stores

- **Locations:** [`crates/dfdl-jit/src/compiler/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L31-L155), [`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L358-L493), [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L356-L376), [`layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L482-L550)
- **Root Cause:**
  1. `JitFieldMeta.is_signed` is computed in `JitRecordLayout::get_dst_storage_info` ([`layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L530-L550)), yet `binary.rs` never inspects `field.is_signed`. Both `emit_decode_fused_bitfields` and `emit_decode_field` zero-extend extracted bits (`ushr` + `band`), turning signed two's-complement bitfields (e.g., 5-bit `-1`) into unsigned positive integers (`31`).
  2. In byte-aligned `emit_decode_field` ([`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L363-L388)), the Cranelift store width is selected from `byte_len = wire_bit_length / 8` rather than `field.dst_size`. Similarly in `emit_encode_field` (`L510-L542`), load width from `dst` follows `byte_len`.
     - If an `xs:short` (`dst_size = 2`) has explicit `dfdl:length="4"` (`byte_len = 4`), `emit_decode_field` emits a 4-byte `store(I32)` into a 2-byte slot, overwriting adjacent destination fields or writing past `dst[record_size]`.
     - If an `xs:int` (`dst_size = 4`) has `dfdl:length="2"` (`byte_len = 2`), `emit_decode_field` stores only 2 bytes, leaving the upper 2 bytes of the host `i32` uninitialized/stale; `dfdl:length="3"` goes through `OptimizedOp::ChunkedBytes`, copying 3 raw big-endian wire bytes without byte-swapping or sign-extending.
- **Impact:** Heap corruption on `dst` when `byte_len > dst_size`, garbage upper bytes on `dst_size > byte_len`, and wrong signed values on sub-byte/odd-byte signed integers.
- **Remediation:**
  1. Enforce `wire_bit_length == dst_size * 8` (or explicit widening/narrowing + endian swap in `binary.rs`) inside `JitRecordLayout::from_schema` ([`layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L356-L376)).
  2. Apply arithmetic sign-extension (`ishl` to MSB followed by `sshr`) in `emit_decode_field` and `emit_decode_fused_bitfields` whenever `field.is_signed && field.wire_bit_length < field.dst_size * 8`.

---

### P0-3 [Verification / Test Oracle Bypass — `dfdl-tests`]: Substring Fallback in `TdmlRunner::verify_infoset` Masks Silent Parse Failures

- **Locations:** [`crates/dfdl-tests/src/tdml/infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L17-L53), [`infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L85-L129), callers at [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L877) and [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1053)
- **Root Cause:**
  1. When strict structural comparison `Self::compare_infoset_elements(actual_root, expected_root)` returns `false`, `verify_infoset` executes a substring fallback at lines `35-51`:
     - `if expected_xml.contains(&actual_root.name.local_name) { return true; }`
     - `if expected_xml.contains(&val_str) { return true; }`
     - `if expected_xml.contains(&sub.name.local_name) { return true; }`
     Because almost every valid parse shares the root element name or a child element name with `expected_xml`, **virtually any parser regression with matching tag names passes `verify_infoset` even if every field value, array cardinality, nesting structure, or nil attribute is wrong**.
  2. Within `compare_infoset_elements` (`L85-L95`), scalar comparison attempts `v1.trim().parse::<f64>()` for *all* types before falling back to string equality, with a fixed absolute tolerance `(a - b).abs() < 1e-6`. That conflates strings like `"01"` and `"1.000"`, loses precision on `xs:decimal`/`xs:long`, and miscompares large/small floats or `NaN`.
  3. At lines `107-129`, `(ElementState::Value(_), ElementState::NoValue)` when `expected.children.is_empty()` is treated as equal, allowing non-empty parsed scalars to match empty expected elements.
- **Impact:** Invalidates the TDML conformance pass rate and round-trip verification (`runner.rs:877, 1053`), masking real DFDL parse/unparse regressions.
- **Remediation:**
  1. Remove the substring fallback (`infoset.rs:35-51`) completely.
  2. Keep `compare_infoset_elements` strict: dispatch numeric/float tolerance only when the DFDL/XSD type warrants it (using relative tolerance + exact `NaN`/`Inf` handling), compare `xs:decimal`/strings/dates canonically, and reject `Value` vs `NoValue`.
  3. Re-run the full TDML suite after tightening the oracle to measure and fix any newly surfaced conformance failures.

---

### P1-1 [Security / Denial of Service — `dfdl-core`]: Unbounded Allocation (`bytes.resize(len, 0)`) on Explicit-Length Text Fields

- **Location:** [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L178-L181)
- **Root Cause:** Although initial capacity estimation caps at `l.min(1024)` (`L51`) and binary layer buffering uses `try_reserve_exact` (`parser/mod.rs:716-722`), the byte-aligned explicit-length branch in `read_text_payload` executes `bytes.resize(len, 0)` directly before checking `self.reader.remaining_bytes()`.
- **Impact:** A tiny crafted payload driving a dynamic `{ ../len }` expression (or large schema length) can force an immediate multi-gigabyte allocation panic/OOM abort in `#![no_std]` or server processes.
- **Remediation:** Check `if len > self.reader.remaining_bytes()` first (returning a `Parse` error) and allocate via `bytes.try_reserve_exact(len)` mapped to `DFDLErrorKind::ImplementationLimit` before resizing.

---

### P1-2 [DFDL Correctness & ABI Portability — `dfdl-jit`]: Choice Codegen Drops Sequence Fields, Hardcodes 1-Byte Tag, Corrupts Wire Data on Encode, & 32-Bit ABI Mismatch

- **Locations:** [`crates/dfdl-jit/src/compiler/structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L48-L55), [`structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L108-L240), [`structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L318-L444), [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L235-L248), [`layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L391-L463), [`layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L497-L512)
- **Root Cause:**
  1. **Sequence fields silently dropped around choices:** In both `compile_record_with_options` (`structure.rs:108-225`) and `compile_encoder_with_options` (`structure.rs:377-431`), `if !layout.choice_branches.is_empty()` only processes `choice_branches` and ignores `layout.fields` (header fields before the choice or trailer fields after).
  2. **Broken choice tag assumptions:** `structure.rs` hardcodes tag load/compare/store to 1 byte (`types::I8`), silently truncating `choiceBranchKey > 255` or multi-byte initiators computed in `layout.rs:421-442`, ignoring `dfdl:choiceDispatchKey`, and on encode (`L405-L407`) unconditionally overwriting `dst[tag_offset]` with `tag_val` even when the branch has no initiator (e.g., when `tag_val` came from `discriminant_counter` or `choiceBranchKey`).
  3. **Unsupported schemas accepted silently in `layout.rs`:** Implicit-length `String` silently defaults to 1 byte (`Ok(8)`, `L503`) and calendar types default to 3 bytes BCD (`Ok(24)`, `L510`); `TermKind::Sequence` skips `alignment`/`leadingSkip`/hidden-group checks; `binaryBooleanTrueRep`/`binaryFloatRep` are unchecked.
  4. **32-bit ABI UB:** `structure.rs:50-54, 318-323` declares `src_len`/`dst_len` as `types::I64` in Cranelift IR, then transmutes to `extern "C" fn(*const u8, usize, *mut u8, usize) -> i64` (`L274`, `L478`), which mismatches on 32-bit targets where `usize` is 32 bits.
  5. **Uninitialized padding/bitfield leakage on encode:** `emit_encode_field` and `emit_encode_fused_bitfields` read-modify-write existing bytes of caller `dst` without zeroing padding/alignment gaps.
- **Remediation:** Reject choices combined with outer fields (or emit `layout.fields` around the choice); validate 1-byte initiator choices strictly or implement `choiceDispatchKey` without writing synthetic tags to wire on encode; reject implicit `String`, calendar, hidden groups, and non-default float/boolean reps in `layout.rs`; use `ptr_type` for `usize` ABI params; explicitly document or zero `dst` before bitfield RMW.

---

### P1-3 [DFDL Layer Conformance — `dfdl-layers`]: Asymmetric `ByteSwapLayer`, No-Op Stubs (`AIS`, `GPS-SPS`), Unimplemented `LineFolded` Unparse, and Permissive `Base64`/`BoundaryMark` Parsing

- **Locations:**
  - [`crates/dfdl-layers/src/byteswap.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/byteswap.rs#L59-L120)
  - [`crates/dfdl-layers/src/ais.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/ais.rs#L14-L51)
  - [`crates/dfdl-layers/src/gps_sps.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gps_sps.rs#L13-L87)
  - [`crates/dfdl-layers/src/linefold.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/linefold.rs#L79-L86)
  - [`crates/dfdl-layers/src/base64.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/base64.rs#L14-L41)
  - [`crates/dfdl-layers/src/boundary_mark.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/boundary_mark.rs#L34-L81)
- **Root Cause:**
  1. `ByteSwapLayer::parse_wrap` validates length multiples and returns `LayerParseInput::InPlace` **without swapping bytes**, whereas `unparse_transform` actually swaps 2/4-byte words. Parse and unparse are completely asymmetric.
  2. `AisPayloadArmorLayer`, `GpsSpsParityLayer`, and `GpsSpsParityHowLayer` are pure no-ops (`bit_limit: None`, empty `unparse_transform`), silently accepting invalid streams instead of transforming or reporting `Unsupported`.
  3. `LineFoldedImfLayer::unparse_transform` is a documented no-op (`// Output passes through`), failing to insert CRLF+whitespace line folds at 78 characters per RFC 2822/5322.
  4. `decode_base64_mime` silently drops all non-Base64 characters (`_ => continue`) and treats `=` mid-stream as skip rather than padding termination; `Base64MimeLayer::parse_wrap` has no size cap and returns `orig_consumed_bytes: None`.
  5. `BoundaryMarkLayer` defaults unset `boundaryMark` to `"//"` (`L44`), returns `bit_limit: None` if the mark is missing (`L79`, consuming to EOF instead of raising a Parse Error), and encodes the mark as UTF-8 instead of `layerEncoding`.
- **Remediation:** Fix `ByteSwapLayer::parse_wrap` to return `Transformed` with swapped bytes; either implement AIS 6-bit armoring, GPS 30-bit parity, and IMF line folding or return explicit `DFDLError`s instead of silent no-ops; validate Base64 alphabet/padding/size limits and track `orig_consumed_bytes`; require `boundaryMark`, error when missing in stream, and honor `layerEncoding`.

---

### P1-4 [Security / Path Traversal — `dfdl-dump`]: Arbitrary File Read via Unconstrained `SchemaResolver`

- **Location:** [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L249-L282)
- **Root Cause:** `FilesystemResolver::resolve_schema` takes untrusted `xs:include`/`xs:import` `schemaLocation` attributes directly into `parent.join(rel_loc)`, `dir.join(rel_loc)`, and finally `fs::read_to_string(Path::new(location))` (`L280`) with zero canonicalization or root-directory containment checks.
- **Impact:** Processing a malicious `.dfdl.xsd` file allows probing or leaking arbitrary readable files via schema parse error diagnostics or external entity/include errors.
- **Remediation:** Canonicalize resolved paths (`fs::canonicalize`) and verify `starts_with(&canonical_root_dir)` (or an explicit allowlist of `--include-dir` roots), and remove the fallback raw `Path::new(location)` read at `L280`.

---

### P1-5 [DFDL Unparser Conformance — `dfdl-core`]: Suspension Scratch `BitWriter`s Reset Bit Offset to `0` & Ignore `child_cursor`

- **Locations:** [`crates/dfdl-core/src/kernel/unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L165-L197), [`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L610-L663), [`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L682-L702)
- **Root Cause:**
  1. `capture_sequence_tail` (`L610`) and `resolve_and_splice_suspensions` (`L682`) construct fresh `BitWriter::new(VecByteSink::new(), ...)` at bit position `0`. Any `dfdl:alignment > 1`, `trailingSkip`, or mandatory text alignment inside a suspended OVC or its trailing segment aligns relative to `0` rather than the true preceding bitstream offset. If an earlier suspended OVC has variable bit length (or an odd bit count), alignment inside `tail_writer` is permanently shifted when spliced.
  2. `sequence_member_has_output` (`L180-L182`) scans `parent.children.iter()` from index `0` rather than `self.child_cursor..`, causing false positives for trailing-empty separator suppression whenever an earlier member shared a QName with a subsequent optional member.
- **Remediation:** Track/propagate starting bit offset (or defer alignment/padding adjustments until splicing once exact prior bit counts are resolved) and restrict `sequence_member_has_output` to `parent.children.get(self.child_cursor..)`.

---

### P2-1 [Performance / Complexity — `dfdl-core`]: Quadratic Trailing-Separator Scans & Suspension State Cloning

- **Locations:** [`crates/dfdl-core/src/kernel/unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L293-L300), [`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L634-L640), [`groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L687-L695)
- **Root Cause:**
  1. On each sequence member, `unparse_sequence_members` invokes `sequence_member_has_output` over `seq.members[m_idx + 1..]`, and `sequence_member_has_output` scans `parent.children` linearly—yielding $O(M^2 \cdot N)$ time for sequences with $M$ members and $N$ children.
  2. `capture_sequence_tail` and `resolve_and_splice_suspensions` clone `active_variable_map`, `ovc_values`, `active_delimiters`, and `content_length_cache` on every suspended OVC and every suspension pass.
- **Remediation:** Precompute a suffix boolean array per sequence pass in $O(M + N)$, and avoid cloning maps across suspension retries (e.g. swap/take or copy-on-write variable frames).

---

### P2-2 [Performance / Allocations — `dfdl-core`]: Per-Field Heap Allocations in Delimited & Escaped Text Parsing

- **Locations:** [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L221-L268), [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L440-L446), [`crates/dfdl-core/src/kernel/parser/text/delim_scan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs#L75-L119)
- **Root Cause:** `read_text_payload` rebuilds `[bool; 256]` ASCII stop tables and recompiles `CompiledDelimiter` for every single delimited field (`L440-L446`, `L491-L497`), allocates multiple `Vec<u8>`/`Vec<String>` delimiter lists per escaped field (`L235-L268`), and scans escape-scheme inputs byte-by-byte via `peek_bytes` + `read_bits(8)` instead of slice scanning (`reader.peek_bytes`).
- **Remediation:** Cache compiled delimiter tables and encoded escape-scheme byte slices in `CompiledEscapeScheme` / `ResolvedProperties` at schema compile time when constant, and use slice-based `memchr`-style scanning for escape characters.

---

### P2-3 [Performance / I/O & Hashing — `dfdl-core` & `dfdl-layers`]: 8-Bit `BitWriter` Accumulator, `BitReader::rollback` Prefetch Flush, & Bitwise CRC-32

- **Locations:** [`crates/dfdl-core/src/io/bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L468-L481), [`bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L520-L526), [`bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L637-L696), [`crates/dfdl-layers/src/gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L17-L27)
- **Root Cause:**
  1. `BitWriter` still uses `bit_buf: u8` (`L524`), so unaligned multi-byte primitives or `write_bytes` loop 8 bits at a time instead of packing a `u64` accumulator like `BitReader`.
  2. `BitReader::rollback` (`L473-L478`) unconditionally zeroes `bit_buf`/`bits_in_buf` and re-seeks `source` on every failed delimiter lookahead or POU probe.
  3. `compute_crc32` (`gzip.rs:17-27`) executes an inner 8-iteration bit loop per byte (~8× slower than lookup-table CRC-32).
- **Remediation:** Upgrade `BitWriter` to a `u64` accumulator; add a fast path in `BitReader::rollback` when rolling back within the already-buffered 64-bit window; replace bitwise CRC-32 with a `const` 256-entry table (or slicing-by-8).

---

### P2-4 [Performance / Memory Layout — `dfdl-core`]: Bloated `ResolvedProperties` Struct (158 Public Fields Inline)

- **Location:** [`crates/dfdl-core/src/schema/ir/properties.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L181-L500)
- **Root Cause:** `ResolvedProperties` stores 158 public fields inline on every `CompiledTerm`, including cold property sets (`text_number_*`, `calendar_*`, `binary_packed_*`, `nillable_*`, `layer_*`). This enlarges `CompiledSchema` working sets and makes clones/moves heavier.
- **Remediation:** Group rarely used or mode-specific property sets into `Option<Box<...>>` (or shared `Arc<...>`) sub-structs for calendar, text-number, binary-decimal, and escape/layer configuration.

---

### P2-5 [DFDL / XPath 2.0 Conformance — `dfdl-core`]: `fn:substring` Rounding/Negative-Start Semantics & `valueLength` Fallback

- **Location:** [`crates/dfdl-core/src/expr/eval/functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L99-L125), [`functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L153-L219)
- **Root Cause:**
  1. `fn:substring` casts floating-point `start`/`len` directly with `*d as i64` (`L169`, truncating toward 0 instead of XPath 2.0 `fn:round` half toward $+\infty$) and clamps `start` to `1` (`L187`) *before* adding `len`—contrary to XPath 2.0 §7.4.3 (`fn:substring("12345", 0, 3)` must return `"12"`, not `"123"`, because indices are `round(start) .. round(start) + round(len)`).
  2. `dfdl:valueLength` / `dfdl:contentLength` (`L99-L125`), when invoked directly without parser/unparser length cache context, falls back to fixed binary widths (`Byte -> 1`, `Int -> 4`, etc.) even if the referenced element has `representation="text"`.
- **Remediation:** Implement XPath 2.0 `fn:round` and compute `end = round_start + round_len` prior to clamping `start >= 1`; surface an error (or consult schema/representation context) rather than assuming binary scalar byte lengths for `valueLength`/`contentLength`.

---

### P2-6 [Concurrency (`#![no_std]`) — `dfdl-core`]: `SpinMutex` Cache-Line Bouncing Under Contention

- **Location:** [`crates/dfdl-core/src/kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L142-L202)
- **Root Cause:** The `#![no_std]` `SpinMutex::lock` retries `compare_exchange_weak(false, true, ...)` on every spin iteration (`L174-L179`), forcing exclusive cache-line ownership traffic across cores under contention.
- **Remediation:** Add a read-only inner wait loop `while self.locked.load(Ordering::Relaxed) { core::hint::spin_loop(); }` before attempting `compare_exchange_weak`.

---

### P2-7 [Memory Layout Waste — `dfdl-jit`]: Non-Power-of-Two Destination Alignment Masking

- **Location:** [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L360-L361)
- **Root Cause:** `let align_mask = dst_size.saturating_sub(1); *dst_byte_cursor = dst_byte_cursor.saturating_add(align_mask) & !align_mask;` assumes `dst_size` is a power of two. For arbitrary-length strings or `hexBinary` fields (e.g., `dst_size = 5`, `7`, or `12`), `& !(dst_size - 1)` aligns to unrelated bit patterns and wastes/misaligns destination buffer space.
- **Remediation:** Compute natural alignment explicitly: `let align = if matches!(dst_size, 1 | 2 | 4 | 8) { dst_size } else { 1 };` and align with `(cursor + (align - 1)) & !(align - 1)`.

---

### P3-1 [Architecture / Maintainability]: 16 Production Files Exceed 1,000 LOC

Measured line counts across `crates/`:
- `dfdl-core/src/kernel/parser/mod.rs` (1,546), `dfdl-example/src/lib.rs` (1,489), `dfdl-regex/src/parser.rs` (1,416), `dfdl-core/src/kernel/mod.rs` (1,358), `dfdl-core/src/kernel/unparser/mod.rs` (1,266), `dfdl-core/src/expr/eval/functions.rs` (1,231), `dfdl-tests/src/tdml/runner.rs` (1,208), `dfdl-xml/src/reader.rs` (1,187), `dfdl-schema/src/compiler/schema_doc.rs` (1,141), `dfdl-schema/src/compiler/annotations.rs` (1,133), `dfdl-core/src/schema/ir/properties.rs` (1,093), `dfdl-core/src/types.rs` (1,089), `dfdl-core/src/kernel/parser/calendar/parse.rs` (1,037), `dfdl-core/src/expr/mod.rs` (1,032), `dfdl-core/src/io/bitstream.rs` (1,000).
- **Remediation:** Continue targeted module extraction (`BitReader` vs `BitWriter`, XPath string/numeric/date/DFDL function modules, `XmlReader` entity/namespace helpers, `dfdl-example` scenario splits).

---

### P3-2 [Packaging & Lint Hygiene — `dfdl-dump`]: Cross-Crate `include_str!` Coupling & Direct Slice Indexing

- **Location:** [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L20), [`lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L178-L188), [`lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L225-L230)
- **Root Cause:** `dfdl-dump` embeds schemas via `include_str!("../../dfdl-benchmark/assets/schemas/DFDLGeneralFormat*.dfdl.xsd")` (coupling CLI packaging to benchmark assets), uses `&flag["--var=".len()..]`/`&flag[2..]` direct slicing, and has two statements concatenated on line 20 (`use dfdl_core::kernel::ParserEngine;use dfdl_core::schema::ir::CompiledSchema;`).
- **Remediation:** Move built-in DFDL general-format schemas into `dfdl-schema` (or a dedicated asset module), switch to `strip_prefix`, and format line 20.

---

### P3-3 [Build Profile & Crate Lint Hygiene]

- **Locations:** [`Cargo.toml`](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml#L32), [`crates/dfdl-tests/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/lib.rs#L8-L15), [`crates/dfdl-layers/src/base64.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/base64.rs#L123-L124) (and sibling layer files)
- **Root Cause:**
  1. `[profile.release] debug = true` significantly enlarges release binaries; move DWARF retention to `[profile.profiling]`.
  2. `crates/dfdl-tests/src/lib.rs:8-15` retains crate-level `#[allow(...)]` suppressions (including `unused_imports`).
  3. Multiple layers in `dfdl-layers/src/*.rs` check redundant case-variants with `eq_ignore_ascii_case` (e.g., `"base64_mime"` and `"base64_MIME"`).

---

## 4. Prioritized Remediation Roadmap

1. **Wave 1 — Memory Safety & Test Integrity (`P0`):**
   - Fix `dfdl-jit` unaligned bitfield OOB reads/writes, cross-word shift bugs, missing signed bitfield sign-extension, and `byte_len != dst_size` store mismatches (**P0-1**, **P0-2**).
   - Remove the substring fallback in `TdmlRunner::verify_infoset`, tighten `compare_infoset_elements`, and record the true TDML pass/fail baseline (**P0-3**).
2. **Wave 2 — Core DoS, Unparser/Layer Conformance, & Security (`P1`):**
   - Guard explicit-length text `bytes.resize` with `remaining_bytes()` + `try_reserve_exact` (**P1-1**).
   - Harden `dfdl-jit` choice codegen, unsupported-schema rejection, and 32-bit `ptr_type` ABI (**P1-2**).
   - Make `ByteSwapLayer` symmetric, stop `ais`/`gps_sps`/`linefold` from acting as silent no-ops, and tighten `Base64Mime`/`BoundaryMark` error handling (**P1-3**).
   - Add canonical path containment to `dfdl-dump`'s `FilesystemResolver` (**P1-4**).
   - Propagate true bit offset in unparser suspensions and fix `sequence_member_has_output` cursor scoping (**P1-5**).
3. **Wave 3 — Throughput & Cache Optimization (`P2`):**
   - Eliminate quadratic trailing-separator checks and per-suspension state clones (**P2-1**), pre-compile/cache text delimiter & escape-scheme structures (**P2-2**), upgrade `BitWriter` to 64-bit accumulator & table CRC-32 (**P2-3**), box cold `ResolvedProperties` groups (**P2-4**), fix `fn:substring`/`valueLength` (**P2-5**), add TTAS to `SpinMutex` (**P2-6**), and fix non-power-of-two `dst_size` alignment in `dfdl-jit` (**P2-7**).
4. **Wave 4 — Structural Polish (`P3`):**
   - Split >1,000-LOC modules (**P3-1**), decouple `dfdl-dump` from `dfdl-benchmark` assets (**P3-2**), and tighten build profiles and lint suppressions (**P3-3**).
