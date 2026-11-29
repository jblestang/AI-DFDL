# Post-Fix Expert Review: Remaining Audit Remediation

- **Timestamp**: `2026-11-29T21:10:56+01:00`
- **Source Audit**: `reviews/review_code_tree_expert_audit_20261129_202200.md`
- **Prior Remediation Pass**: `reviews/review_remediation_fixes_20261129_204000.md`
- **Review Perspectives**: Senior Software Engineer · DFDL v1.0 Standard Expert · Systems Performance Engineer

---

## 1. Summary of Remaining Audit Fixes Implemented

1. **Structural Property Interning (`Arc<ResolvedProperties>`)**
   - `crates/dfdl-core/src/schema/ir.rs`: Changed `CompiledTerm.properties` from inline owned `ResolvedProperties` to `pub properties: Arc<ResolvedProperties>`.
   - `crates/dfdl-core/src/schema/builder.rs`: Added `interned_props` deduplication and `intern_props()` inside `add_term_with_props`, fallback precompilation for `length_pattern_regex`, and updated `get_term_props`; added `Arc::ptr_eq` and term-size assertions in unit tests.
   - `crates/dfdl-core/src/expr/eval/tests.rs`, `crates/dfdl-core/src/kernel/unparser/mod.rs`: Updated `CompiledTerm` construction and `.as_ref().clone()` call sites.

2. **Elimination of Unparser Runtime `parse_expr` & Unchecked String Indexing**
   - `crates/dfdl-core/src/kernel/unparser/suspensions.rs`: Updated `execute_new_variable_instances` to evaluate precompiled `set_variables_compiled` entries rather than re-parsing raw `set_variables` strings via `parse_expr` at unparse time.
   - `crates/dfdl-core/src/kernel/unparser/mod.rs`: Replaced direct `trimmed[1..]` slicing with checked `.get(1..).unwrap_or("")`.

3. **Memoized Element Content-Length Measurement & DFDL §20 Segmented DOS Unparser Suspensions**
   - `crates/dfdl-core/src/expr/eval/context.rs`, `crates/dfdl-core/src/expr/eval/mod.rs`: Added `ContentLengthCache = BTreeMap<(usize, u32), usize>` and wired `ExprContext.content_length_cache`.
   - `crates/dfdl-core/src/kernel/unparser/element.rs`: Added `measure_element_content_bits_with_cache` to avoid quadratic repeated subtree measurements during expression evaluation.
   - `crates/dfdl-core/src/kernel/unparser/suspensions.rs`, `crates/dfdl-core/src/kernel/unparser/mod.rs`: Implemented segmented Data Output Stream deferral (`SuspendedOvc`, `DeferredSegment`, `write_bit_chunk`, `unparse_sequence_members`, `capture_sequence_tail`, `resolve_and_splice_suspensions`) supporting forward-referencing and chained `dfdl:outputValueCalc` expressions, plus explicit deadlock reporting for circular OVC dependencies.
   - `crates/dfdl-core/src/expr/eval/navigation.rs`: Added `MAX_EVAL_DEPTH` recursion guard in `eval_ovc_for_path` and propagated `depth + 1` and `content_length_cache` to prevent stack overflow on mutual OVC cycles.
   - `crates/dfdl-core/src/kernel/unparser/tests.rs`: Added `test_unparse_forward_and_chained_ovc_suspensions`, `test_unparse_circular_ovc_suspension_reports_deadlock`, and `test_measure_element_content_bits_with_cache_memoizes`.

4. **`BitReader` 64-Bit Shift-Register Accumulator & Rollback Fix**
   - `crates/dfdl-core/src/io/traits.rs`, `crates/dfdl-core/src/io/source.rs`: Added `ByteSource::peek_slice_at` and implementations on `SliceByteSource` and `BoundedSource`.
   - `crates/dfdl-core/src/io/bitstream.rs`: Replaced single-byte `BitReader` buffering with `bit_buf: u64`, `refill_bits`, `pop_buffered_bits`, `rewind_unread_whole_bytes`, and `is_byte_aligned` using `bits_in_buf.is_multiple_of(8)`.
   - **Post-implementation regression fixed during testing**: `BitReader::rollback` previously called `self.align_to_byte()` after `self.source.set_position(...)`, causing `rewind_unread_whole_bytes()` to rewind `source.position()` backwards by `bits_in_buf / 8` bytes when prefetched whole bytes were sitting in `bit_buf` (manifesting as a loop in sub-byte delimited text parsing). Updated `rollback` to clear `self.bit_buf = 0` and `self.bits_in_buf = 0` directly before seeking `source`, and added rollback coverage inside `test_bitreader_64bit_accumulator_unaligned_peek_align_and_bit_order_switch`.

5. **`dfdl-regex` Start-Character Prefilter & Reusable Scratch Buffers**
   - `crates/dfdl-regex/src/compiler.rs`, `crates/dfdl-regex/src/vm.rs`, `crates/dfdl-regex/src/lib.rs`: Added `StartPrefilter::{None, SingleChar, AsciiBitmap}` (via `collect_ascii_bitmap`), `RegexScratch`, `create_scratch`, `try_find_with_scratch`, and `find_with_scratch`, plus unit tests.

6. **Conformance, Precision Coverage, and Documentation Hygiene**
   - `crates/dfdl-tests/src/lib.rs`: Added `test_arbitrary_precision_integer_and_non_negative_integer_above_64_bits`.
   - `crates/dfdl-tests/src/tdml.rs`: Annotated compatibility heuristics comment explaining why TDML error-message matching remains flexible.
   - `CONFORMANCE.md`: Updated Sections 4 and 5 to reflect current implementation status (`dfdl-regex`, `Arc<ResolvedProperties>`, segmented OVC suspensions, 64-bit `BitReader`, and JIT/layer coverage).

---

## 2. Multi-Disciplinary Review Findings

### Software Engineering & Safety (`#![no_std]` / Strict Workspace Lints)
- **Clippy & Warnings**: `cargo clippy --workspace --lib --message-format=short` and `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets` pass with **0 errors and 0 warnings** (respecting workspace `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, and `missing_docs` denies).
- **`no_std` Compliance**: `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, and `dfdl-layers` all build cleanly with `--no-default-features` and `RUSTFLAGS="-D warnings"`.
- **State Invariant Hygiene**: Fixing `BitReader::rollback` eliminated a subtle state desynchronization invariant between `source.position()` and `bits_in_buf` after `refill_bits` prefetched ahead into the 64-bit accumulator.

### DFDL v1.0 Standard Conformance
- **§20 Output Value Calculation (OVC) & Suspensions**: Forward and multi-hop OVC dependencies across sequence members now resolve iteratively through segmented DOS splicing, while cyclic OVC graphs fail cleanly with a diagnostic instead of overflowing the call stack.
- **§5 / §19 Numeric Range & Patterns**: Arbitrary-precision `xs:integer` and `xs:nonNegativeInteger` parsing above `i64`/`u64` bounds is explicitly regression-tested (`test_arbitrary_precision_integer_and_non_negative_integer_above_64_bits`), and `dfdl-regex` preserves DFDL §19 semantics without external `regex` crate fallback.
- **Daffodil TDML Suite**: `4334 / 4336` cases pass (`0` compilation rejections, `0` parse/unparse execution failures, `0` infoset mismatches). The `2` remaining cases are error-message substring formatting differences (`choiceNest2`, `dfdlSelfReferencingExpression2`), unchanged and non-blocking.

### Performance Architecture
- **Schema Memory Footprint**: Interning identical resolved property blocks into `Arc<ResolvedProperties>` reduces per-`CompiledTerm` duplication and improves cache locality during tree traversal.
- **Unparser Time Complexity**: `ContentLengthCache` avoids repeated O(N^2) subtree size recomputations when content length / value length expressions inspect sibling or descendant elements.
- **Scanner & Bitstream Hot Paths**: `BitReader` amortizes byte-source calls across up to 56 bits per refill, and `dfdl-regex` avoids per-call heap allocations via `RegexScratch` while accelerating literal/class scans with `AsciiBitmap`.

---

## 3. Verification Results (Observed After Final Edit)

| Check | Outcome | Details |
| :--- | :--- | :--- |
| `cargo clippy --workspace --lib --message-format=short` | **PASS** | 0 errors, 0 warnings |
| `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets` | **PASS** | 0 warnings across all 10 workspace crates |
| `#![no_std]` (`--no-default-features`, `-D warnings`) | **PASS** | `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, `dfdl-layers` |
| `dfdl-core` | **PASS** | `310` unit tests + `4` doc-tests |
| `dfdl-schema` | **PASS** | `124` unit tests + `0` doc-tests |
| `dfdl-regex` | **PASS** | `17` unit tests + `0` doc-tests |
| `dfdl-jit` | **PASS** | `10` unit + `1` (`test_dump_assembly`) + `2` (`test_faketdl_comparison`) |
| `dfdl-xml` | **PASS** | `9` unit tests |
| `dfdl-layers` | **PASS** | `1` unit test |
| `dfdl-dump` | **PASS** | `9` unit tests (`2` ignored) |
| `dfdl-benchmark` | **PASS** | `16` unit tests |
| `dfdl-example` | **PASS** | `6` unit + `7` integration + `29` (`test_adexp`) + `9` (`test_stanag5602_simple`) |
| `dfdl-tests` | **PASS** | `166` passed, `0` failed, `1` ignored; Daffodil TDML: `4334 / 4336`; DFDLSchemas: `mil-std-2045` `33/33`, `JPEG` `6/6`, `PCAP` `9/9` |
| `graft build` | **PASS** | `3543` nodes, `4614` edges, `183` cards |

---

## 4. Residual Items / Tracked Trade-offs

- **TDML Error-Substring Heuristics (`crates/dfdl-tests/src/tdml.rs`)**: Intentional flexible diagnostic matching remains documented inline to accommodate wording differences vs. Apache Daffodil (`2` remaining TDML error-string diffs out of `4336`).
- **Workspace Working Tree**: Changes remain unstaged/uncommitted in git (`CONFORMANCE.md`, `dfdl-core`, `dfdl-regex`, `dfdl-tests`, `reviews/`) pending user review or commit.
