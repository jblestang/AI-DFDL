# Post-Fix Code Tree Remediation Review

**Date**: 2026-11-29 20:40:00 +0100  
**Reference Audit**: [review_code_tree_expert_audit_20261129_202200.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_code_tree_expert_audit_20261129_202200.md)

---

## 1. Remediations Implemented & Verified

### P0 — Memory Safety, Undefined Behavior & Quality Gate
1. **Global Layer Registry UAF & Race Eliminated** ([crates/dfdl-core/src/kernel/layer.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs)):
   - Replaced `AtomicPtr<LayerRegistry>` + `Box::from_raw(old)` + `transmute` with a `#![no_std]` `SpinMutex<GlobalRegistryState>` storing `Option<Arc<LayerRegistry>>` and `Option<LayerInitFn>`.
   - `get_global_registry()` now returns `Option<Arc<LayerRegistry>>` and performs lazy initialization under the lock without double-init races or dangling references across `set_global_registry()` updates.
2. **`dfdl-jit` Choice Decoder Bounds, Unaligned Safety & Spec Guardrails** ([crates/dfdl-jit/src/compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler.rs), [layout.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs), [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/lib.rs)):
   - Added tag-offset bounds check (`src_len >= tag_offset + 1`) and per-branch bounds check (`src_len >= branch.min_wire_bytes`) in `JitDecoder` choice branches.
   - Moved unknown choice tag/discriminant error codes to `UNKNOWN_BRANCH_ERR_BASE = -1000` so tag `0`/`1`/`2` no longer collide with `Ok(0)`, `BufferTooShort` (`-1`), or `DestinationTooSmall` (`-2`).
   - Added Cranelift `JumpTableData` / `br_table` dispatch for dense choice tables with > 4 branches.
   - Restricted `get_value` / `set_value` to a sealed `JitScalar` trait (`u8/i8/u16/i16/u32/i32/u64/i64/f32/f64`) using `read_unaligned` / `write_unaligned`.
   - Replaced all 96 `MachMemFlags::trusted()` occurrences with `MachMemFlags::new().with_notrap()`.
   - Added element-level fail-closed spec guardrails in `layout.rs` (`min_occurs`/`max_occurs`, `is_nillable`, `bit_order`, `inputValueCalc`/`outputValueCalc`, `trailingSkip`, `terminator`, `layer`, non-binary numeric representation), skipping individually un-JITtable choice branches (e.g. FakeTDL `ackMessageType`) so runtime lookup fails closed with `UnknownBranch` rather than miscompiling arrays/OVC.
3. **Workspace Clippy Errors & Warnings Fixed (42 errors + 16 warnings -> 0 / 0)**:
   - Eliminated all `indexing_slicing`, `arithmetic_side_effects`, `never_loop` (`InfosetBuilder::last_child_element` in [tree.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree.rs)), and clippy style warnings across `dfdl-core` and [dfdl-example/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/lib.rs).

### P1 — Workspace Hygiene & DFDL Specification Fixes
1. **Workspace & Dependencies** ([Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/Cargo.toml), [crates/dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml)):
   - Added `"crates/dfdl-layers"` to `[workspace] members` and removed unused `miniz_oxide` from `dfdl-core`.
2. **DFDL §5.1 Type Coercion** ([crates/dfdl-core/src/infoset/value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs)):
   - Preserved whitespace for `DfdlSimpleType::String`, added even-length ASCII hex decoding for `HexBinary`, and validated lexical decimal syntax for `Decimal`.
3. **DFDL §18.2 XPath String Literals** ([dfdl_expression.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/dfdl_expression.pest), [expr/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs)):
   - Removed non-XPath `\` escapes from grammar and unescaped `""` -> `"` and `''` -> `'` in `build_literal`.
4. **DFDL §18.5.2 `valueLength` / `contentLength` Fallback** ([functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs)):
   - Corrected `Short` / `UnsignedShort` to `2` bytes, `UnsignedInt` / `Float` to `4`, `UnsignedLong` to `8`, `UnsignedByte` / `Boolean` to `1`, and counted Unicode scalar values for `'characters'` on `DfdlValue::String`.
5. **`CONFORMANCE.md`** ([CONFORMANCE.md](file:///Users/jean-baptiste/AI-DFDL/CONFORMANCE.md)):
   - Updated status matrix, known conformance gaps, and observed TDML baseline.

### P2 — High-ROI Performance Fixes
1. **Precompiled `dfdl:lengthPattern` Regex in IR** ([ir.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs), [resolution/length.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/length.rs), [resolution/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/mod.rs), [kernel/parser/element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs)): Reuses `props.length_pattern_regex` during parsing.
2. **Bounded Bulk Layer Lookahead** ([kernel/parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs)): Clamps by `bit_limit`, enforces `ResourceLimits::default().max_schema_bytes`, uses `try_reserve_exact`, and reads with `read_bytes`.
3. **Bulk Aligned Reads in `BitReader::read_bits`** ([io/bitstream.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs)): Reads 16/32/64-bit aligned words via `read_bytes`.
4. **`dfdl-regex` Start-Literal Prefilter** ([dfdl-regex/src/compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs), [vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs)): Populates `Program::start_literal` and skips non-matching positions in `vm_search_from`.

---

## 2. Verification Summary (All Run After Final Rust/Cargo Edits)
- `cargo clippy --workspace --lib --message-format=short` -> **0 errors, 0 warnings** (all 11 workspace crates including `dfdl-layers`).
- `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets` -> **0 warnings**.
- `#![no_std]` (`RUSTFLAGS="-D warnings" cargo check -p <crate> --no-default-features`) -> **passed** for `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, `dfdl-layers`.
- `RUSTFLAGS="-D warnings" cargo test -p dfdl-core -p dfdl-schema -p dfdl-regex -p dfdl-jit -p dfdl-xml -p dfdl-layers -p dfdl-dump -p dfdl-benchmark -p dfdl-example`:
  - `dfdl-core`: `306` unit + `4` doc-tests passed
  - `dfdl-schema`: `124` unit passed
  - `dfdl-regex`: `16` unit passed
  - `dfdl-jit`: `10` unit + `1` (`test_dump_assembly`) + `2` (`test_faketdl_comparison`) passed
  - `dfdl-xml`: `9` unit passed
  - `dfdl-layers`: `1` unit passed
  - `dfdl-dump`: `9` passed, `2` ignored
  - `dfdl-benchmark`: `16` passed
  - `dfdl-example`: `6` unit + `7` + `29` + `9` integration tests passed
- `cargo test -p dfdl-tests -- --nocapture` -> `165 passed; 0 failed; 1 ignored` (`test_apache_daffodil_official_tdml_suite`: `4334 / 4336 passed`, `0` compilation rejections, `0` parse failures, `0` infoset mismatches).

---

## 3. Deferred Structural Refactorings (Tracked for Dedicated Follow-ups)
- Arbitrary-precision `BigInt` support for `xs:integer` / `xs:nonNegativeInteger` in `DfdlSimpleType` & `DfdlValue`.
- Full DFDL §20 segmented `DataOutputStream` unparser suspension queue (replacing eager `ovc_values` + `measure_element_content_bits`).
- Precompiling remaining kernel runtime `parse_expr` callsites and boxing cold `ResolvedProperties` fields / interning `InfosetElement` `QName`s.
- Hardening overly broad negative-test matchers in `dfdl-tests/src/tdml.rs::matches_expected_error`.
