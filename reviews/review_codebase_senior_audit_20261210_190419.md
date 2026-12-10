# Senior Software Developer Architectural & Maintainability Review — `AI-DFDL` Workspace

**Date:** `2026-12-10 19:04:19`  
**Scope:** Full 11-crate workspace (`crates/dfdl-*`) — architecture, cyclomatic complexity, concerns separation, `.pest` vs. hand-written parsers, memory safety (`unsafe`), error handling, lint hygiene, and test maintainability.  
**Type:** Read-only code & architecture audit (no source files modified).  
**Environment Note:** `/` currently reports `99%` disk usage (`264 MiB` free); clean `target/` before running workspace-wide `cargo` builds or TDML test runs.

---

## 1. Executive Summary & Codebase Metrics Snapshot

The workspace comprises **216,699 total Rust LOC** across **11 crates** (**102,488 production LOC** in 221 files; **114,211 test LOC** across 75 test/example files plus inline `#[cfg(test)]` blocks), supported by **5 `.pest` grammars (324 LOC)**.

| Crate | Prod Files | Prod LOC | Test Files | Test LOC | Total LOC |
|---|---:|---:|---:|---:|---:|
| `dfdl-core` | 140 | 62,342 | 39 | 86,279 | 148,621 |
| `dfdl-schema` | 22 | 16,603 | 9 | 9,466 | 26,069 |
| `dfdl-tests` | 11 | 5,570 | 14 | 10,041 | 15,611 |
| `dfdl-regex` | 7 | 4,312 | 0 | 457 | 4,769 |
| `dfdl-jit` | 8 | 3,128 | 2 | 1,638 | 4,766 |
| `dfdl-payload-generator` | 9 | 3,111 | 3 | 1,266 | 4,377 |
| `dfdl-example` | 2 | 1,624 | 7 | 2,596 | 4,220 |
| `dfdl-layers` | 12 | 2,070 | 0 | 479 | 2,549 |
| `dfdl-xml` | 5 | 1,397 | 0 | 610 | 2,007 |
| `dfdl-benchmark` | 3 | 1,665 | 0 | 276 | 1,941 |
| `dfdl-dump` | 2 | 666 | 1 | 1,103 | 1,769 |
| **Total** | **221** | **102,488** | **75** | **114,211** | **216,699** |

### What Is Working Well (and Recent Improvements)
- **Strict panic/safety hygiene in core crates:** `dfdl-core` enforces `#![forbid(unsafe_code)]` and `#![no_std]` + `alloc`. Across all 11 crates, production code has **0** `#[allow(clippy::unwrap_used)]`, **0** `#[allow(clippy::panic)]`, **0** `#[allow(clippy::indexing_slicing)]`, **0** `#[allow(clippy::arithmetic_side_effects)]`, and **0** `TODO`/`FIXME`/`unimplemented!` markers.
- **Completed structural improvements since the `2026-12-09` audit:**
  - Typed `DFDLErrorCode` + `core::error::Error` replaced semantic error-text `.contains(...)` control-flow branches in `dfdl-core`/`dfdl-schema`.
  - Typed `PropertyMeta` replaced `"__dfdl_*"` sentinel keys in `PropertyStore`.
  - `ParserEngine<'a>` and `UnparserEngine<'a>` were de-monomorphized over `?Sized` `BitReader<dyn ByteSource + 'a>` / `BitWriter<dyn ByteSink + 'a>`.
  - `dfdl_expression.pest` (`standalone_path`), `dfdl_entities.pest` (`delim_alt_full`), and `calendar_props.pest` were anchored and connected, and `CompiledZonedPattern` is precompiled at schema build time.

### Top Remaining Architectural Pain Points
1. **P0 soundness bugs in `dfdl-jit`:** Safe public compile APIs accept unvalidated `pub` layout structs, non-power-of-two scalar `dst_size` triggers out-of-bounds Cranelift heap load/stores, and 0-byte choice branch encoding performs an OOB 1-byte write.
2. **6 behavioral validation contradictions** between `dfdl-schema` and `dfdl-core` (four overlapping validation stages disagree on `occursStopValue`, `occursCount` paths, `literalCharacter` `nilValue`, `binaryPackedSignCodes`, `byteOrder`+`bitOrder`, and coercion/alignment).
3. **Extreme file & function sizes:** `kernel/unparser/groups.rs` is **6,334 LOC** with an **86.9% copy-pasted** suspension replay engine (~400 duplicate lines) and **16–20 parameter** functions; `dfdl-core` and `dfdl-schema` contain **26+ functions >350 LOC**, **4 functions >1,000 LOC**, branch-proxy complexity up to **354**, and nesting depth up to **15**.
4. **Cross-layer inversion:** Bidirectional imports between `kernel::parser` and `kernel::unparser`, upward calls from `schema`/`expr` into `kernel::parser`, an **8-domain 1,580-LOC** `util.rs` junk drawer, and test mocks shipped in production `dfdl-layers`.
5. **Remaining `.pest` bypasses & duplicate parsers:** Unparser delimiter unescaping and parser delimiter splitting bypass `dfdl_entities.pest`, `number_pattern.rs` maintains a ~518-LOC duplicate fallback compiler, and ISO-8601/XSD date/time/timezone parsing is hand-rolled **5 times** across the workspace.

---

## 2. P0 Correctness, Memory Safety & Soundness Findings

### 2.1 `crates/dfdl-jit/` — 3 Soundness Bugs Across the 13 `unsafe` Sites

Of the 13 `unsafe` sites in `dfdl-jit` (`compiler/mod.rs:52, 67-68, 94, 204-205, 230-231, 257, 331-332`; `compiler/structure.rs:300, 506`), `JitScalar` `get_value`/`set_value` bounds checks and `Send`/`Sync` invariants are sound, **but calling JITted `decode_fn`/`encode_fn` is unsound in three concrete ways**:

1. **Unvalidated `pub` Layout Inputs From Safe Rust (`lib.rs:14-19`, `layout.rs:17-70`, `structure.rs:48, 314`):**  
   `JitRecordLayout`, `JitFieldMeta`, and `JitBranchLayout` expose all `pub` fields, and `compile_record_with_options` / `compile_encoder_with_options` are safe `pub fn`s that emit Cranelift memory operations without validating that field/branch offsets and sizes stay within `min_wire_bytes` and `record_size`. A safe caller can pass `dst_offset: 1_000_000` with `record_size: 8` and trigger arbitrary OOB memory R/W via safe `decode()`/`encode()`.  
   - **Fix:** Validate all layout invariants at entry to `compile_record_with_options` and `compile_encoder_with_options` (or encapsulate layout fields with a validated constructor).

2. **OOB Heap Read/Write on `Decimal` / `Integer` / `NonNegativeInteger` & Unaligned `String` / `HexBinary` (`layout.rs:489-559, 749-760, 814-835`, `compiler/binary.rs:90-102, 152-159, 294-304`):**  
   - `get_simple_type_bit_length` returns `Ok(l)` for any `lengthKind="explicit"` type before the type check at `layout.rs:807`.
   - `DfdlSimpleType::is_numeric()` (`dfdl-core/src/infoset/value.rs:108-124`) returns `true` for `Decimal`, `Integer`, and `NonNegativeInteger`; `get_dst_storage_info` (`layout.rs:833`) assigns them `dst_size = byte_len` (e.g., `3`, `5`, `6`, `7`, `16`), and gives `xs:integer` `is_signed = false`. Unaligned 20-bit `String`/`HexBinary` also receives `dst_size = 3`.
   - In `store_decoded_scalar` (`binary.rs:90-102`), `_` falls through to `store(I32/I64)`, writing 4 or 8 bytes into a 3-byte slot (OOB corruption). In `load_encoded_scalar` (`binary.rs:152-159`) and `emit_encode_fused_bitfields` (`binary.rs:294-304, 332-342, 373-383, 417-431`), `_` falls through to `load(I32/I64)`, reading up to 5 bytes past `src` (OOB UB). Additionally, `word_bytes <= 4` in fused bitfield encode loads `I32` for 8-byte `xs:long` (`dst_size = 8`), reading the wrong half on big-endian hosts.
   - **Fix:** Whitelist supported `DfdlSimpleType` variants explicitly in `layout.rs`, reject `Decimal`/`Integer`/`NonNegativeInteger` and non-byte-aligned `String`/`HexBinary`, and restrict scalar loads/stores strictly to `dst_size ∈ {1, 2, 4, 8}`.

3. **Empty Choice Branch Tag OOB Write, `i32` Offset Wrap & Unbounded IR Unroll (`compiler/structure.rs:134, 429-431, 530-544`, `compiler/text.rs:20-44`):**  
   - At `structure.rs:429-431`, when encoding a choice branch whose `min_wire_bytes == 0`, the runtime length check passes for empty `dst`, and then unconditionally executes `bcx.ins().store(..., tag_val, dst, tag_offset)` — writing 1 byte out of bounds.
   - Offsets are cast unconditionally with `as i32`; layouts > `i32::MAX` wrap negative into Cranelift `Offset32` (negative OOB pointer access). Large fixed fields also cause `emit_chunked_copy` (`text.rs:29`) and `emit_fill_wire_bytes` (`structure.rs:530`) to unroll >1M IR instructions into one basic block (compile-time OOM).
   - *(Secondary `dfdl-jit` issues)*: `MachMemFlags::new().with_notrap()` (`compiler/mod.rs:20`) weakens compiler guardrails on conditionally valid pointer loads (`structure.rs:145, 238`); error reporting for short branch buffers (`compiler/mod.rs:105-114, 268-277`) reports `layout.min_wire_bytes` instead of the selected branch's required length.

---

### 2.2 Six Behavioral Contradictions Between `dfdl-schema` and `dfdl-core`

Validation is currently split across **four overlapping layers** (`dfdl-schema` parse time, `dfdl-schema` lowering, `dfdl-core` property resolution, and `dfdl-core` `validate_schema_ir` / `validate_query_style_paths`), producing contradictory semantics:

| Feature / Property | `dfdl-schema` behavior | `dfdl-core` behavior | Impact |
|---|---|---|---|
| **`occursStopValue`** | `pre_resolution.rs:104-147`: allows `{expr}` and `%ES;` on all simple types; coerces via `helpers::coerce_dfdl_value`. | `builder.rs:818-887`: rejects `{expr}`; bans `%ES;` except `String`/`HexBinary`; validates via `parse_typed_literal_token`. | Different schemas rejected depending on entry path / compiler vs builder. |
| **`occursCount` expressions** | `pre_resolution.rs:630-705`: bans non-braced integer literals; allows single-step relative paths & `.`; skips predicates/`node()` checks. | `resolution/groups.rs:140-152` allows constant `usize`; `schema/ir/schema.rs:1208-1282` rejects non-`..` relative paths and validates `fn:count(..)`/`fn:exists(..)` & predicates. | Divergent path & literal acceptance. |
| **`nilKind="literalCharacter"`** | `pre_resolution.rs:488-531`: splits whitespace so multi-entry char lists (e.g. `"- 0"`) pass; permits `{expr}` on `logicalValue`. | `resolution/nil.rs:54-81, 116-119`: checks `decoded.chars().count() != 1` on the unsplit string (rejecting whitespace lists) and treats `nilValue` as never an expression (`L154`). | Rejection asymmetry on valid multi-token character lists. |
| **`binaryPackedSignCodes`** | `repr_checks.rs:14-45`: allows any upper/lowercase `A..F` hex nibbles as long as `a != b`. | `util.rs:183-254` (`resolution/number_binary.rs:72`): strictly enforces DFDL §13.7.1.2 uppercase subsets (`pos∈{A,C,E,F}`, `neg∈{B,D}`, `uns==F`). | Lowercase or spec-invalid sign codes behave inconsistently. |
| **`byteOrder='bigEndian'` + `bitOrder='LSBF'`** | `repr_checks.rs:761-768` (`lower/groups.rs:84-96`): checks defaulted `resolved_props.byte_order` (rejects implicit `bigEndian` under `LSBF`). | `resolution/framing.rs:102-110`: guards on `byte_order_explicit`. | Implicit `byteOrder` under `LSBF` behaves differently in lowering vs resolution. |
| **Type coercion & implicit alignment** | `lower/helpers.rs:11-183`: `coerce_dfdl_value` returns `DfdlValue::String` for `HexBinary`, skips leap-year/month bounds, accepts Rust `"inf"`/`"nan"`, rejects `"-0"` for `nonNegativeInteger`; `compute_implicit_alignment` hardcodes `1`/`8` bits (ignoring UTF-16/32). `repr_checks.rs:1186` also hardcodes `8` bits. | `infoset/value.rs:190-264` (`DfdlSimpleType::coerce_value`) & `builder.rs:570-637, 748-775`: proper `HexBinary` variant, full bounds, and `encoding_mandatory_alignment_bits(&encoding)`. Also `lower/groups.rs:99-195` vs `builder.rs:656-708, 1128` drift on `initiatedContent="yes"`. | Wrong alignments for UTF-16/UTF-32 and buggy static coercion hints. |

---

### 2.3 Verified Runtime/Compile-Time Bugs & OOM Hazards

- **Per-character pattern recompilation (`dfdl-schema`):** `repr_checks.rs:951` calls `validate_binary_calendar_pattern(cal_pattern, *st, rep_name)?` **inside the character loop** on every ASCII alphabetic character of `cal_pattern`, then calls it again at `L1169` (`O(N^2)` work).
- **O(N²) query scan & swallowed limits (`dfdl-core/src/infoset/tree/query.rs`):** `find_elements_in_tree_impl` (`L329-L363`) re-runs `child_elements.clone().any(...)` for every child under `Unprefixed` + `PreferDefaultNamespace`; 12 `let _ = try_push(...)` calls (`L146..L465`) swallow `ImplementationLimit` allocation failures.
- **Parser vs. unparser `ensure_bit_order` & decimal drift:**
  - `kernel/parser/mod.rs:1230-1248` reports `(rem + 1)` without `DFDLErrorCode::NotByteAligned`, whereas `kernel/unparser/mod.rs:1411-1430` reports `(bit_pos + 1)` with `DFDLErrorCode::NotByteAligned`, and `unparser/mod.rs:634-645` keeps a third inline copy reporting `(rem + 1)`.
  - `kernel/parser/element/coercion.rs:888-905` (`is_valid_decimal_lexical`) rejects `e`/`E`, while `kernel/unparser/element/validation.rs:1035-1078` accepts scientific notation inline.
- **PUA control-char remapping asymmetry (`dfdl-core/src/util.rs:1032-1063`):** `remap_raw_chars_to_pua` doc comments claim `0x0D` and `0x7F` are mapped to PUA, but the implementation skips `0x0D` and omits `0x7F`, asymmetric with `remap_pua_to_raw_chars` (`L1059-L1063`).
- **`dfdl-regex` unbounded VM stacks (`crates/dfdl-regex/src/vm.rs:351, 361, 418, 426`):** `DEFAULT_MAX_STEPS = 32_000_000` caps CPU, but `backtrack_stack` and `undo_log` have no frame cap or `try_reserve` — nested quantifiers can abort with OOM before hitting step limit.
- **`dfdl-layers` OOM, AIS padding & silent fallbacks:**
  - `fixed_length.rs:115-117` calls unbounded `buffer.resize(fixed_len, 0u8)`; `base64.rs:22` discards `try_reserve` failure (`let _ = decoded.try_reserve(...)`).
  - `ais.rs:125-136` calls `dearmor_ais_payload` (discarding `exact_bit_length`), exposing up to 6 trailing zero bits as `Transformed` payload.
  - `check_digit.rs:40-71` misses `Byte`/`UnsignedByte`/`UnsignedLong` for `length` and silently falls back to `10`.
- **`dfdl-payload-generator` bugs (currently open files):**
  - `valid.rs:94, 197-298`: `visited: &mut BTreeSet<NodeId>` is allocated and threaded everywhere, **never inserted into or checked** -> stack overflow on cyclic schemas.
  - `valid.rs:118-136`: hardcoded STANAG 5602 magic-byte check (`bytes[0] == 0x49 && bytes[1] == 0x36`, `"I6"`) overwrites offsets `2..4`, `10`, and the last 2 bytes of *any* schema payload starting with `"I6"`.
  - `valid.rs:110, 112-116, 416`: drops `writer.flush()` result, silently truncates payloads exceeding `max_payload_size`, and emits `DfdlValue::Double(42.0)` instead of `DfdlValue::Decimal` for `DfdlSimpleType::Decimal`.
  - `pcap.rs:219-220`: `(8 + payload.len()) as u16` / `(20 + udp_len) as u16` silently wraps modulo 65536 for payloads > 65,507B.
  - `syntax.rs:89`: `(*b as i16).saturating_add(*delta as i16) as u8` wraps negative deltas to `200+` instead of clamping `.max(0)` like the `2`/`4`-byte arms, and truncates `delta: i32` to `i16`.
  - `main.rs:95-103, 155-219, 292-298`: `parse_byte_size` accepts negative/NaN/Inf floats; invalid `--count`/`--port`/`--src-ip`/`--max-size`/`--transport` flags silently fall back to defaults.
- **`dfdl-xml` namespace & error-location bugs (`reader.rs:570-605, 666`):** `permissive_namespaces` is honored on element names (`resolve_qname`) but ignored on attribute QNames (`finalize_start_element`); `self.ns_stack` is pushed before attribute validation so attribute errors leak a scope frame; tokenizer errors hardcode `SourceLocation::at_offset(0)`.

---

## 3. Extreme Cyclomatic Complexity & Monoliths

### 3.1 Worst Production Files & Complexity Hotspots

All metrics below exclude `#[cfg(test)]` blocks. (`parse_atom` in `dfdl-regex/src/parser.rs:216-258` was flagged by automated brace scanning at 1,218 LOC due to module layout, but manual inspection confirms `parse_atom` itself was already refactored to 43 LOC, while `parser.rs` as a whole is 1,433 LOC.)

| Symbol | Location | Span LOC | CC Proxy | Max Depth | Key Problem |
|---|---|---:|---:|---:|---|
| `validate_binary_and_text_resolved` | `dfdl-schema/.../validation/repr_checks.rs:48-1230` | 1,183 | ~354 | 11 | 12 validation passes + O(N²) char-loop pattern check + duplicated checks |
| `read_text_payload` | `dfdl-core/.../parser/text/read_payload.rs:153-1183` | 1,031 | ~346 | 14 | Cross-product of `LengthKind` × byte/sub-byte × escape × trim/pad |
| `decode_text_scalar_value` | `dfdl-core/.../parser/text/parse_scalar.rs:24-1220` | 1,197 | ~341 | 9 | Entire file is 1 function dispatching every simple type |
| `lookup_dfdl_property` | `dfdl-core/src/schema/ir/properties.rs:1418-1840` | 423 | ~312 | 6 | 110+ match arms; inline enum→str mapping for 33 enums (`enums.rs` lacks `as_str`) |
| `validate_element_pre_resolution` | `dfdl-schema/.../validation/pre_resolution.rs:13-1015` | 1,003 | ~276 | 11 | Overlaps heavily & contradicts `builder.rs` / `schema.rs` |
| `resolve_qname_properties` (container file) | `dfdl-schema/src/compiler/annotations.rs` (`parse_annotation_container` `L967-1461`, 495 LOC) | 1,708 file | ~245 | 10 | Abuses `add_assert_error` as generic SDE queue; leaks `"badElementFormProperty2"` at `L1073` |
| `unparse_binary_value_for_type` | `dfdl-core/.../unparser/element/binary.rs:118-930` | 813 | ~244 | 8 | Int, float, BigInt/Decimal, BCD/packed/zoned, hexBinary in one match |
| `parse_element_node` | `dfdl-schema/src/compiler/elements.rs:441-1235` | 795 | ~232 | 9 | 7-flag streaming XML state machine; duplicates `schema_doc/types.rs` |
| `unparse_sequence_members` | `dfdl-core/.../unparser/groups.rs:1671-2567` | 897 | ~208 | 10 | Separator suppression + OVC suspensions + hidden groups + arrays |
| `validate_unparse_value` | `dfdl-core/.../unparser/element/validation.rs:269-1085` | 817 | ~202 | 8 | Giant `(val, st)` validation matrix bundled with measurement engine |
| `try_match_nil_text` | `dfdl-core/.../element/occurrence/nil.rs:215-980` | 766 | ~198 | 10 | Delimiter scanning, justification padding, %ES;/%WSP* matching |
| `TdmlTestSuite::parse_xml` | `dfdl-tests/src/tdml/parser.rs:209-1002` | 794 | ~186 | 12 | 35+ local mutable state variables in one streaming loop |
| `write_prefix_length_desc` | `dfdl-core/.../unparser/framing.rs:844-1528` | 685 | ~183 | 9 | Nested prefixes, 5 binary/text encodings, bitOrder shifts |
| `coerce_and_validate_ivc_value` | `dfdl-core/.../parser/element/coercion.rs:113-885` | 773 | ~181 | 8 | Full XSD coercion matrix; bundled with nil helpers |
| `eval_expr_fn_call` | `dfdl-core/src/expr/eval/mod.rs:343-1479` | 1,136 | — | — | Contains a 645-LOC `valueLength`/`contentLength` arm + duplicate `unwrap_node_target` |
| `parse_binary_value` | `dfdl-core/src/kernel/parser/binary.rs:395-1618` | 1,224 | br~349 | 10 | Highest branch count in `kernel/` |
| `parse_element_with_separators_inner` | `dfdl-core/src/kernel/parser/element/mod.rs:191-1391` | 1,201 | br~182 | 9 | 5 `OccursCountKind` modes + IVC + scalar fast-path + PoU loop |
| `parse_sequence_term` | `dfdl-core/.../parser/groups/sequence.rs:14-519` | 506 | ~132 | **15** | Deepest nesting in `kernel/`; 280 LOC layer exec inline |
| `parse_top_level_simple_type` | `dfdl-schema/.../schema_doc/types.rs:199-567` | 369 | ~98 | **15** | Redundant `if !st_name.is_empty()` at `L218`; diverges from `elements.rs` |
| `AdexpMessageView::from_infoset` | `dfdl-example/src/lib.rs:391-627` | 237 | ~61 | **15** | 13 mutable `Vec`s + 14 inline tag parsers |

### 3.2 Concrete Decomposition Blueprints

1. **`kernel/unparser/groups.rs` (6,334 LOC, 127 `.clone()`):** Interleaves 5 subsystems: static `term_can_suspend` schema walking (runs `PropertySyntax::parse` at runtime `L993, L1850, L2612, L3967` — precompute on `CompiledTerm`), choice branch/emptiness logic, ordered sequence/separator loop, unordered sequence loop, and suspension capture/replay.
   - **Immediate ~400 LOC win:** `resolve_unordered_suspensions` (`L5448-5869`, 422 LOC) and `resolve_and_splice_suspensions` (`L5871-6332`, 462 LOC) share **86.9% identical lines (384/422)** differing only in a trailing boolean and cursor tracking; merge into `resolve_suspensions(mode: ReplayMode)`.
   - Split into `unparser/groups/{mod, choice, emptiness, ordered, unordered, suspension_replay}.rs` and bundle the 16–20 parameter capture/eval functions (`suspend_unordered_tail` 20 args, `eval_suspended_segment` 19 args, `suspend_ovc_and_capture_tail` 18 args, `capture_sequence_tail` 16 args) into `TailCaptureCtx` / `SegmentEvalCtx`.
2. **`kernel/unparser/mod.rs` (3,419 LOC):** Extract prefix fixed-point loop (`L2362-2644`) into `unparser/prefix.rs` and nil/empty logic (`L2751-3417`) into `unparser/element/nil.rs`; decompose `unparse_term_internal` (801 LOC) and `unparse_element_with_index_internal` (820 LOC).
3. **`kernel/unparser/element/validation.rs` (2,103 LOC):** Split value validation (`L15-1210`) from the **content/value length measurement engine** (`L1217-2103` -> `unparser/measure.rs`), collapsing the 15–20 arg measurement APIs into `MeasurementRequest<'a>`.
4. **`kernel/parser/` mega-modules:** Split `read_text_payload` by `LengthKind` + extract `parser/text/escape.rs`; split `decode_text_scalar_value` by type family; split `parse_binary_value` by encoding family; extract `parser/groups/layer_exec.rs` from `parse_sequence_term`; split `parser/element/checks.rs` (2,269 LOC) into `asserts.rs`, `length.rs`, `prefix.rs`, `xml_validate.rs`.
5. **`dfdl-schema/src/compiler/`:**
   - Remove redundant post-resolution checks from `repr_checks.rs` & `pre_resolution.rs`; split remaining checks by domain.
   - Deduplicate `simpleType`/`union`/`restriction`/facet parsing between `elements.rs` and `schema_doc/types.rs` and extract a single `XsdSchema::resolve_simple_type_chain` helper (currently duplicated 5+ times with `for _ in 0..32` across `types.rs`, `groups.rs`, `validation.rs`, `type_resolution.rs`, `rep_type_and_facets.rs`).
   - Replace hand-parsing of 18 properties in `resolve_prefix_length_descriptor_with_depth` (`type_resolution.rs:1210-1337`) with `PropertyStore::to_resolved_properties_with_limits`.
   - Delete dead `ct_sites` code (`lower/validation.rs:824-855`), wasted `let _ = scheme_store.to_resolved_properties(None);` (`annotations.rs:946`), TDML fixture leak (`annotations.rs:1073`), and duplicate `minInclusive`/`maxInclusive` blocks (`elements.rs:360-433` vs `type_resolution.rs:551-601`).
   - Pre-resolve `schema.global_format` once in `lower_schema_to_ir_with_builder` instead of cloning & re-resolving on every sequence (`lower/groups.rs:411-428`).

### 3.3 Parameter Explosion (`42` Production `#[allow(clippy::too_many_arguments)]`)
**36 of 42** production `too_many_arguments` suppressions sit in `dfdl-core/src/kernel/` (worst: `measure_element_content_core` 20 args, `suspend_unordered_tail` 20 args, `eval_suspended_segment` 19 args, `suspend_ovc_and_capture_tail` 18 args, `capture_sequence_tail` 16 args, `read_sub_byte_delimited_escaped` 15 args, `parse_single_unordered_element_occurrence` 13 args). In `dfdl-tests/src/tdml/roundtrip.rs:485`, `#[allow(clippy::too_many_arguments)]` is now **stale** (the function only takes 6 arguments). In `dfdl-jit/src/layout.rs:310`, `flatten_term` threads 8 mutable cursors that belong in a `LayoutBuilder<'a>` struct.

---

## 4. Concerns Separation & Architectural Layering Violations

1. **Bidirectional `kernel::parser ↔ kernel::unparser` imports + upward `schema`/`expr` dependencies:**
   - `unparser/` imports from `parser::{calendar, numbers, rounding, delimiters, element}` at **60+ call sites** (while `parser/numbers/mod.rs` and `parser/calendar/format.rs` actually house the unparser/expression formatters!).
   - `parser/` reaches back into `unparser::element::check_raw_byte_pad_encoding` (`nil.rs:791`, `read_payload.rs:1103`).
   - `expr/eval/navigation.rs` imports `parser` formatters; `schema/builder.rs` (`L239, L866, L956`) and `expr/properties/resolution/calendar.rs` (`L82, L94, L253`) call up into `kernel::parser`.
   - `schema/ir/schema.rs` (2,342 LOC) embeds ~1,680 LOC of static XPath path analysis alongside IR data structs.
   - **Target architecture:** Extract direction-agnostic codecs, syntax validators, rounding, delimiters, nil/coercion, and prefix-unit math into `dfdl-core/src/kernel/shared/` (or lower-level `codec/` + `expr::properties` modules) and isolate graph/XPath IR verification in `dfdl-core/src/schema/validate/`, ensuring strictly acyclic downward dependencies.

2. **`dfdl-core/src/util.rs` (1,580 LOC) — 8-Domain Junk Drawer:**
   Only ~100 of 1,222 non-test LOC fit *"checked arithmetic, checked slicing, and fallible collection ops"* (`L20-81`, `L144-176`, `L1154-1194`). The remaining ~1,100 LOC should be separated cleanly (preserving `pub use` re-exports in `util.rs` during migration):
   - Packed decimal / BCD / IBM4690 codecs (`L183-734`, 552 LOC) -> `codec/packed.rs`
   - IBM 390 HFP floats (`L738-932`, 195 LOC) -> `codec/ibm390.rs`
   - Exact decimal scaling (`L937-1023, L1199-1221`, 110 LOC) -> `codec/decimal.rs`
   - XML Infoset PUA remapping (`L1035-1073`, 39 LOC) -> `infoset/pua.rs`
   - Arbitrary-width byte ordering (`L1103-1150`, 48 LOC) -> `io/byte_order.rs`
   - `DfdlSimpleType` metadata (`L88-140`, 53 LOC) -> methods in `infoset/value.rs`

3. **`dfdl-core/src/infoset/` Mixing & Performance:**
   - `tree/mod.rs` (942 LOC) mixes data model, recursive tree walks (`count_nodes_in_elem`, `strip_hidden_*`), and `InfosetBuilder`; exposes two conflicting sibling APIs (`find_sibling_in_parent` vs `find_sibling_element`); copy-pastes `split(':').next_back()` 15+ times; and swallows `try_add_child`/`try_push_step` limits (`L424, L474, L497, L571`).
   - `tree/serializer.rs` (`InfosetTreeSource`): claims to stream, but eagerly clones the entire tree via recursive `flatten_element`, then clones every `InfosetEvent` a **second time** in `next_event`.
   - `value.rs` (1,061 LOC) mixes domain types, XSD lexical checks, float coercion, formatting, and tests — and loses `Integer`/`NonNegativeInteger` identity because `DfdlSimpleType` has 19 variants while `DfdlValue` has 17.

4. **Engine State Bloat & Allocation Hot Spots:**
   - `ParserEngine` (`parser/mod.rs:97-139`, 26 `pub(crate)` fields) wraps `reader` in `RefCell::new(reader)` at **9 separate sites** to construct `ExprContext`; replace with a single `ParserEngine::with_expr_context`.
   - `UnparserEngine` (`unparser/mod.rs:82-123`, 28 `pub(crate)` fields) allocates `base_path` + `Vec<PathStep>` + formatted `String` keys on **every unparsed element** to maintain an unbounded `unparsed_start_bits: BTreeMap<String, usize>`, and `fork_scratch` (`L2443-2480`) deep-clones `unparsed_start_bits` + `content_length_cache` on up to **4 prefix-length passes per prefixed element**. Meanwhile, `unparser/element/validation.rs:1286-1358` hashes values using `format!("{:?}", val)` per node on the cache lookup path.

5. **Crate Boundary Leaks & Cross-Crate Duplication:**
   - `dfdl-layers/src/lib.rs:55-64` registers Daffodil test mocks (`stl.rs`, 339 LOC) and unimplemented `gps_sps.rs` (91 LOC) in production.
   - `dfdl-payload-generator` depends on `dfdl-example` (`main.rs:12`) and bakes STANAG 5602 logic directly into generic `valid.rs`.
   - Duplicated XML Infoset serializers (`dfdl-dump/src/lib.rs` vs `dfdl-example/src/lib.rs`), PCAP/UDP parsers (`dfdl-payload-generator/src/pcap.rs` vs `dfdl-example/src/pcap.rs`), and XML Infoset comparators (`dfdl-benchmark/src/lib.rs` vs `dfdl-tests/src/tdml/infoset.rs`).

---

## 5. `.pest` Grammars vs. Hand-Written Parsers

Existing `.pest` grammars in `dfdl-core`: `dfdl_expression.pest` (66 LOC), `dfdl_entities.pest` (24 LOC), `number_pattern.pest` (175 LOC), `calendar_pattern.pest` (23 LOC), `calendar_props.pest` (36 LOC).

### Category A — Move Into / Stop Bypassing Existing `.pest` Grammars

1. **`decode_unparse_delimiter_pieces` (`unparser/framing.rs:93-187`, 95 LOC):** Manually scans 16 `starts_with` prefixes before falling back to Pest-backed `decode_dfdl_character_entities`, and uses `rest.find(';')` which diverges from `dfdl_entities.pest:20` (`ident_body`) across unescaped `%`. Route through `entity_parser::parse_delim_alt_tokens`.
2. **`first_delimiter_alternative` (`kernel/parser/delimiters/mod.rs:17-48`):** Duplicates `dfdl_entities.pest` `Rule::delim_list` with the same `rest.find(';')` divergence; expose a `first_delim_alt` rule or slice via `entity_parser::parse_delim_alternatives`.
3. **Repeated hex/dec entity decoding (`expr/properties/entities.rs` & `schema/ir/delimiter.rs`):** 6 duplicate copies of `u32::from_str_radix`/`parse` + `uppercase_x`/`has_d_prefix` checks over `RawEntityToken`; move into `RawEntityToken::decode_char`.
4. **Post-Pest cleanup & discarded ASTs in `expr/parser.rs`:**
   - `parse_path_from_pair` (`L334-475`, 142 LOC, depth 12) re-checks `starts_with('/')`, raw axis strings (`"parent::"`, `"@"`, etc.), and `[`/`]` slicing, and builds + throws away `ExprAst` when `trimmed.parse::<usize>()` succeeds. Encode `text()`, `double_literal`/`decimal_literal`, and `int_predicate` directly in `dfdl_expression.pest`.
   - `build_var_ref` / `build_fn_call` re-parse `QName::parse_element_name(pair.as_str())` on already-tokenized QName pairs.
5. **Parallel `diag_pattern` fallback compiler (`schema/ir/number_pattern.rs:724-1242`, ~518 LOC):** Maintains a second affix/body/V/P/@/E pattern compiler alongside `strict_pattern`; collapse onto `strict_pattern` + minimal diagnostics where covered.
6. **5× duplicated ISO-8601 / XSD date, time & timezone parsers:** `calendar/iso.rs:235-489` (runtime) alongside `calendar_props.pest`, `infoset/value.rs:352-579`, `expr/eval/operators.rs:10-28`, `expr/eval/functions/xpath/calendar.rs:13-31`, and `schema/ir/properties.rs:2543-2590` (`cal_to_utc_ms`). Keep `calendar/iso.rs` as the single zero-alloc canonical runtime parser (incorporating `value.rs`'s overflow-safe `rem400` leap-year logic) and delete the other 4 copies.
7. **2× `parse_decimal_parts`:** `schema/ir/properties.rs:2487` and `expr/eval/operators.rs:386` duplicate decimal lexical splitting.

### Category B — Structured Parsers Needed (No Pest Required)

- **~18 ad-hoc QName/Clark splitters** across `dfdl-core`, `dfdl-schema`, and `dfdl-tests` despite `QName::parse`/`StepTarget::parse` in `types.rs` (including duplicate `resolve_qname_ns` in `lower/validation.rs:111` & `complex_type.rs:140`) -> add a zero-copy `QNameRef::parse(&str) -> QNameRef<'_>` in `types.rs`.
- **`PrefixLengthDescriptor::from_legacy_desc` / `to_legacy_desc` (`schema/ir/enums.rs:620-758`, 139 LOC):** Hand-written parser for a colon/`@` DSL where `to_legacy_desc` has **0 callers** -> replace with `from_primitive_type(name: &str)`.
- **TDML ad-hoc XML scanners (`tdml/parser.rs:53-134`, `tdml/infoset.rs:74-96`):** Expose raw attribute/tag spans from `dfdl-xml::XmlReader` instead of hand-scanning `<`, quotes, comments, and `xmlns=""`.
- **`dfdl:runtimeProperties` (`resolution/extensions.rs:157-159`):** Replace substring `.contains("stringAsXml=true")` with whitespace `key=value` token parsing.

### Category C — Keep Hand-Written Intentionally

- `PropertySyntax::parse` (`expr/mod.rs:53-67`) — O(1) zero-copy brace classifier on hot paths.
- `dfdl-regex/src/parser.rs` (1,433 LOC) — context-sensitive `(?x)` free-spacing comments, `\Q...\E`, nested char-class subtraction `[a-z&&[^bc]]`, bounded depth & exact diagnostics.
- `dfdl-xml/src/reader.rs` (1,390 LOC) — streaming pull parser with DoS limits, XML 1.0 normalization, and zero-copy `Cow<'a, str>`.
- Wire codecs (`kernel/parser/calendar/parse.rs`, `numbers/*`, `util.rs` packed/BCD/IBM390), `dfdl-layers` codecs, `dfdl-example/src/pcap.rs`, `EncodingKind::parse_name`, trivial CLI helpers (`dfdl-dump`, `dfdl-payload-generator`), and `calendar_pattern.rs` (already Pest-driven).

---

## 6. Maintainability, Lint Hygiene & Test Architecture

### 6.1 Diagnostic & `schema/ir/properties.rs` Boilerplate
- `lookup_dfdl_property` (`423 LOC`) inlines string mappings for ~33 enums because `schema/ir/enums.rs` lacks `as_str()`; generating `as_str()`/`from_dfdl_str()` via a `define_dfdl_enum!` macro + `PropertyKey` table cuts ~423 LOC to ~120 LOC and keeps `lookup_dfdl_property_ast` in sync.
- **14 production `.contains(...)` sites on error/diagnostic strings remain** for message deduplication or wrapping (`kernel/parser/element/{checks.rs:354,387,599,2036}`, `occurrence/{complex.rs:399,408, simple.rs:324}`, `kernel/unparser/mod.rs:1942,2088,2173`, `kernel/parser/mod.rs:469-474`, `schema/ir/schema.rs:667`, `dfdl-schema/compiler/{type_resolution.rs:492,500, element/mod.rs:61,154, imports.rs:240}` plus test matcher `dfdl-tests`). Adding context flags on `DFDLError` retires these cleanly.

### 6.2 Lint Suppression Debt
- `dfdl-core/src/expr/parser.rs:6`: applies `#![allow(missing_docs)]` to the whole 1,009-LOC module instead of scoping it to `mod pest_grammar` like sibling Pest modules.
- `dfdl-core/src/expr/properties/keys.rs:31`: suppresses `missing_docs` on `pub enum PropertyKey`.
- `dfdl-benchmark/src/main.rs:9`: sole production `#![allow(clippy::expect_used)]`.

### 6.3 Test Suite Maintainability
- **11 test files exceed 2,000 LOC** (largest: `internal_scalars_and_framing.rs` 3,602 LOC, `internal_delimiters.rs` 2,972 LOC, `framing_and_types.rs` 2,940 LOC, `numbers/tests.rs` 2,752 LOC, `unparser_dynamic_suspensions.rs` 2,714 LOC).
- **Large inline test modules inside library roots:** `dfdl-jit/src/lib.rs` (94% tests: 1,146/1,219 LOC), `dfdl-core/src/expr/mod.rs` (80% tests: 1,146/1,436 LOC), `dfdl-regex/src/lib.rs` (45% tests: 455/1,000 LOC), `dfdl-xml/src/reader.rs` (36% tests: 504/1,390 LOC).
- Duplicated `dummy_schema()` / builder boilerplate and repeated 6-lint `#![allow(...)]` headers in submodules under `kernel/parser/tests/` and `kernel/unparser/tests/`.

---

## 7. Prioritized Refactoring Roadmap

| Wave | Scope | Concrete Actions | Primary Payoff |
|---|---|---|---|
| **P0 — Safety & Contradictions** | `dfdl-jit`, `dfdl-schema` ↔ `dfdl-core`, `dfdl-layers`, `dfdl-regex`, `dfdl-payload-generator` | Fix all 3 `dfdl-jit` UB vectors (`layout` validation, scalar `dst_size` whitelist, 0-byte choice tag + `i32` / unroll cap); resolve the 6 validation contradictions; fix `repr_checks.rs:951` per-char call, `query.rs` O(N²) loop + `try_push` swallows, `dfdl-regex`/`dfdl-layers` OOM guards, and `dfdl-payload-generator` cycle guard + STANAG magic-byte corruption. | Eliminates UB, OOM DoS, stack overflows, and spec contradictions. |
| **P1 — Unify Validation & Break Layer Cycles** | `dfdl-schema/compiler/`, `dfdl-core/src/{schema,kernel,util.rs}` | Make `dfdl-core` single source of truth for resolved/IR validation & remove duplicates from `repr_checks.rs`/`pre_resolution.rs`; extract `kernel/shared/` to break `parser ↔ unparser ↔ schema` cycles; unify `resolve_unordered_suspensions` & `resolve_and_splice_suspensions` (-400 LOC); extract `unparser/measure.rs` & split `util.rs`. | Cuts cross-crate drift, breaks circular deps, deletes ~800–1,000 duplicate LOC. |
| **P2 — Decompose Monoliths & `.pest` Cleanup** | `unparser/{groups,mod,framing}`, `parser/{text,element,groups,binary}`, `expr/`, `schema/ir/` | Split `unparser/groups.rs` (6.3k LOC) into submodules + param structs (retiring 20-arg fns); decompose `parse_scalar.rs`, `read_payload.rs`, `parse_binary_value`, `eval_expr_fn_call`; route delimiter/entity scanners through `dfdl_entities.pest`; consolidate 5× ISO date/tz parsers & `QNameRef`; add `enums.rs` `as_str()` macros; gate `unparsed_start_bits` + fix `format!("{:?}")` cache hashing. | Cuts max nesting from 15 → ≤5, retires ~35 `too_many_arguments`, speeds up unparsing & compilation. |
| **P3 — Auxiliary Crates & Test Hygiene** | `dfdl-layers`, `dfdl-example`, `dfdl-xml`, `dfdl-tests`, inline `mod tests` | Feature-gate `stl.rs`/`gps_sps.rs`; remove `dfdl-payload-generator → dfdl-example` dependency; extract `TdmlParserState` (`tdml/parser.rs`); fix `dfdl-xml` attribute namespace & stack rollback bugs; move >450-LOC inline tests out of `lib.rs`/`expr/mod.rs` and split >2.5k-LOC test files. | Clean dependency DAG, faster incremental compiles, navigable test suites. |
