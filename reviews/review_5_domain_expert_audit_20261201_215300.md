# 5-Domain Expert Audit Report: AI-DFDL Workspace

**Timestamp:** `2026-12-01T21:53:00+01:00`  
**Baseline Commit:** `e0b911d` (`chore/remove-unused-crates`)  
**Scope:** `dfdl-core`, `dfdl-schema`, `dfdl-jit`, `dfdl-xml`, `dfdl-regex`, `dfdl-layers`, `dfdl-tests`, `dfdl-payload-generator`, `dfdl-dump` (read-only code-verified audit; **no source files modified**)

---

## Executive Dashboard

| Expert Lens | P0 (Critical) | P1 (High) | P2 (Medium) | P3 (Low / Info) | Key Highlight |
| :--- | :---: | :---: | :---: | :---: | :--- |
| **1. Safety & Security** | 4 | 4 | 3 | — | `dfdl-jit` OOB reads/writes + `dfdl-xml` `EmptyDtd` XXE bypass + `dfdl-regex` $O(\phi^d)$ compile hang + unenforced `ResourceLimits` |
| **2. Rust Language & `#![no_std]`** | — | 2 | 2 | 1 | `SpinGuard` `Sync` soundness + reentrant `LayerRegistry` drop deadlock + 88 B unboxed `DFDLError` + `JITModule` `mmap` leak |
| **3. DFDL v1.0 & XPath 2.0** | — | 6 | 3 | — | Inverted `assert`/`discriminator` order (§9.5.1), EOF terminator bypass (§12.3.2), `bitOrder` rollback miss, OVC suspension & XPath type gaps, §8.1 scoping leak |
| **4. Compiler (`dfdl-schema` & `dfdl-jit`)** | 1 | 1 | 3 | 1 | `dfdl-jit` semantic divergence (drops fields around `choice`, unsigned bitfields, fail-open props); `dfdl-schema` namespace-dropping fallbacks & hardcoded test fixtures |
| **5. Performance & Systems** | 2 | 7 | 8 | 2 | $O(N^2)$ stream re-read in `lengthKind="pattern"`, $O(T)$ `find_term_by_name` per multi-step XPath, runtime Pest parses, per-byte delimited rollback |

### Verified Strengths
- **`#![no_std]` Discipline:** `std::` usage in `dfdl-core` (`layer.rs`, `unparser/mod.rs`) and `dfdl-regex` (`error.rs`) is strictly gated behind `#[cfg(feature = "std")]`. Workspace lint rules forbid `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects`; production suppressions in `dfdl-core`/`dfdl-xml`/`dfdl-schema`/`dfdl-regex` are confined to `#[cfg(test)]` modules.
- **No `Arc` Reference Cycles:** `LayerRegistry`, `QName`, `ResolvedProperties`, and `DfdlRegex` contain no interior-mutable reference cycles.
- **PoU Backtracking Foundations:** [`InfosetBuilder`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs#L254-L259) uses O(1) index truncation and [`VariableMap`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L112-L121) uses an undo log rather than full-map cloning at Points of Uncertainty.
- **IR Structural Sharing & TDML Rigor:** `QName` wraps `Arc<QNameInner>`, `CompiledTerm::properties` shares `Arc<ResolvedProperties>` with boxed cold property tables, and the Apache Daffodil TDML suite stands at **4,631 passed / 56 `xfailed` / 0 failed (98.8%)** with strict infoset & round-trip verification.

---

## 1. Safety Expert Review (Memory Safety, Security, DoS & Resource Bounds)

### P0-S1 (`dfdl-jit`) — Arbitrary Out-of-Bounds Memory Read/Write from Safe Rust via Unvalidated `JitRecordLayout`
- **Locations:** [`layout.rs:14-66`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L14-L66), [`structure.rs:20-23, 289-292`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L20-L23), [`compiler/mod.rs:91-98, 254-261`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L91-L98)
- **Root Cause & Impact:** `JitFieldMeta`, `JitBranchLayout`, and `JitRecordLayout` expose public fields and are passed directly to safe functions `compile_record*` / `compile_encoder*`, which emit Cranelift `load`/`store` (`unaligned_mem_flags().with_notrap()`) using unchecked field offsets while `decode`/`encode` only validate `src.len() >= min_wire_bytes` and `dst.len() >= record_size`. Safe Rust can supply `min_wire_bytes: 0, record_size: 0` with `dst_offset: 0x10000` (or `> i32::MAX`, wrapping negative via `as i32`) and read/write arbitrary memory.
- **Remediation:** Privatize `JitRecordLayout` fields (or invoke a mandatory `JitRecordLayout::validate(&self) -> JitResult<()>` at the entry of `compile_record_with_options` and `compile_encoder_with_options`) verifying every byte span fits in `0..=i32::MAX`, `min_wire_bytes`/`branch.min_wire_bytes`, and `record_size` (and `record_size >= 4` when choices exist).

### P0-S2 (`dfdl-jit`) — Out-of-Bounds Memory Access Reachable from Valid XSD Schemas
- **Locations:** [`binary.rs:18-156, 165-344, 358-493, 508-670`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L358-L493), [`layout.rs:482-556`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L482-L556), [`optimizer.rs:92-110`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L92-L110)
- **Verified Bugs (all reachable via `JitCompiler::compile(&schema, None)`):**
  1. **Over-wide enclosing loads/stores on sub-byte bitfields (`binary.rs:449-492`, `612-669`):** Un-fused sub-byte fields emit 16/32/64-bit loads and stores at `start_byte` without checking `start_byte + word_bytes <= min_wire_bytes` (e.g., a 3-byte record with 1-bit + 23-bit fields issues a 4-byte `I32` read/write past the 3-byte buffer).
  2. **Explicit `dfdl:length` > host `dst_size` (`layout.rs:487-495` vs `535-556`):** `<xs:element name="x" type="xs:unsignedByte" dfdl:length="8"/>` sets `dst_size = 1` and `wire_bit_length = 64`, emitting an 8-byte `I64` store (`binary.rs:382-388`) or arbitrary `ChunkedBytes` overwrite (`optimizer.rs:104`) into a 1-byte host slot.
  3. **Fallback `_ =>` & `I64` width mismatches (`binary.rs:53-55, 419-421, 445-447, 471-473, 491, 659`):** Unaligned `dst_size` in `{0, 3, 5, 6, 7}` hits `_ =>` (4-byte store/load), while `wire_bit_length > 32` unconditionally stores/loads `I64` (8 bytes) regardless of `dst_size`.
  4. **Shift/width condition bug (`binary.rs:449, 612`):** Checks `wire_bit_length <= 32` instead of `bit_in_byte + wire_bit_length <= 32`, saturating shift to 0 and truncating low bits; `(1u64 << wire_bit_length)` overflows when `>= 64`.
- **Remediation:** Reject scalar `wire_bit_length > dst_size * 8` or `== 0`, disallow `bit_in_byte + wire_bit_length > 64` or non-`{1,2,4,8}` unaligned host slots in `layout.rs`, gate enclosing word width on `bit_in_byte + wire_bit_length` AND `start_byte + word_bytes <= min_wire_bytes` (assembling byte-by-byte near buffer end), and dispatch host stores strictly by `1 | 2 | 4 | 8`.

### P0-S3 (`dfdl-jit`) — Choice Encoder Tag OOB Write & `as i32` Offset Wraparound
- **Locations:** [`structure.rs:404-407`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L404-L407), [`text.rs:25-95`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/text.rs#L25-L95), [`binary.rs:29, 359, 509`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L29)
- **Root Cause & Impact:** `compile_encoder_with_options` unconditionally emits a 1-byte store at `dst + tag_bit_offset / 8` after checking `dst_len >= branch.min_wire_bytes`; a 0-byte `choiceBranchKey` branch can have `branch.min_wire_bytes == tag_offset`, writing 1 byte past `dst`. Additionally, all offsets cast via `as i32` without `<= i32::MAX` checks (wrapping negative), `layout.rs` masks overflow via `saturating_add`/`saturating_mul`, and `emit_chunked_copy` unrolls `total_bytes / 8` instructions inline (JIT OOM/DoS on huge fixed lengths).
- **Remediation:** Require `tag_offset + 1 <= branch.min_wire_bytes` (emitting tag stores only for physical initiator bytes), replace `as i32` with checked `i32::try_from`, cap total layout size (reject huge chunk copies in favor of a loop or interpreter fallback).

### P0-S4 (`dfdl-jit`) — FFI ABI Width Mismatch on 32-Bit Targets
- **Location:** [`structure.rs:48-55, 274-275, 317-324, 478-479`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L48-L55)
- **Root Cause:** Cranelift function signatures declare `src_len`/`dst_len` as `types::I64`, whereas the transmuted Rust function pointers take `usize` (`extern "C" fn(*const u8, usize, *mut u8, usize) -> i64`). On 32-bit platforms this causes an ABI mismatch (UB).
- **Remediation:** Use `ptr_type` for `usize` parameters in both decoder and encoder Cranelift signatures (or pass `u64` explicitly in both).

### P1-S1 (`dfdl-xml`) — Anti-XXE `DOCTYPE` Prohibition Bypassed via `Token::EmptyDtd`
- **Location:** [`reader.rs:792-799`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs#L792-L799)
- **Root Cause & Impact:** `reader.rs` matches only `Token::DtdStart | Token::EntityDeclaration` and ignores `_ => {}`. In `xmlparser-0.13`, `<!DOCTYPE root SYSTEM "http://...">` and `<!DOCTYPE root>` (DTDs without an inline `[...]` subset) emit `Token::EmptyDtd`, bypassing the anti-XXE prohibition silently.
- **Remediation:** Reject `Token::EmptyDtd { span, .. } | Token::DtdEnd { span, .. }` in the DOCTYPE error arm and convert `_ => {}` to an exhaustive `Token` match.

### P1-S2 (`dfdl-regex`) — Exponential Compile-Time Hang ($O(\phi^d)$) on Nested Lookbehinds
- **Location:** [`dfdl-regex/src/compiler.rs:239-269, 583-590`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs#L239-L269)
- **Root Cause & Impact:** `validate_lookbehinds` calls `compute_lookbehind_bounds`, whose `AstNode::Lookaround` arm calls `validate_lookbehinds` again. Nesting 60 lookbehinds (~240 bytes, under `DEFAULT_MAX_NESTING_DEPTH = 64`) explodes to $F(60) \approx 1.5 \times 10^{12}$ calls during `DfdlRegex::new()` (CPU hang).
- **Remediation:** Remove the redundant `validate_lookbehinds` call inside `compute_lookbehind_bounds` and pass/cache computed bounds in a single pass.

### P1-S3 (`dfdl-regex`) — Unbounded Backtrack Heap Growth & Uncharged Lookbehind/Backref CPU
- **Locations:** [`vm.rs:350-463, 582-619, 675-768`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L350-L463), [`dfdl-regex/src/lib.rs:58`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L58), [`checks.rs:92, 94, 298-304`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L92-L94), [`properties.rs:1257`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1257)
- **Root Cause & Impact:** `backtrack_stack`, `undo_log`, and `atomic_stack` grow without caps or `try_reserve` (potentially >1 GiB before `DEFAULT_MAX_STEPS = 32_000_000` trips); `collect_lookbehind_starts` scans up to 65,536 chars for 0 steps; `eval_backref` compares arbitrary capture slices for 1 step; `dfdl-core` wrappers in pattern asserts/discriminators and facet validation swallow `StepLimitExceeded` as `false` instead of raising `ImplementationLimit`.
- **Remediation:** Cap VM stack lengths using `try_reserve`, charge step budget proportionally in `collect_lookbehind_starts` and `eval_backref`, and propagate `MatchError` via `try_*` regex methods in `dfdl-core`.

### P1-S4 (`dfdl-core` / `dfdl-schema` / `dfdl-jit`) — `ResourceLimits` Largely Unenforced + Unbounded Call-Stack Recursion
- **Locations:** [`limits.rs:10-25`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/limits.rs#L10-L25), [`expr/parser.rs:31-240`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs#L31-L240), [`parser/mod.rs:399, 726`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L399), [`unparser/mod.rs:295`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L295), [`layout.rs:221-480`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L221-L480)
- **Root Cause & Impact:** `max_array_occurrences`, `max_infoset_nodes`, `max_backtrack_bytes`, `max_expression_work`, and `max_schema_bytes` are not wired into runtime/compiler checks, allowing wire-controlled `occursCount` (e.g., `0xFFFF_FFFF` on 0-bit/IVC items) or oversized inputs to OOM. Additionally, `build_expr`, `parse_term`, `unparse_term`, and `JitRecordLayout::flatten_term` lack recursion depth limits (stack overflow DoS).
- **Remediation:** Enforce all `ResourceLimits` fields in compiler, `InfosetBuilder`, `ParserEngine`, and `UnparserEngine`; add explicit recursion depth/cycle guards to `build_expr` (+ `pest::set_call_limit`), `parse_term`, `unparse_term`, and `flatten_term`.

### P2-S1 (`dfdl-xml`) — Unenforced `XmlReaderLimits`
- **Locations:** [`xml/src/limits.rs:9-20`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/limits.rs#L9-L20), [`xml/src/reader.rs:496, 622-706`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs#L496)
- **Root Cause:** `max_attributes` is checked only after buffering all `raw_attrs` and excludes `xmlns:*` declarations; `max_token_length` only checks prefix/local names (ignoring attribute values, text, CDATA, comments); `max_entity_expansion_bytes` is unused.
- **Remediation:** Enforce `max_attributes` incrementally across both attributes and namespace bindings, and enforce `max_token_length` / `max_entity_expansion_bytes` on attribute values and text/CDATA/comment content.

### P2-S2 (`dfdl-layers`) — GZIP Limit Not Budgeted Across Repetitions & Fallible Allocation Gaps
- **Location:** [`gzip.rs:13, 61-74, 153-186`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L13)
- **Root Cause:** Single-invocation decompression is capped at `MAX_GZIP_DECOMPRESSED_BYTES = 64 MiB`, but repeated/nested GZIP layers are not bounded by a shared `ResourceLimits` budget, and `decompressed.extend_from_slice` / `InflateState::new_boxed` omit `try_reserve`.
- **Remediation:** Thread `ResourceLimits` into `LayerParseContext` and use `try_reserve` for output growth.

### P2-S3 (`dfdl-core`) — BCD Saturation/Wraparound & Framing Skips > 64 Bits
- **Locations:** [`binary.rs:422-426, 485-493`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L422-L426), [`parser/mod.rs:755, 772, 1556`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L755), [`element/mod.rs:433`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L433)
- **Root Cause:** BCD decoding uses `saturating_mul`/`saturating_add` and casts `val as i64` (wrapping `> i64::MAX` negative instead of erroring); alignment/skip framing calls `read_bits(skip_bits)` (capped at 64 bits) instead of `skip_bits(skip_bits)`.
- **Remediation:** Use `checked_mul`/`checked_add`/`i64::try_from` in BCD parsing and switch skip/alignment calls to `self.reader.skip_bits(skip_bits)?`.

---

## 2. Rust Expert Review (Soundness, Ownership, Idioms & `#![no_std]`)

### P1-R1 (`dfdl-core`) — `SpinGuard<'a, T>` Latent `Sync` Unsoundness & Reentrant Drop Deadlock
- **Location:** [`layer.rs:143-204, 240-244`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L143-L204)
- **Root Cause:** Under `#[cfg(not(feature = "std"))]`, `SpinMutex<T>` implements `Sync` for `T: Send`, while `SpinGuard<'a, T>` holds `&'a SpinMutex<T>` with no `PhantomData<&'a mut T>` / `!Sync` guard; if ever used with `T: Send + !Sync`, `&SpinGuard` allows concurrent `&T` sharing (UB). Separately, `set_global_registry` drops the replaced `Arc<LayerRegistry>` while holding `GLOBAL_REGISTRY_STATE`'s lock — any `Layer::drop` touching the registry deadlocks.
- **Remediation:** Add `_marker: core::marker::PhantomData<(&'a mut T, *const ())>` to `SpinGuard<'a, T>` (or bound `Sync` on `T: Sync`) and swap/drop the old `Arc<LayerRegistry>` outside the lock scope.

### P1-R2 (`dfdl-core`) — `DFDLError` ~88-Byte Inline Layout & Allocation Overhead
- **Locations:** [`error.rs:38-85, 142`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs#L38-L85), [`source.rs:26-43, 127-145`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/source.rs#L26-L43), [`util.rs:20-65`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L20-L65)
- **Root Cause:** `DFDLError` stores `DFDLErrorKind`, `ErrorMessage` (32 B), and `Option<SourceLocation>` (48 B) inline (~88 B), enlarging every `DFDLResult<T>` across hot I/O/expression paths. Many call sites also double-allocate via `DFDLError::new(kind, &alloc::format!(...))` or use `DFDLError::new` for static string literals, and `core::error::Error` is not implemented.
- **Remediation:** Box the cold error payload (`DFDLError(Box<DFDLErrorInner>)`), add `DFDLError::new_owned(kind, String)`, convert static-literal sites to `DFDLError::new_static`, and implement `core::error::Error`.

### P2-R1 (`dfdl-jit`) — Permanent `mmap` Memory Leak in `JitDecoder` / `JitEncoder`
- **Location:** [`dfdl-jit/src/compiler/mod.rs:52-61, 215-224`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L52-L61)
- **Root Cause:** `cranelift_jit::JITModule` leaks executable `mmap` allocations on `Drop` unless `unsafe { module.free_memory() }` is called explicitly; neither `JitDecoder` nor `JitEncoder` invokes `free_memory()` when dropped.
- **Remediation:** Hold `module: Option<JITModule>` and call `free_memory()` inside `Drop` on both types.

### P2-R2 (`dfdl-core`) — Recursion/Path Stack Leaks on Early `?` & Direct Slicing
- **Locations:** [`eval/mod.rs:51-159, 747-760`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L51-L159), [`unparser/mod.rs:781-795`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L781-L795)
- **Root Cause:** `ExprContext::depth` increments before `?` returns without decrementing on error, `eval_prop_str_with_ctx` resets `depth` to `0`, line 747 uses direct slice indexing `&trimmed[1..]` despite workspace `indexing_slicing = "deny"` checks, and `unparser/mod.rs:781` pushes `path_stack` before an early `return Err(...)` at line 794.
- **Remediation:** Guard `depth` and `path_stack` pops with RAII guards or explicit error cleanup, propagate `c.depth + 1` in `eval_prop_str_with_ctx`, and replace `&trimmed[..]` with `.get(..)`.

### P3-R1 — Crate & XML Hygiene
- **Locations:** [`crates/dfdl-schema/Cargo.toml:11`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/Cargo.toml#L11) (`std = []` omits `"dfdl-core/std"`, `"dfdl-xml/std"`), [`xml/src/reader.rs:331, 422, 691-702`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs#L691-L702) (`xmlns` entity-decoded `Cow::Owned` is dropped; `&#0;`/C0 control chars accepted), [`jit/src/compiler/mod.rs:193-203, 319-335`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L193-L203) (`get_value`/`set_value` do not validate `field.simple_type` against `T`).

---

## 3. DFDL v1.0 Expert Review (Specification Conformance)

### P1-D1 — DFDL §9.5.1 Statement Order Inverted (`assert` Before `discriminator`)
- **Locations:** [`occurrence.rs:73-81, 181-188, 1089-1099`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L73-L81), [`parser/mod.rs:1137-1152, 1304-1309, 1495-1500, 1520-1540, 1643-1650`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1137-L1152)
- **Root Cause & Spec Impact:** Across elements, sequences, choices, and group refs, `dfdl:assert` runs **before** `dfdl:discriminator`. Under DFDL v1.0 §9.5.1, `dfdl:discriminator` must run before `dfdl:assert` of the same `testKind`: if a choice branch fails an assert after its discriminator would pass, the Point of Uncertainty fails to discriminate and wrongly backtracks. In addition, `parser/mod.rs:1147-1152` calls `evaluate_discriminator` on a **failed** sequence (`seq_res.is_err()`).
- **Remediation:** Evaluate discriminators before asserts at all 7 sites and remove discriminator evaluation on failed sequence parses.

### P1-D2 — DFDL §12.3.2 Final Terminator Silently Ignored at EOF
- **Locations:** [`parser/mod.rs:1128-1135, 1507-1514`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1128-L1135), [`occurrence.rs:853-863`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L853-L863)
- **Root Cause & Spec Impact:** Sequence/choice terminator tolerance uses `term.properties.document_final_terminator_can_be_missing || self.enclosing_complex_elements.is_empty()`. Because `enclosing_complex_elements` only tracks explicit/prefixed/pattern complex parents, **any** schema with `lengthKind="implicit"`/`"delimited"` root silently accepts missing terminators at EOF even when `dfdl:documentFinalTerminatorCanBeMissing="no"` (DFDL §12.3.2 violation, observed in `NumSeq_10`).
- **Remediation:** Remove `|| self.enclosing_complex_elements.is_empty()` and check true document-end status rather than bounded parent EOF.

### P1-D3 — Incomplete Speculative Backtracking State Restoration
- **Locations:** [`bitstream.rs:508-520`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L508-L520), [`parser/mod.rs:779-791, 1348-1479, 1759-1788`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1348-L1479)
- **Root Cause & Spec Impact:** `Checkpoint` omits `bit_order` (mutated `set_bit_order` leaks across failed choice branches); choice rollback ignores `self.warnings` and skips `pou_stack.pop()` on fatal errors (`L1448-1450`); tentative sequence member parsing (`L1759-1788`) rolls back `reader`/`builder` while omitting `active_variable_map`, `validation_errors`, `in_scope_delimiters`, and `in_scope_terminators`.
- **Remediation:** Store `bit_order` in `Checkpoint` and introduce a unified RAII/explicit `ParserCheckpoint` covering all parser state.

### P1-D4 — Unparser Suspension Model & Layered Sequence Gaps
- **Locations:** [`unparser/groups.rs:456-460, 540-642, 738-848`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L540-L642), [`unparser/mod.rs:318-321, 526-605, 690-701, 719-740`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L526-L605), [`suspensions.rs:218-256`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs#L218-L256), [`bitstream.rs:647-652`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L647-L652)
- **Verified Gaps:**
  1. **Infoset-present OVCs never suspend:** Forward-ref `SuspendedOvc` only runs in `children_count == 0` (`groups.rs:595-641`), failing round-tripped infosets that already carry the OVC node (`groups.rs:738-848`).
  2. **Variable-length OVCs corrupt downstream alignment:** `tail_base_bit` uses `fixed_term_bit_width(...).unwrap_or(0)`, shifting downstream alignment calculations whenever a deferred OVC has text/variable width; `BitWriter::is_byte_aligned` (`bitstream.rs:650-652`) also ignores `bit_offset_base % 8`.
  3. **Sequence-local suspension resolution:** Unresolved suspensions do not bubble to enclosing sequences/root (DFDL §20), blocking cross-subtree forward references (`header/len` -> `../../body`).
  4. **Silent expression errors (`suspensions.rs:226-247`, `groups.rs:456-460`):** Failed runtime property expressions silently serialize the literal `"{ ... }"` source text.
  5. **Layered sequence early return (`unparser/mod.rs:526-568`):** Returns before `terminator`, `trailingSkip`, and `pop_new_variable_instances` (`L738`), and skips `unparse_sequence_members` separators/suspensions.
  6. **Explicit `choiceLength` padding (`unparser/mod.rs:690-701`):** Hardcodes MSBF bit ordering and raw `fill_byte` instead of `fill_byte_value` + bit-order-aware padding.
- **Remediation:** Unify OVC suspension across `children_count == 0` and `> 0`, elevate the suspension queue to document scope with deferred alignment anchors, propagate runtime property expression errors, and fix layered-sequence framing/NVI cleanup.

### P1-D5 — XPath 2.0 Type System & Arithmetic Semantics
- **Locations:** [`operators.rs:166-188, 227-231, 262-521, 564-643, 725-729, 815`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L166-L188), [`eval/mod.rs:54-70, 99-152`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L54-L70)
- **Verified Gaps:** `UnsignedLong(n)` coerces to `Long(n as i64)` (wrapping `> i64::MAX` negative); `Float` prematurely promotes to `Double`; `Decimal` uses `f64` (losing exact decimal precision); `integer div integer` yields `Long`/`Double` instead of `xs:decimal`; float `mod 0.0` errors instead of `NaN`; `idiv` saturates via `as i64`; `coerce_numeric` silently parses strings as numbers; `eval_cmp` falls back to `value_to_i64` (`0`), allowing incompatible types (`xs:string` vs `xs:date`) to compare without `TypeError`; `IfThenElse` vs `and`/`or` vs `fn:not` disagree on EBV (`"false"`/`"0"`).
- **Remediation:** Implement exact XPath 2.0 numeric promotion & decimal arithmetic (`i128`/scaled decimal), preserve `xs:unsignedLong`/`xs:float`, raise `TypeError` on invalid operand combinations, and unify EBV per XPath 2.0 §2.4.3.

### P1-D6 — DFDL §8.1 Property Scoping Leakage & `is_inheritable()` vs `merge_parent()` Divergence
- **Locations:** [`groups.rs:38-58`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L38-L58), [`complex_type.rs:88-105, 181-198`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L88-L105), [`keys.rs:406-431`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs#L406-L431), [`store.rs:375-428`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/store.rs#L375-L428), [`scope.rs:45-89`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/scope.rs#L45-L89)
- **Root Cause & Spec Impact:** Local element properties leak into child sequences/choices via `parent_props`, and `groups.rs:44-54` overwrites child `ignoreCase`/`encodingErrorPolicy` from `parent_props`, violating DFDL §8.1 lexical scoping. Simultaneously, `PropertyKey::is_inheritable()` marks 13 non-inheritable properties (`Length`, `LengthKind`, `Representation`, `FillByte`, etc.) as inheritable while `merge_parent()` excludes them, causing validation passes and lowering to disagree.
- **Remediation:** Pass lexical document defaults rather than parent component properties down the term tree, and make `is_inheritable()` / `merge_parent()` use a single authoritative rule.

### P2-D1 — Escape Scheme Parser (`escapeBlock` Trailing Data & Byte-by-Byte Multi-Byte Reads)
- **Location:** [`read_payload.rs:325-382, 450-522`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L325-L382)
- **Root Cause:** After `escapeBlockEnd` is matched, execution falls through to the unescaped loop and consumes arbitrary trailing bytes until delimiter (instead of permitting only trailing pad characters before delimiter); both escape loops advance by `read_bits(8)`, splitting UTF-8/UTF-16/UTF-32 code units.

### P2-D2 — XPath `parent::name` Semantics & `valueLength`/`contentLength` Matching
- **Locations:** [`navigation.rs:286-321, 447-485`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L447-L485), [`eval/mod.rs:162-450`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L162-L450)
- **Root Cause:** `parent::name` falls back to siblings or global schema terms (`sch.find_term_by_name`) when parent doesn't match; `eval/mod.rs:434-437` matches `enclosing_lengths` via `.ends_with(name)`; function dispatch ignores namespaces; `calc_elem_value_length` estimates complex lengths without separators/alignment/encoding width.

### P2-D3 — Pattern Discriminator Matches Infoset Value, Unaligned 256 B Cap & Substring SDE Downgrade
- **Location:** [`checks.rs:239-245, 258-307`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L239-L307)
- **Root Cause:** Pattern discriminator matches against `raw_text_peek` OR existing infoset `text_to_match`, caps unaligned peeks at 256 bytes, and downgrades `SchemaDefinition` errors containing `"does not exist"` into recoverable failures.

---

## 4. Compiler Expert Review (`dfdl-schema` Frontend, IR & `dfdl-jit` Backend)

### P0-C1 (`dfdl-jit`) — Semantic Divergence Between JIT Backend and Reference Interpreter
- **Locations:** [`structure.rs:108-240, 377-444`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L108-L240), [`layout.rs:159-219, 235-249, 395-532`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L159-L219), [`binary.rs:18-494`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L18-L494), [`optimizer.rs:96-109`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L96-L109)
- **Verified Bugs:**
  1. **Fields around `xs:choice` dropped:** `structure.rs:108, 377` returns immediately if `!layout.choice_branches.is_empty()`, ignoring all `layout.fields` before/after the choice on both decode and encode.
  2. **Signed sub-byte integers never sign-extended:** `JitFieldMeta::is_signed` (`layout.rs:31`) is written but never read in codegen (`-1` in 5-bit `xs:byte` decodes as `31`).
  3. **Odd-byte aligned integers (3/5/6/7 B) corrupted:** Routed to raw `ChunkedBytes` copy with no byte swap or sign/zero extension.
  4. **Little-endian sub-byte bitfields misaligned:** `binary.rs:27-28, 60-67, 424-430` skips `bswap` on LE hosts and shifts using BE bit numbering.
  5. **Fail-open lowering (`layout.rs`):** Dynamic expression `length` silently falls back to implicit widths; `check_common_unsupported_props` ignores `choice_dispatch_key`, `fill_byte`, non-IEEE `binary_float_rep`, `binary_boolean_*_rep`, `binary_calendar_rep` (copies raw bytes as "BCD"), `text_pad_kind`/`text_trim_kind`, and `Sequence`/`Choice` alignment; `GroupRef` skips property checks entirely; choice branches lacking initiators get synthetic raw-byte discriminant tags.
- **Remediation:** Enforce a strict closed-world allowlist in `JitRecordLayout::from_schema` rejecting any unsupported property/shape with `JitError::UnsupportedSchema`, implement arithmetic sign extension for `is_signed` bitfields, and lower surrounding `layout.fields` around choice dispatches.

### P1-C1 (`dfdl-schema` / `dfdl-core`) — Namespace-Dropping & Case-Insensitive Resolution Fallbacks
- **Locations:** [`lower/mod.rs:196-207, 241-288, 353-369, 513-679`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L241-L288), [`xsd_ast.rs:469-510`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L469-L510), [`type_resolution.rs:40-64`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L40-L64), [`complex_type.rs:114-158`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L114-L158), [`types.rs:165-195`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L165-L195)
- **Root Cause:** Root lookup chains 5 fallbacks where steps 3–4 strip explicit namespaces and step 5 uses `eq_ignore_ascii_case`; `find_named_*_type` and `xs:element/@ref` fall back to local-name-only lookup when an explicit namespace misses; transitive `simpleType` resolution uses the element's `in_scope_namespaces` rather than the defining type's map; `QName::parse("{}local")` sets `Some(Namespace(""))` instead of `None`; variable deps and duplicate defs match only `local_name`.
- **Remediation:** Enforce strict QName namespace resolution, report ambiguity SDEs for unprefixed collisions across namespaces, remove case-insensitive root matching, and fix `QName::parse("{}local")`.

### P2-C1 (`dfdl-schema`) — Hardcoded Fixture Names, Fabricated Locations & Substring Type Guessing
- **Locations:** [`lower/mod.rs:386-393`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L386-L393), [`validation.rs:213-288`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/validation.rs#L213-L288), [`schema_doc.rs:412-420`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L412-L420)
- **Root Cause:** Special-cases `ivc_26` (`"... (Placeholder)"`) and `../foo/bar` / `"Location line 76"`, tracks element types in a flat global map (`BTreeMap<local_name, Vec<DfdlSimpleType>>` that falsely rejects valid same-named elements in different complex types), and guesses union member bases via substring `.contains("int") || .contains("digit")`.
- **Remediation:** Replace ad-hoc fixture checks with general semantic rules, scope polymorphic expression checks per reachable parent path, and defer union member type resolution to lowering.

### P2-C2 (`dfdl-schema`) — Infinite Loop on Cyclic `simpleType` & Silent Depth-64 Dummy IR Fabrication
- **Locations:** [`validation.rs:60-86`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/validation.rs#L60-L86), [`element/mod.rs:47-61`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/mod.rs#L47-L61), [`groups.rs:27-36, 623-632`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L27-L36), [`complex_type.rs:134-158`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L134-L158)
- **Root Cause:** Unbounded `while let` over `simpleType` bases in `validation.rs` hangs on cycles; `depth >= 64` in element/group lowering silently emits empty dummy `Sequence`/`Choice`/string `Element` IR nodes instead of returning `SchemaDefinition` or `ImplementationLimit`.

### P2-C3 (`dfdl-core` / `dfdl-schema`) — Silently Swallowed Compile-Time Errors & Misclassified Variable Errors
- **Locations:** [`builder.rs:261-343`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L261-L343), [`compiler.rs:391, 430-432`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs#L391), [`lower/mod.rs:88-98, 211-229`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L88-L98)
- **Root Cause:** `.ok()` discards expression/regex compile failures during `add_term_with_props`; `set_permissive_namespaces(true)` disables undeclared-prefix checks; `doc_formats` and `target_root.is_some()` `defineFormat` errors are swallowed; unparsable variable default expressions are mislabeled as circular definitions.

### P3-C1 — IR Builder Lookup Complexity & `unqualifiedPathStepPolicy` Default
- **Locations:** [`builder.rs:104-111, 363-374`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L104-L111), [`lower/mod.rs:416-426`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L416-L426) (`terms` linear scans in builder; `PreferDefaultNamespace` default diverges from `NoNamespace` when unspecified on schemas with `targetNamespace`).

---

## 5. Performance & Systems Architecture Review

### P0-P1 — Quadratic $O(N^2)$ Stream Re-Read & Allocation Blowup in `lengthKind="pattern"`
- **Location:** [`checks.rs:643-684`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L643-L684)
- **Verified Evidence:** On every element occurrence with `lengthKind="pattern"`, the parser reads the **entire remaining stream** (up to 1 MiB) 1 byte at a time, rolls back `reader`, decodes the full buffer into a `String`, and builds `offsets: Vec<usize>` (up to 8 MiB) — only to match a prefix at byte 0 and discard everything. Also falsely fails inputs >1 MiB.
- **Optimization:** Use exponentially growing lookahead slices (`64 B -> 512 B -> 4 KiB -> ...`) via zero-copy `reader.peek_bytes`, and borrow `&str` directly without `offsets` for UTF-8/ASCII streams.

### P0-P2 — $O(T)$ Linear Schema Scan on Every Multi-Step XPath Expression
- **Locations:** [`navigation.rs:634-661, 714-742`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L714-L742), [`schema.rs:181-187`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L181-L187)
- **Verified Evidence:** Any path not matching single-step `[step]` (`../sibling`, `../../field`, `/root/field`) runs `CompiledSchema::find_term_by_name` (`self.terms.iter().find(...)`) on every resolved value purely to read `truncate_specified_length_string`.
- **Optimization:** Precompute `has_any_truncate_specified_length_string: bool` on `CompiledSchema`, index terms in a name lookup map, and extend the `resolve_path` fast path to handle `../sibling` directly from `builder.stack`.

### P1-P1 — Heavy Allocation & Double Path Evaluation During Speculative Choice Backtracking
- **Locations:** [`checks.rs:184-236, 312-361`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L184-L236), [`parser/mod.rs:1465-1468`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1465-L1468)
- **Optimization:** Suppress AST path cloning, second expression re-evaluation, and diagnostic string formatting when rejecting a speculative PoU branch unless all choice alternatives fail.

### P1-P2 — Residual Runtime Pest Parsing (`parse_expr`) on Hot Paths
- **Locations:** [`navigation.rs:541-542`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L541-L542) (indexed path predicates), [`unparser/groups.rs:448-461`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L448-L461) (sequence separators passed as `&str`), [`checks.rs:318, 323, 428, 433`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L318), [`framing.rs:159, 311`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L159), [`eval/mod.rs:749`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L749)
- **Optimization:** Pre-compile `PathStep::predicate_ast`, pass `Option<&DfdlProp<String>>` for sequence separators, and pre-compile assert/discriminator failure `message` ASTs.

### P1-P3 — Non-Simple-ASCII Delimited Text Scanning (`O(N * D * A)` Checkpoint/Rollback + Per-Element Compilation)
- **Locations:** [`read_payload.rs:108-129, 325-382, 566-587`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L566-L587), [`delim_scan.rs:119-164`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs#L119-L164), [`delimiters/scanning.rs:697-738`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L697-L738), [`bitstream.rs:516-533`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L516-L533)
- **Verified Evidence:** Delimiters containing `%NL;`, `%WSP*;`, `%SP;`, multi-alternatives, or EBCDIC/ISO-8859-1 disable `build_ascii_stop_table` and fall back to compiling delimiters per occurrence and scanning 1 byte at a time with `checkpoint()` + `read_bits(8)` + `rollback()` (zeroing the 64-bit bit buffer on every byte).
- **Optimization:** Cache `CompiledDelimiter` in IR, expand `build_ascii_stop_table` to `%NL;`/`%WSP*;`/entity/single-byte encodings, and inspect `peek_bytes` directly on aligned streams.

### P1-P4 — Double Copy per Text Scalar & 4 KiB Decode per Pattern Check
- **Locations:** [`read_payload.rs:23, 50-54, 601-604`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L601-L604), [`parse_scalar.rs:22-30, 810-832`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L810-L832), [`checks.rs:68-89, 273-295`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L68-L89)
- **Optimization:** Reuse `bytes` via `String::from_utf8` (and skip returning raw `Vec<u8>` except for `HexBinary`), and borrow zero-copy `&str` windows for UTF-8/ASCII pattern asserts/discriminators.

### P1-P5 — `dfdl-regex` Scratch Clones, Scratchless Facet Validation & Backtracking-Only VM
- **Locations:** [`vm.rs:168, 218, 273-500`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L168), [`properties.rs:1230-1257`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1230-L1257)
- **Optimization:** Return `Copy` `(usize, usize)` spans without cloning `f.slots` when capture groups aren't requested, thread parser `RegexScratch` through `validate_value_all`, and add a linear-time Thompson NFA / PikeVM tier for regular patterns without backrefs/lookarounds.

### P1-P6 — `measure_element_content_bits_with_cache` Buffer Materialization & Cache Clones
- **Location:** [`unparser/element/validation.rs:945-982`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs#L945-L982)
- **Optimization:** Replace `VecByteSink` with a zero-alloc `CountingByteSink` and share `&RefCell<ContentLengthCache>` + checkpointed `VariableMap` instead of cloning.

### P1-P7 — Schema Compiler $O(T^2)$ Property Interning & Deep AST Subtree Cloning
- **Locations:** [`builder.rs:104-111`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L104-L111), [`validation.rs:147, 193-215, 446-515`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/validation.rs#L147)
- **Optimization:** Hash-index `interned_props` and eliminate deep `.clone()` calls in read-only AST validation traversals.

### P2 & P3 Additional Performance Opportunities
- **Bitstream (`P2`):** Upgrade `BitWriter` from `u8` to a `u64` shift accumulator, add `#[inline]` on `SliceByteSource`/`VecByteSink` hot methods, chunk unaligned `BitReader::read_bytes`, and keep intra-window `rollback` in the accumulator ([`bitstream.rs:65, 442-533, 576, 725-768`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L508-L533)).
- **Infoset & Values (`P2`):** Reduce `InfosetElement::try_add_child` first-child `try_reserve(24)` (~2.3 KiB/element) using sequence child count ([`infoset/tree/mod.rs:96-101`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs#L96-L101)), pack `StepTarget` ([`types.rs:286-362`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L286-L362)), and bypass string formatting on numeric `DfdlSimpleType::coerce_value` ([`value.rs:162-193`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs#L162-L193)).
- **Schema/Parser Hot Lookups (`P2`):** Precompute `term_requires_representation`, `term_has_required_zero_repr_work`, and `parent_term` ([`schema.rs:277-362`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L277-L362), [`element/mod.rs:1027-1037`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L1027-L1037)), cache `CompiledDelimiter` in `match_literal_delimiter` ([`scanning.rs:615-668`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs#L615-L668)), bulk-read explicit UTF-16/UTF-32 ([`read_payload.rs:139-180`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L139-L180)), and borrow `global_format` in [`groups.rs:55-56, 651-652`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L55-L56).
- **JIT Backend (`P2`):** Skip redundant RMW `load`/`bswap` in `emit_encode_fused_bitfields` when bits cover the full word ([`binary.rs:180-342`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/binary.rs#L180-L342)), use `br_table` for encoder choice dispatch ([`structure.rs:385-425`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L385-L425)), allow aligned fields inside `FusedBitfields` windows ([`optimizer.rs:124-129`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L124-L129)), and replace $O(F)$ field-name lookup on `get_value`/`set_value` ([`jit/src/compiler/mod.rs:175-186, 286-314`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L175-L186)).
- **Layers & Facets (`P2`/`P3`):** Avoid `9x` `unfold_imf` allocation when no folds exist ([`linefold.rs:16-49`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/linefold.rs#L16-L49)), stream CRC-32 during `gzip_decompress_with_limit` ([`gzip.rs:50-58, 153-186`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L50-L58)), use `chunks_exact_mut` in [`byteswap.rs:13-29`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/byteswap.rs#L13-L29), and binary-search sorted enumerations ([`properties.rs:1273-1275`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1273-L1275)).

---

## 6. Prioritized Remediation Roadmap

1. **Wave 1 — Memory Safety & Security (`P0` + `P1` Safety/Rust):**
   - Fix all `dfdl-jit` OOB loads/stores (`P0-S1..S4`, `P0-C1`) and add strict layout validation + `Drop` (`free_memory`).
   - Block `Token::EmptyDtd` in `dfdl-xml` (`P1-S1`), eliminate `O(\phi^d)` lookbehind validation in `dfdl-regex` (`P1-S2`), cap/charge regex VM steps & stacks (`P1-S3`), wire `ResourceLimits` & recursion limits (`P1-S4`), and fix `SpinGuard`/`set_global_registry` (`P1-R1`).
2. **Wave 2 — DFDL v1.0 & Compiler Correctness (`P1` DFDL & Compiler):**
   - Fix §9.5.1 discriminator-before-assert ordering (`P1-D1`), §12.3.2 EOF final terminator (`P1-D2`), complete `ParserCheckpoint` including `bitOrder` (`P1-D3`), global unparser OVC suspensions & layered sequences (`P1-D4`), XPath 2.0 `unsignedLong`/`decimal`/`float` semantics (`P1-D5`), §8.1 scoping + strict QName matching (`P1-D6`, `P1-C1`).
3. **Wave 3 — Hot-Path Performance (`P0`/`P1` Performance):**
   - Progressive lookahead in `lengthKind="pattern"` (`P0-P1`), `CompiledSchema` name index + fast `../sibling` path (`P0-P2`), unboxed `DFDLError` (`P1-R2`), lazy PoU choice errors (`P1-P1`), pre-compiled ASTs (`P1-P2`), stop-table & cached `CompiledDelimiter` scanning (`P1-P3`), zero-copy `bytes -> String` + `CountingByteSink` (`P1-P4`, `P1-P6`), regex scratch spans & NFA tier (`P1-P5`).
4. **Wave 4 — Architecture & Hygiene (`P2`/`P3`):**
   - Cleanup hardcoded compiler fixtures/line numbers (`P2-C1`), depth-64 error returns (`P2-C2`), swallowed builder errors (`P2-C3`), escape-scheme & `parent::` edge cases (`P2-D1..D3`), `BitWriter` u64 accumulator, `try_add_child` sizing, and JIT encoder `br_table`.
