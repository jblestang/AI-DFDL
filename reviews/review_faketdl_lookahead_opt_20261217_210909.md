# Domain Review — FakeTDL, `dfdlx:lookAhead`, Pattern Peek & Fused Fixed-Binary Optimization

**Timestamp:** `2026-12-17 21:09:09` (`20261217_210909`)  
**Workspace:** `AI-DFDL` (branch `chore/remove-unused-crates`, base `a8fce9f`)

---

## 1. DFDL 1.0 & `dfdlx:lookAhead` Specification Compliance

### 1.1 Unified Choice Dispatch via `CompiledLookAheadDispatch`
- **Issue fixed:** `ChoiceParseDispatch::Direct` previously detected single-byte lookahead via fragile string matching (`compact == "{xs:string(dfdlx:lookAhead(0,8))}"` / `is_jit_single_byte_lookahead: bool`), silently broke or missed variants (1..=64 bits, offsets `> 0`, `lsbf`, non-canonical integer keys, or key range + exact key combinations), and misclassified single-character ASCII keys (e.g., `"T"` coerced as `84`) on direct dispatch.
- **Resolution:**
  - Replaced `is_jit_single_byte_lookahead: bool` in `ChoiceParseDispatch::Direct` (`crates/dfdl-core/src/schema/semantic/choice.rs`, `mod.rs`, `lowering.rs`, `capability.rs`) with `lookahead: Option<Box<CompiledLookAheadDispatch>>` derived structurally from `ExprOrigin::ChoiceDispatchKey` / `BoundExprOp::LookAheadU64` after `lower_expr_and_suspension_plans`.
  - Uses a 256-entry `byte_lut` (`Option<Box<[Option<NodeId>; 256]>>`) for `bit_count in 1..=8` (merging canonical `exact_keys` and `key_ranges`), and sorted `int_keys: Vec<(u64, NodeId)>` for `9..=64` bits.
  - Enforces strict `parse_canonical_u64_key` single-token parsing and rejects direct fast-path coercion when `!la.cast_to_string && !self.allow_expression_result_coercion` in `parse_choice_term` (`crates/dfdl-core/src/kernel/parser/groups/choice.rs`).
  - Generalized validator `ChoiceTagSource::LookAheadByte(usize)` to `ChoiceTagSource::LookAheadBits { bit_offset, bit_count, bit_order, byte_order }` (`crates/dfdl-core/src/kernel/validator/plan.rs`, `engine.rs`), using `bit_order`-derived raw byte order in `read_bits_u64`.
- **Verification:** `test_compiled_lookahead_dispatch_and_single_byte_tag_contract` (`semantic/tests.rs`), `w09_lookahead_variants_padchar_ascii_and_pattern_peek_parity` (`dfdl-schema/tests/w01_w07_differential.rs`), and full TDML conformance suite (`dfdl-tests`) pass.

### 1.2 Pattern Peek (`testPattern="."` / `^."`)
- Added zero-allocation byte-aligned fast path in `peek_first_pattern_char` (`crates/dfdl-core/src/kernel/parser/element/checks/asserts.rs`) for `Ascii`, `Iso8859_1`, and `Utf8` via `BitReader::peek_bytes`, replacing heap `Vec::with_capacity(4)` in fallback decoding with stack-allocated `[u8; 4]`.
- Malformed ASCII (`> 0x7F`) and malformed UTF-8 respect `encodingErrorPolicy="error"` vs `"replace"`.
- Parity checked in `w09` across `US-ASCII`, `ISO-8859-1`, and `UTF-8` (`"é"`, `"\n"`, EOF, `b"\xFF"` under `error` and `replace`), ensuring explicit `dfdl:lengthUnits="characters"` when asserting character-level discriminators on multibyte UTF-8 elements.

### 1.3 Fixed-Binary Sequence Qualification (`padChar` ASCII Strings & BCD `CalendarCheckPolicy`)
- Qualified `FixedBinaryScalarCodec::FixedAsciiString` with `trim_pad_byte`, `pad_byte`, and `justification` (`crates/dfdl-core/src/schema/semantic/sequence.rs`, `kernel/shared/binary_scalar.rs`), parsing `%#r00;` via `parse_raw_byte_entity` or single-character `decode_dfdl_character_entities`, qualifying FakeTDL `identityMessageType` (`textTrimKind="padChar"`, `textPadKind="padChar"`, `textStringPadCharacter="%#r00;"`).
- `encode_fixed_ascii_padded` mirrors `text.rs` (`pad_count.div_ceil(2)` for left pad count on odd `Center` widths).
- Preserved `bcd_layout` population during schema lowering (for unparse encoding regardless of `CalendarCheckPolicy`), while gating `can_use_aligned_slice` in parser `sequence.rs` on `c.bcd_layout.is_some() && c.check_policy == CalendarCheckPolicy::Strict` so `Lax` schemas preserve normative leniency while FakeTDL `Strict` binary calendars take the fast path and fail cleanly on invalid BCD digits.

---

## 2. Strict Error Propagation (Zero Silent Fallbacks)

- **`dfdlx:lookAhead` evaluation (`crates/dfdl-core/src/expr/eval/functions/dfdlx.rs`, `expr/eval/mod.rs`):**
  - Eliminated silent `0` fallback when `ctx.lookahead_fn` is `None` or arguments are missing/non-integer; now raises `DFDLErrorKind::SchemaDefinition`.
  - Enforces non-negative integer arguments (`SchemaDefinition`), `bitsize <= 128` (`ImplementationLimit`), and `offset + bitsize <= 512` (`SchemaDefinition`).
  - Updated `test_lookahead_evaluation_branches` and `test_dfdl_functions_and_constructors` to assert these errors explicitly.
- **`BitReader::lookahead_bits` (`crates/dfdl-core/src/io/bitstream.rs`):**
  - Added upfront `num_bits > 128` and `available_bits() < needed` checks and a zero-checkpoint/zero-rollback aligned `<= 64`-bit path for MSBF and LSBF. Returns explicit errors on EOF/bounds violation instead of partial zero-fills.
- **Fixed-Binary Parser & Unparser (`crates/dfdl-core/src/kernel/parser/groups/sequence.rs`, `kernel/unparser/groups/ordered.rs`, `kernel/shared/binary_scalar.rs`):**
  - Removed mid-loop silent fallback recovery (`fallback_marker` / `resume_from`) in `try_parse_fixed_binary_sequence`; decode failures immediately restore pre-group/element failure contracts without retrying partial corrupted prefixes.
  - Replaced `decode_bcd_layout -> Option` with strict `decode_bcd_layout_strict -> DFDLResult<DfdlValue>`.
  - Enabled fused `push_facet_validation_errors` inside both fixed-binary parser loops.
  - Fused child QName verification (`ch.name != step.name`), value checks, and stack-buffer encoding into a single pass in `try_unparse_fixed_binary_sequence` for aligned sequences `<= 256` bytes.

---

## 3. `no_std`, Embedded & Memory Footprint Review

- **`no_std` & Embedded Cortex-M3 (`thumbv7m-none-eabi`):**
  - `cargo check --no-default-features -p dfdl-core` — **PASS**
  - `cargo check --no-default-features --target thumbv7m-none-eabi -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` — **PASS**
  - Stack `[u8; 4]` in `peek_first_pattern_char` and single-pass stack buffer (`<= 256`B) in unparse avoid unnecessary heap pressure on embedded targets.
- **`SemanticTerm` Footprint (`dfdl-benchmark --qualify`):**
  - Boxing `CompiledLookAheadDispatch` inside `ChoiceParseDispatch::Direct` (`Option<Box<CompiledLookAheadDispatch>>`) prevented `SemanticTerm` bloat (intermediate unboxed 440B -> final **`400` bytes**, identical to baseline `400` bytes).
  - All other core IR/SIR sizes remain bounded: `SemanticSchema = 600`B, `ResolvedProperties = 1008`B, `TermExprPlan = 424`B, `CompiledExprEntry = 216`B, `PropertyStore = 208`B, `PropertyBinding = 64`B, `IndexedValueStore = 200`B.

---

## 4. Performance Benchmark & Telemetry Results (`dfdl-benchmark --qualify`)

Comparison against recorded pre-edit baseline (`SemanticTerm = 400`B):

| Metric | Baseline | After Optimizations | Delta |
|---|---:|---:|---|
| `SemanticTerm` size | 400 B | **400 B** | 0 B |
| Parse: W1 Fixed Binary (Fused / Allocs) | 812 ns / 9 | **817 ns / 9** | Noise (~0.6%) |
| Unparse: W1 Fixed Binary (Mean) | 688 ns | **647 ns** | **-6.0%** |
| Unparse: W1 Fixed Binary (Fused / Allocs) | 509 ns / 2 | **452 ns / 2** | **-11.2%** (`5.90x` vs Gen `2.67 µs`) |
| Parse: W2a Repeated Multi-Msg (Mean) | 6.10 µs | **4.80 µs** | **-21.3%** (`35.53 MB/s`) |
| Parse: W2a Repeated Multi-Msg (Fused / Allocs / H/F) | 5.42 µs / 61 / 4/7 | **4.12 µs / 49 / 3/6** | **-24.0%**, **-12 allocs**, **+1 fused plan** |
| Unparse: W2a Repeated Multi-Msg (Mean) | 4.19 µs | **2.85 µs** | **-32.0%** (`63.33 MB/s`) |
| Unparse: W2a Repeated Multi-Msg (Fused / Allocs / H/F) | 4.30 µs / 42 / 4/7 | **2.68 µs / 29 / 3/6** | **-37.7%**, **-13 allocs**, **+1 fused plan** |
| Parse: W2b Repeated uint32x64 (Fused / Allocs) | — | **1.10 µs / 2** | `6.48x` vs Gen (`7.11 µs` / 6) |
| Unparse: W2b Repeated uint32x64 (Fused / Allocs) | — | **642 ns / 3** | `9.27x` vs Gen (`5.95 µs` / 3, `336.33 MB/s`) |

---

## 5. Final Verification Matrix (All Executed After Final Code Edit)

- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
- `cargo check --no-default-features -p dfdl-core`: **PASS**
- `cargo check --no-default-features --target thumbv7m-none-eabi -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers`: **PASS**
- `cargo test --release -p dfdl-core --lib`: **582 passed; 0 failed**
- `cargo test --release -p dfdl-core --tests`: **582 lib + 57 integration across 10 test suites (`9, 5, 6, 3, 5, 2, 4, 7, 7, 9`), 0 failed**
- `cargo test --release -p dfdl-schema`: **194 unit + 9 `w01_w07_differential` passed; 0 failed**
- `cargo test --release -p dfdl-jit`: **23 unit + 1 `test_dump_assembly` + 2 `test_faketdl_comparison` passed; 0 failed** (`4` + `1` pre-existing `#[ignore]` microbenchmarks)
- `cargo test --release -p dfdl-benchmark`: **19 passed; 0 failed** (including `faketdl_fb_plans >= 2`)
- `cargo test --release -p dfdl-payload-generator`: **4 unit + 21 integration passed; 0 failed**
- `cargo test --release -p dfdl-tests`: **194 passed; 0 failed; 2 ignored** (pre-existing ignored cases)
- `cargo run --release -p dfdl-benchmark -- --qualify`: **PASS**
