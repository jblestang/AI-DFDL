# Multi-Expert Code Tree Audit — Software Architecture, DFDL 1.0 Semantics & Performance

**Timestamp:** `2026-11-30 07:42:41 +01:00`  
**Scope:** Full workspace audit across `crates/` (`228` `.rs` files, `109,843` LOC indexed across `249` repo files in `graft`)  
**Review Perspectives:** Senior Software Engineer · DFDL 1.0 Specification Expert · Performance / Low-Latency Systems Expert

---

## 1. Executive Verdict

The workspace demonstrates strong systems discipline (`#![no_std]` + `alloc` core, minimal and well-isolated `unsafe`, zero `TODO`/`FIXME`/`HACK` debt markers, workspace-wide `unwrap`/`expect`/`panic`/`indexing_slicing`/`arithmetic_side_effects` lint denials). At the same time, our direct inspection uncovered **1 P0 build-breaking duplicate module**, **several P1 correctness/security/spec gaps** (most notably in `dfdl-layers` gzip handling, `dfdl-jit` tag/branch lowering, BCE calendar math, and `dfdl-tests` TDML runner leniency), and **high-leverage P1/P2 performance bottlenecks** in schema AST lookups, unparser `ovc_values` formatting / prefixed complex buffering, regex lookaround scratch allocations, and bit-reader refill loops.

---

## 2. Strengths Observed

- **Safety & Determinism Hygiene:** Across `crates/*/src/`, `unsafe` appears only in two tightly bounded areas: [`SpinMutex`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L143-L202) (only compiled when `not(feature = "std")`) and the Cranelift JIT trampoline/unaligned accessors in [`compiler/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L51-L364) and [`compiler/structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L274-L480), both annotated with safety invariants and guarded by primitive `JitScalar` sealing.
- **Zero Technical-Debt Markers in Production Code:** Only one literal string (`"TODO"`) exists in `crates/dfdl-core/src/kernel/unparser/tests.rs:194`; no `TODO`/`FIXME`/`HACK`/`XXX` comments were found in `crates/*/src/`.
- **Recent Hot-Path Architecture Improvements Verified in Tree:**
  - `BTreeMap` indexing inside `PropertyStore` (`dfdl-core/src/expr/properties/store.rs`).
  - Pre-compiled `CompiledDelimiter` tokens in [`schema/ir/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/mod.rs#L1-L27) and `delimiter.rs`.
  - Streaming panic-free XML tokenizer with checked arithmetic and BOM handling in [`dfdl-xml/src/reader.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs#L1-L120).

---

## 3. Critical & High-Priority Findings (P0 / P1)

### P0 — Build Blocker: Ambiguous Duplicate `delimiters` Module (Verified Failing)
- **Location:** [`crates/dfdl-core/src/kernel/parser/delimiters.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters.rs) (`1,857` lines / `81,582` bytes) vs [`crates/dfdl-core/src/kernel/parser/delimiters/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs)
- **Observed Behavior:** Running `cargo check -p dfdl-core` fails immediately with `E0761: file for module delimiters found at both "crates/dfdl-core/src/kernel/parser/delimiters.rs" and "crates/dfdl-core/src/kernel/parser/delimiters/mod.rs"` at `parser/mod.rs:19`, triggering `106` total compilation errors (`E0599` on missing `ParserEngine` delimiter methods across `binary.rs`, `element/checks.rs`, `parser/mod.rs`, plus `E0277` at [`unparser/framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L351) because `split_delimiter_alternatives` fails to resolve).
- **Root Cause & Fix:** Leftover monolithic `delimiters.rs` coexists beside the new `delimiters/` directory module. Delete `crates/dfdl-core/src/kernel/parser/delimiters.rs` (after confirming all intended changes live in `delimiters/{mod,scanning,tests}.rs`) and re-run workspace checks.

---

### P1-1 (Security & RFC 1952 Spec) — GZIP Layer Unbounded Allocation, Missing Integrity Checks & Length Corruption
- **Location:** [`crates/dfdl-layers/src/gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L27-L117)
- **Findings:**
  1. **Zip-Bomb / OOM DoS Vector (`L27-L32`):** `inflate_raw` calls `miniz_oxide::inflate::decompress_to_vec(bytes)` with no output byte cap (`decompress_to_vec_with_limit` is not used), allowing a tiny crafted compressed payload to exhaust heap memory.
  2. **Missing CRC-32 and ISIZE Verification (`L109-L116`):** Despite the module docstring claiming *"standard CRC-32 integrity validation"* and defining [`compute_crc32`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs#L14-L24), `gzip_decompress` strips the 8-byte trailer (`payload_and_trailer.len().saturating_sub(8)`) without ever checking either the CRC-32 checksum or the `ISIZE` modulo-$2^{32}$ length.
  3. **Trailing-Field Corruption (`L115`):** `let consumed = bytes.len();` assumes the entire remaining buffer belongs to a single GZIP member, ignoring where the DEFLATE stream actually terminated. Any DFDL element positioned after a `<dfdl:layer>` GZIP sequence will lose its remaining bytes or see corrupted offsets. Switch to streaming `miniz_oxide::inflate::stream` / `decompress_to_vec` cursor tracking (`total_in`) or exact member framing + CRC-32/`ISIZE` validation.

---

### P1-2 (Correctness & Memory Safety) — `dfdl-jit` Choice Dispatch Truncation, Ignored Initiators, and Branch Overwrites
- **Locations:** [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L347-L455), [`crates/dfdl-jit/src/compiler/structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L108-L225), [`crates/dfdl-jit/src/compiler/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/mod.rs#L102-L314)
- **Findings:**
  1. **1-Byte `I8` Choice Tag Truncation (`layout.rs:421-452`, `structure.rs:108-184`):** Choice branches derive `tag_val: u64` from multi-byte `initiator` bytes (up to 8 bytes packed MSB-first) or arbitrary numeric `choiceBranchKey`, yet hardcode `tag_bit_length: 8` and load/compare only a single `types::I8` at `tag_bit_offset / 8`. Keys $> 255$, negative keys, multi-byte initiators, or unaligned (`wire_bit_cursor % 8 != 0`) branches silently mis-dispatch.
  2. **Silent Initiator Elision on Non-Choice Elements (`layout.rs:347-352`):** Flat elements with `dfdl:initiator` advance `wire_bit_cursor` during layout calculation, but Cranelift codegen never emits decode comparisons or encode writes for initiator bytes—silently accepting corrupt framing and encoding zero/uninitialized gap bytes.
  3. **Partial Choice Branch Skipping Breaks Closed Fail-Fast (`layout.rs:402-414`):** `flatten_term` catches errors on individual choice branches and `continue`s as long as another branch succeeds, changing schema fallback semantics instead of failing closed with `JitError::UnsupportedSchema` for interpreter execution.
  4. **Branch Field Aliasing on Encode (`compiler/mod.rs:286-314`):** When `dst[0..4]` has an unset or invalid discriminant, `JitEncoder::find_writable_field` falls back to scanning all branches (`self.layout.choice_branches.iter().flat_map(|b| &b.fields)`). If multiple choice branches share field names at different offsets or types, writes can target the wrong branch layout.
  5. **Inaccurate Branch Error Diagnostics (`compiler/mod.rs:102-111, 265-274`):** When a choice branch fails its branch-specific `min_wire_bytes` check (`-1` / `-2`), `decode()` / `encode()` reports `self.layout.min_wire_bytes` (the global minimum across branches) rather than the selected branch's required byte count.

---

### P1-3 (DFDL Spec & Overflow Safety) — Calendar BCE Division Sign & Unchecked Arithmetic Suppression
- **Location:** [`crates/dfdl-core/src/kernel/parser/calendar/parse.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L10-L77)
- **Findings:**
  1. **Truncating Division Disagrees with `days_to_ymd` for BCE Years (`L16-L20`):** `days_before_year` uses `/` (`y * 365 + y / 4 - y / 100 + y / 400`), whereas [`days_to_ymd`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L47-L58) uses Euclidean `div_euclid` / `rem_euclid`. Because Rust integer `/` truncates toward zero, `y <= 0` rounds leap years in the wrong direction and `is_leap_year` (`%`) + `days_before_year` diverge from proleptic Gregorian `div_euclid` round-tripping for BCE dates (`parse_xs_date_time_wall_ms` explicitly supports leading `-` years at `L78, L95`).
  2. **Suppressed Arithmetic Overflow Checks (`L16, L35, L46, L76, L209`):** Five calendar functions carry `#[allow(clippy::arithmetic_side_effects)]` and perform unguarded `y * 365` / `days * ...`, exposing debug builds to integer overflow panics on out-of-range parsed year/day inputs instead of returning a `DFDLError`.

---

### P1-4 (Verification Integrity) — Permissive TDML Unparser Fallback & Hardcoded Test Bypasses
- **Location:** [`crates/dfdl-tests/src/tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L708-L1064), [`error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L21-L95)
- **Findings:**
  1. **Wire-Byte Mismatch Silently Accepted on Unparse (`runner.rs:956-988`):** When `output_bytes != doc_bytes`, the runner re-parses `output_bytes` and marks the test **passed** if the re-parsed infoset matches `expected_xml`, regardless of whether the TDML test requested exact serialization fidelity (`roundTrip="none"` or `"onePass"`) instead of round-trip equivalence.
  2. **Vacuous Pass Branches on Negative Unparser Tests (`runner.rs:1050-1064`):** When `!tc.expected_errors.is_empty()`, any failure in `parse_infoset_xml(infoset_xml)` passes without calling `matches_expected_error`, and missing `tc_infoset_text` (`else` branch at `L1061-1063`) marks the test passed without running the unparser at all.
  3. **Hardcoded Per-Test Special Cases (`runner.rs:708-712, 842-855`):** Three upstream test names (`indexLimit`, `predicate_02`, `alignmentPacked7BitASCII_02`) are special-cased directly inside the runner rather than declared in suite metadata/exclusion lists, masking runner behavior behind test names.
  4. **Over-Broad Error Matching Heuristic (`error_match.rs:88-95`):** Negative matching equates any `"schema definition"` expectation with any `ExpressionError` mentioning generic words (`"expected"`, `"syntax"`, `"path"`, `"unsupported"`).

---

### P1-5 (Concurrency / Lock Inversion Risk) — Calling User Hook Under Global Mutex / SpinLock
- **Location:** [`crates/dfdl-core/src/kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L246-L260)
- **Finding:** `get_global_registry()` holds `GLOBAL_REGISTRY_STATE.lock()` (`SpinMutex` in `#![no_std]` or non-reentrant `std::sync::Mutex` under `std`) while invoking `init_fn(&mut reg)`. Any `init_fn` that queries `find_layer` / `is_known_layer` / `get_global_registry` or calls `set_global_registry` will immediately self-deadlock on the same thread (spinning forever in `no_std`). Snapshot `default_init`, drop the guard, run `init_fn` outside the lock, then re-acquire to store with compare-if-none semantics.

---

### P1-6 (Performance) — Schema Compilation $O(N^2)$ Scans, Unparser Formatting, Regex Lookarounds & JIT Encoder Branching
1. **Linear `Vec` Symbol Lookups in Schema AST (`O(N^2)` Compilation Scaling):**
   - **Location:** [`crates/dfdl-schema/src/xsd_ast.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L207-L320) (`graft` hub: `iter()` has `169` callers).
   - **Detail:** `XsdSchema` stores `top_level_elements`, `named_groups`, `named_complex_types`, `named_simple_types`, `defined_formats`, `defined_escape_schemes`, and `doc_formats` as `Vec<(QName, ...)>`, performing linear `.iter().position(...)` / `.iter().any(...)` scans in `merge()` and compiler lookups. On large defense schemas (e.g., Link 16 with `52,187` XSD lines), `O(N^2)` resolution materially inflates schema compile latency. Adding `BTreeMap<QName, usize>` indices (mirroring the optimization already done for `PropertyStore`) reduces this to `O(N log N)`.
2. **Unparser `outputValueCalc` String Formatting & Prefixed Complex Element Overhead:**
   - **Location:** [`crates/dfdl-core/src/kernel/unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L874, L934-L950, L978-L1026) and [`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L350-L357)
   - **Detail:** `self.ovc_values.insert(alloc::format!("{}", path), val.clone())` allocates a formatted path `String` on every OVC element (keying by `InfosetPath` avoids string formatting); `Prefixed` complex unparsing (`L978-L1026`) clones `base_path`, `current_path`, `path_stack`, `active_delimiters`, and `active_variable_map` into a temporary `sub_unparser` and writes the buffered complex body byte-by-byte via `self.writer.write_bits(b as u64, 8)` instead of `self.writer.write_bytes(&buf)`.
3. **Regex VM Per-Step Lookaround Heap Allocations & Unbounded Recursion Depth:**
   - **Location:** [`crates/dfdl-regex/src/vm.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L571-L711)
   - **Detail:** `eval_lookaround` allocates a fresh [`VmScratch`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L48-L96) (`6` heap `Vec`s) per lookahead/lookbehind instruction (`L586, L605, L621, L642`), plus 2 additional `Vec`s in `collect_lookbehind_starts` (`L692-L701`) on every lookbehind candidate position, defeating top-level `RegexScratch` reuse for lookaround patterns. It also recurses directly via `eval_lookaround -> run_vm_at -> eval_lookaround` with no lookaround nesting depth bound.
4. **JIT Encoder Choice Dispatch Lacks `br_table` Jump Table Parity:**
   - **Location:** [`crates/dfdl-jit/src/compiler/structure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L377-L425)
   - **Detail:** While `compile_record_with_options` (decoder) emits an `O(1)` Cranelift `br_table` jump table for $> 4$ dense branches (`L142-L167`), `compile_encoder_with_options` always emits an `O(B)` sequential compare/branch chain regardless of branch count.

---

## 4. Medium-Priority & Polish Findings (P2)

- **`BitReader::refill_bits` Multi-Byte Prefetch Overhead ([`bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs#L123-L140)):** Reads up to `to_read` (`<= 8`) bytes into `[u8; 8]` and folds them one byte at a time inside a loop instead of direct 64-bit word shifts when reading aligned 8-byte spans (`u64::from_be_bytes` / `from_le_bytes`), on every refill in the parser critical path.
- **Unnecessary Owned Enum Clone in `eff_encoding` (`kernel/parser/mod.rs`, `kernel/unparser/mod.rs`):** Returning `EncodingKind` by value clones the enum (which includes a `String` variant `Custom(String)`) at every call site; returning `&EncodingKind` / `Cow<'_, EncodingKind>` avoids potential atomic/heap operations.
- **Residual Large Files (> 1,000 LOC):** While `delimiters/` (`1,857L` monolithic duplicate remains), `numbers/`, `infoset/tree/`, `compiler/`, and 4 huge test suites were modularized, several large files remain candidates for future decomposition:
  - Production: `kernel/parser/text.rs` (`1,597L`), `compiler/lower/element/validation.rs` (`1,596L`), `dfdl-dump/src/lib.rs` (`1,567L`), `kernel/parser/mod.rs` (`1,528L`), `dfdl-example/src/lib.rs` (`1,489L`), `dfdl-regex/src/parser.rs` (`1,416L`), `kernel/mod.rs` (`1,359L`), `expr/eval/functions.rs` (`1,231L`), `kernel/unparser/mod.rs` (`1,200L`).
  - Tests: `kernel/unparser/tests.rs` (`2,339L`), `dfdl-tests/src/tests/sections_a_to_r.rs` (`1,520L`), `dfdl-example/tests/test_adexp.rs` (`1,066L`).
- **Remaining Clippy Attribute Debt in Production Code:**
  - `12` functions across `dfdl-core`, `dfdl-schema`, and `dfdl-regex` carry `#[allow(clippy::too_many_arguments)]` (`vm.rs:206, 570`, `groups.rs:258, 587`, `element/mod.rs:59`, `elements.rs:247`, `complex_type.rs:19`, `groups.rs:74`, `annotations.rs:287`, `validation.rs:19, 542`, `numbers/mod.rs:380` — context structs would eliminate all of them).
  - [`calendar/mod.rs:21`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/mod.rs#L21) suppresses `#[allow(unused_imports)]`.
- **Non-Error Hot-Path Formatting in Unparser ([`framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs#L167-L338)):** Dynamic delimiter and property formatting allocates `String` via `alloc::format!("{}", val)` repeatedly inside property evaluation rather than fast-pathing `&str` / static integer formatting (`DfdlValue::String(s)` fast-path or stack buffer).

---

## 5. Prioritized Remediation Roadmap

1. **Immediate (P0):** Delete stale `crates/dfdl-core/src/kernel/parser/delimiters.rs` and verify `cargo clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace`.
2. **High (P1 Correctness & Security):**
   - Bound DEFLATE decompression size, enforce CRC-32 & ISIZE trailer checks, and return actual consumed stream bytes in [`dfdl-layers/src/gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs).
   - Fix `dfdl-jit` multi-byte choice tag matching, initiator codegen/enforcement, fail-closed choice compilation, strict discriminant branch write scoping, and branch-exact error lengths.
   - Replace truncating division in [`days_before_year`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L17) with checked Euclidean arithmetic (`div_euclid` + `checked_*`).
   - Tighten TDML unparser exact-byte vs `roundTrip` verification and remove vacuous error branches in [`tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs).
   - Release `GLOBAL_REGISTRY_STATE` lock before calling `init_fn` in [`kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L246-L260).
3. **Medium-High (P1 Performance):**
   - Index `XsdSchema` symbol tables with `BTreeMap<QName, usize>` in [`xsd_ast.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs).
   - Use `write_bytes(&buf)` for `Prefixed` complex unparsing, key `ovc_values` without `format!`, add `br_table` to JIT encoder choice dispatch, and pool/bound `eval_lookaround` scratch in `dfdl-regex`.
4. **Cleanup (P2):** Refactor `#[allow(clippy::too_many_arguments)]` into parameter structs, optimize `BitReader::refill_bits`, return `&EncodingKind` in `eff_encoding()`, and split remaining `1,500+`-line modules (`text.rs`, `validation.rs`, `unparser/tests.rs`).
