# AI-DFDL Code Tree Expert Audit (2026-11-30)

**Scope:** Read-only whole-workspace audit across all 11 crates (`219` indexed files, `3,605` symbols, `5,009` edges via `graft map`; `118,174` total Rust LOC across `crates/`) evaluated through three lenses:
1. **Senior Software Architect** (module boundaries, safety/hygiene, maintainability, test debt)
2. **DFDL 1.0 Specification & Conformance Expert** (scoping, expressions, delimiters, layers, conformance)
3. **Performance Engineer** (hot-loop allocations, cloning, linear scans, JIT, locking)

---

## 1. Executive Summary & Health Scorecard

| Dimension | Status | Evidence Summary |
|---|---|---|
| **Workspace Build** | **FAILING (`E0761`)** | `cargo check --workspace` fails with `E0761` (`35` total `dfdl-core` lib errors) due to 4 stale duplicate monolithic files alongside recently split directories (`12,053` duplicate LOC). |
| **Memory Safety (`unsafe`)** | **Good** | `unsafe` in non-test crates is strictly confined to `crates/dfdl-jit/src/compiler.rs` (Cranelift FFI / unaligned reads & writes) and `crates/dfdl-core/src/kernel/layer.rs` (`SpinMutex`). |
| **Code Hygiene** | **Good** | `0` `TODO`/`FIXME`/`HACK`/`XXX`/`workaround` matches in non-test `crates/*/src/`; only `4` active `#[allow(dead_code)]` annotations (`+1` in stale duplicate `schema/ir.rs`); `51` `#[allow(clippy::...)]` in non-test `crates/*/src/`. |
| **DFDL 1.0 Conformance** | **Strong (with 2 TDML gaps)** | Pre-duplicate baseline passed `4,334 / 4,336` TDML tests; 2 open failures remain (`choiceNest2`, `dfdlSelfReferencingExpression2`), plus a hardcoded `"nest4"` schema-lowering workaround and prefix-stripping QName lookups. |
| **Hot-Path Performance** | **Needs Optimization** | Byte-by-byte delimited text loop, error-string allocation inside delimiter peeking, full `ResolvedProperties` cloning per element/term, and repeated global-format cloning during schema lowering. |

---

## 2. P0 — Critical / Immediate Blockers

### P0-1. Duplicate Monolithic Files Break Workspace Compilation (`E0761`)
* **Lens:** Senior Software Architect
* **Location:**
  * `crates/dfdl-core/src/kernel/parser/element.rs` (`3,735` LOC, `184,109` bytes) conflicts with `crates/dfdl-core/src/kernel/parser/element/mod.rs:20`
  * `crates/dfdl-core/src/kernel/unparser/element.rs` (`2,364` LOC, `105,405` bytes) conflicts with `crates/dfdl-core/src/kernel/unparser/element/mod.rs:8`
  * `crates/dfdl-core/src/schema/ir.rs` (`3,324` LOC, `138,409` bytes) conflicts with `crates/dfdl-core/src/schema/ir/mod.rs:6`
  * `crates/dfdl-schema/src/compiler/lower/element.rs` (`2,630` LOC, `134,680` bytes) conflicts with `crates/dfdl-schema/src/compiler/lower/element/mod.rs`
* **Observation:** Both monolithic `.rs` files and their split directory modules exist simultaneously on disk (`Nov 30 06:40` timestamps on restored monoliths vs `Nov 29 23:08–23:12` split directories; `git status --short` shows `M` on `ir.rs` and the 3 `element.rs` files). This introduces `12,053` duplicate LOC and causes `cargo check --workspace` to abort with Rust `E0761` (`35` total `dfdl-core` lib errors).
* **Fix:** Remove or revert the 4 restored monolithic `.rs` files and confirm clean `cargo check --workspace` and `cargo test --workspace`.

---

## 3. P1 — High-Impact Findings

### P1-1. Byte-by-Byte Delimited Text Loop & Allocating Delimiter Mismatch Paths
* **Lens:** Performance Engineer
* **Locations:**
  * `crates/dfdl-core/src/kernel/parser/text.rs:506-523`
  * `crates/dfdl-core/src/kernel/parser/delimiters.rs:450`, `crates/dfdl-core/src/kernel/parser/delimiters.rs:887-966`, `crates/dfdl-core/src/kernel/parser/delimiters.rs:993-1014`
* **Observation:**
  1. In `text.rs:506-523`, the fallback delimited text loop advances one byte at a time via `self.reader.read_bits(8)? as u8` and `try_push(&mut bytes, b)?`, while probing `peek_literal_delimiter(sep)`, `peek_literal_delimiter(term)`, and `peek_any_in_scope_delimiter()` on every single character.
  2. In `delimiters.rs:945-960`, the fast path only runs when `is_byte_aligned() && matches!(self.delim_encoding, Utf8 | Ascii)` and the delimiter contains no whitespace, `%`, or `\`. Otherwise `peek_literal_delimiter` delegates to `match_literal_delimiter`, which allocates `split_delimiter_alternatives` (`Vec<String>`), `parse_single_delim_tokens` (`Vec<DelimToken>`), `encode_text_string` (`L450` for non-UTF8/ASCII), and on every mismatch formats `let err_msg = alloc::format!("Delimiter mismatch ...");` (`L887`, `L908`, `L935`) only to return `.is_ok()` (`L965`). The same pattern affects `peek_delimiter_match_length` (`L993-1014`).
* **Impact:** Every non-delimiter character in slow-path delimited fields allocates multiple vectors/strings only to discard diagnostic error messages.
* **Fix:** Separate boolean/length probe logic from diagnostic error formatting (`match_delimiter_no_err`), pre-compile delimiter DFAs/token tables in schema IR (`delim_encoding` byte sequences), and scan blocks with SIMD/`memchr` helpers.

### P1-2. Full `ResolvedProperties` Cloning on Parse/Unparse Hot Paths
* **Lens:** Performance Engineer
* **Locations:**
  * `crates/dfdl-core/src/kernel/parser/element/checks.rs:720` (`local_props = props.clone();`)
  * `crates/dfdl-core/src/kernel/unparser/mod.rs:926`, `958` (`let mut lp = term.properties.as_ref().clone();`)
* **Observation:** Property overrides during dynamic expression evaluation clone the entire `ResolvedProperties` struct (backed by `crates/dfdl-core/src/schema/ir/properties.rs`, `1,093` LOC) rather than using sparse overlays or copy-on-write handles.
* **Fix:** Replace eager `.clone()` with sparse dynamic overrides or `Cow<ResolvedProperties>` / scoped override overlays.

### P1-3. Schema Lowering Global-Format Re-Resolution & Hardcoded `"nest4"` Workaround
* **Lens:** Senior Software Architect / DFDL 1.0 Expert / Performance Engineer
* **Locations:**
  * `crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs:508-513`
  * `crates/dfdl-core/src/expr/properties/store.rs:20`
* **Observation:**
  ```rust
  let mut resolved_global_format = schema.global_format.clone();
  self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
  effective_elem_props.extend(&resolved_global_format);
  if elem.name.local_name == "nest4" && elem.properties.get_property("lengthKind").is_none() {
      effective_elem_props.remove_property("lengthKind");
  }
  ```
  `schema.global_format` is cloned and `resolve_ref_formats` is re-run per element (`PropertyStore::bindings: Vec<PropertyBinding>` uses linear `Vec` storage), and a test-specific element name `"nest4"` special-case (`lengthKind` removal) lives inside production lowering logic.
* **Fix:** Pre-resolve `global_format` once per schema document, audit why `"nest4"` received an unwanted inherited `lengthKind` (DFDL scoping rule vs implicit element default), and replace the element-name check with proper scoping semantics.

### P1-4. Variable QName Lookup Strips Fixed Prefixes (`tns:` / `ex:`)
* **Lens:** DFDL 1.0 Expert
* **Location:** `crates/dfdl-core/src/expr/properties/store.rs:92-114`
* **Observation:** `add_set_variable` and `add_new_variable_instance` strip literal prefixes (`var_name.trim_start_matches("tns:").trim_start_matches("ex:")`) and store `QName::local(clean)` instead of resolving XML namespace prefixes against the enclosing schema namespace bindings.
* **Impact:** Schemas defining `dfdl:defineVariable` across distinct target namespaces or non-`tns`/`ex` prefixes risk collisions or lookup misses.
* **Fix:** Resolve variable QNames to `(namespace_uri, local_name)` at schema compilation time.

### P1-5. Two Remaining DFDL Conformance Failures (`choiceNest2`, `dfdlSelfReferencingExpression2`)
* **Lens:** DFDL 1.0 Expert
* **Locations & Root Causes:**
  1. **`choiceNest2` — `crates/dfdl-core/src/kernel/parser/element/checks.rs:323-355`**:
     In `evaluate_asserts`, `current_path` defaults to `InfosetPath::root()` when `!ast.needs_full_current_path()`. However, `assert_item.message` (e.g. `{fn:concat('Unsupported Message Format: ', ../ID)}`) is then evaluated against that root `ctx` rather than the element's actual infoset context path.
  2. **`dfdlSelfReferencingExpression2` — `crates/dfdl-core/src/kernel/parser/element/checks.rs:651-690` (`expressions.tdml:2775-2783`, schema `2620-2625`)**:
     `<xs:element name="v" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="{.}" />` evaluates `{.}` in `evaluate_length_property` before `v` has a parsed/assigned value, failing with `"Insufficient binary data for byte block"` instead of reporting a `"Self referencing"` / `"Expression Evaluation Error"`.
* **Fix:** Evaluate `assert_item.message` against the element's real infoset context path (or check `needs_full_current_path()` across both test expression and message AST), and reject/flag unresolved self-references (`.`) during `dfdl:length` / property expression evaluation before reading element data.

### P1-6. Cranelift JIT `get_value` / `get_bytes` Ignores Active Choice Discriminant
* **Lens:** DFDL 1.0 Expert / Senior Software Architect
* **Location:** `crates/dfdl-jit/src/compiler.rs:183-211`
* **Observation:** `get_value` and `get_bytes` locate fields via `.fields.iter().chain(self.layout.choice_branches.iter().flat_map(|b| &b.fields)).find(|f| f.name == field_name)` without verifying which choice branch is active. If two choice branches share a field name or arbitrary branch offsets are queried, inactive branch memory can be read.
* **Fix:** Validate active branch discriminant/tag before resolving choice-branch fields in `JitDecoder`.

### P1-7. Test-Specific Mock Layers & Remaining Large Production Files
* **Lens:** Senior Software Architect
* **Locations:**
  * `crates/dfdl-core/src/kernel/layer.rs` (`#[cfg(test)] mod test_mocks`: `"stlBombOutLayer"`, `"stlOk1"`, etc.)
  * Large non-test modules (>1,200 LOC, excluding the 4 stale duplicates):
    * `crates/dfdl-core/src/kernel/parser/delimiters.rs` (`1,940` LOC)
    * `crates/dfdl-core/src/kernel/unparser/mod.rs` (`1,916` LOC)
    * `crates/dfdl-core/src/kernel/parser/numbers.rs` (`1,902` LOC)
    * `crates/dfdl-core/src/infoset/tree.rs` (`1,828` LOC)
    * `crates/dfdl-jit/src/compiler.rs` (`1,718` LOC)
    * `crates/dfdl-schema/src/compiler/lower/element/validation.rs` (`1,596` LOC)
    * `crates/dfdl-dump/src/lib.rs` (`1,587` LOC)
    * `crates/dfdl-example/src/lib.rs` (`1,489` LOC)
    * `crates/dfdl-core/src/kernel/parser/mod.rs` (`1,458` LOC)
    * `crates/dfdl-core/src/kernel/parser/text.rs` (`1,436` LOC)
    * `crates/dfdl-regex/src/parser.rs` (`1,416` LOC)
    * `crates/dfdl-core/src/expr/eval/functions.rs` (`1,231` LOC)
* **Fix:** Keep test mocks confined to test modules/integration fixtures (`dfdl-layers` / `dfdl-tests`) rather than core `kernel/layer.rs` if avoidable, and consider splitting `delimiters.rs`, `unparser/mod.rs`, `numbers.rs`, and `compiler.rs` as phase-2 modularization.

---

## 4. P2 — Medium Priority Improvements & Architecture Strengths

### Medium Priority Improvements
1. **`in_scope_delimiters` `mem::take` Borrow Workaround** (`crates/dfdl-core/src/kernel/parser/delimiters.rs:1023-1024`, `1080-1081`; `crates/dfdl-core/src/kernel/parser/element/occurrence.rs:446`): Temporarily moving delimiter vectors out of `self` and restoring them hurts clarity and invites panic-safety leaks on early `?` returns; passing an immutable slice or splitting state fields avoids `mem::take` entirely.
2. **`SpinMutex` Under `std` Builds** (`crates/dfdl-core/src/kernel/layer.rs:139-227`): Global `LayerRegistry` uses a `#![no_std]` spinlock (`AtomicBool` + `core::hint::spin_loop()`). Under `std` targets with concurrent threads registering/reading layers, spinning wastes CPU cycles if contended; a feature-gated `std::sync::Mutex` / `OnceLock` (keeping `SpinMutex` for `no_std`) is cleaner.
3. **JIT Executable Memory Management (`raw_code: Vec<u8>`)** (`crates/dfdl-jit/src/compiler.rs:63`, `223`): Review executable page lifecycle (`mprotect`/Cranelift `JITModule` ownership vs `raw_code: Vec<u8>`), clippy suppression count (`51` across `crates/*/src/`), and large monolithic test files (`eval/tests.rs` `5,474` LOC, `compiler/tests.rs` `3,737` LOC, `parser/tests.rs` `3,724` LOC, `conformance_clusters.rs` `3,376` LOC).

### Key Strengths Observed
* **Zero `TODO`/`FIXME`/`HACK`/`XXX` debt** in non-test `crates/*/src/`.
* **Strictly bounded `unsafe` footprint**: only Cranelift JIT ABI/unaligned access (`dfdl-jit/src/compiler.rs`) and `#![no_std]` `SpinMutex` (`dfdl-core/src/kernel/layer.rs`).
* **Strong architectural primitives already in place**:
  * Iterative, step-budgeted backtracking regex VM with `StartPrefilter` (`crates/dfdl-regex/src/vm.rs:1-120`) preventing stack overflow and ReDoS.
  * Aligned fast paths in `BitStreamReader::read_bits` (`crates/dfdl-core/src/io/bitstream.rs:180-310`).
  * O(1) infoset `checkpoint`/`rollback` and `find_sibling_in_parent` (`crates/dfdl-core/src/infoset/tree.rs:600-690`).

---

## 5. Prioritized Action Roadmap

| Priority | Action | Target Files | Verification |
|---|---|---|---|
| **P0** | Remove the 4 duplicate monolithic `.rs` files (`E0761`) | `parser/element.rs`, `unparser/element.rs`, `schema/ir.rs`, `lower/element.rs` | `cargo check --workspace` & `cargo test --workspace` pass cleanly |
| **P1** | Fix `choiceNest2` assert message context & `dfdlSelfReferencingExpression2` | `crates/dfdl-core/src/kernel/parser/element/checks.rs` | TDML `choiceNest2` & `dfdlSelfReferencingExpression2` pass (`4,336 / 4,336`) |
| **P1** | Stop formatting error strings in `peek_literal_delimiter` / `peek_delimiter_match_length` & batch-scan delimited text | `crates/dfdl-core/src/kernel/parser/delimiters.rs`, `text.rs` | Benchmark delimited text parsing throughput & allocations |
| **P1** | Eliminate full `ResolvedProperties::clone()` on dynamic element/term overrides & cache `global_format` resolution | `checks.rs`, `unparser/mod.rs`, `type_resolution.rs` | Remove `"nest4"` special-case; verify all property-scoping & TDML tests |
| **P1** | Resolve variable QNames by namespace URI and verify active choice discriminant in `JitDecoder` | `expr/properties/store.rs`, `dfdl-jit/src/compiler.rs` | Unit tests for cross-namespace variables and colliding choice-branch names |
| **P2** | Eliminate `mem::take` delimiter borrows, add `std` lock option in `layer.rs`, and continue splitting >1.5k LOC files | `delimiters.rs`, `occurrence.rs`, `layer.rs`, large files | `cargo clippy --workspace --all-targets` & test suite pass |
