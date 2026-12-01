# AI-DFDL Audit Remediation & Post-Fix Multi-Domain Review

- **Timestamp:** `2026-11-30 21:03:03 +01:00`
- **Baseline Audit:** [`reviews/review_code_tree_expert_audit_20261130_185839.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_code_tree_expert_audit_20261130_185839.md)
- **Scope Requested:** Fix **P0-3, P1-1, P1-3, P1-4, P1-5, and P2 (P2-1 through P2-7)** plus unmasked DFDL engine/TDML conformance regressions (`dfdl-jit` P0-1, P0-2, P1-2 and P3 items explicitly excluded).
- **Review Lenses Applied:** Senior Software Architecture, OGF DFDL 1.0 Specification Conformance, Performance Engineering (`#![no_std]` + `alloc`), and Safety / Concurrency.

---

## 1. Phase 1: Targeted Audit Remediation Status

| Audit ID | Status | Key Changes & Files |
|---|---|---|
| **P0-3** | **Fixed** | Removed substring `.contains()` fallback in [`TdmlRunner::verify_infoset`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L17-L34); tightened type-aware comparison in [`compare_infoset_elements`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L74-L230) (strict float-lexical check with `f64` parse validation + XML 1.0 §2.11 EOL normalization). |
| **P1-1** | **Fixed** | Checked `remaining_bytes()` and used fallible allocation before explicit-length text buffer growth in [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs). |
| **P1-3** | **Fixed** | Completed symmetric parse/unparse transforms & validation in `dfdl-layers` (`byteswap.rs`, `ais.rs`, `gps_sps.rs`, `linefold.rs`, `base64.rs`, `boundary_mark.rs`, `stl.rs`). |
| **P1-4** | **Fixed** | Canonicalized and root-contained untrusted `schemaLocation` paths in `FilesystemResolver::resolve_schema` ([`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs)). |
| **P1-5** | **Fixed** | Preserved cursor/alignment bit position across suspension scratch `BitWriter`s and accounted for `child_cursor` in [`crates/dfdl-core/src/kernel/unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs). |
| **P2-1 – P2-4** | **Fixed** | Eliminated quadratic trailing-separator scans/state cloning (`groups.rs`), reduced per-field delimiter/table allocations (`read_payload.rs`, `delim_scan.rs`), improved `BitWriter`/CRC-32 (`bitstream.rs`, `gzip.rs`), and boxed cold format sub-structs in `ResolvedProperties` ([`crates/dfdl-core/src/schema/ir/properties.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs)). |
| **P2-5** | **Fixed** | Fixed XPath 2.0 `fn:substring` rounding/clamping in [`crates/dfdl-core/src/expr/eval/functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs) and `dfdl:valueLength` / `dfdl:contentLength` trimming/encoding behavior in [`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs) & [`eval/navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs). |
| **P2-6** | **Fixed** | Added relaxed TTAS inner read loop to `#![no_std]` `SpinMutex` and serialized `GLOBAL_REGISTRY_STATE` unit tests in [`crates/dfdl-core/src/kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L163-L398). |
| **P2-7** | **Fixed** | Restricted scalar destination alignment mask to `{1, 2, 4, 8}` byte sizes (`align = 1` for byte arrays) in [`crates/dfdl-jit/src/layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L359-L366). |
| **P0-1, P0-2, P1-2, P3-*** | **Out of Scope** | Deliberately left untouched per user instruction (`dfdl-jit/src/compiler/` diff is empty). |

---

## 2. Phase 2: DFDL Conformance & TDML Fixes Unmasked by Strict P0-3 Verification

Strict infoset verification exposed pre-existing conformance bugs across four iterative waves (Waves 2A–2D):

- **Wave 2A (Binary, Encodings, Calendar):** Fixed LSBF+LE word ordering and `HexBinary` `LengthKind::Implicit` ([`binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs)), unsigned handling for `nonNegativeInteger`/`positiveInteger`, `dfdlx:objectKind="bytes"`, TDML LSBF `bits` packing, `U+FFFD` / PUA `U+FFFE`/`U+FFFF` mapping, `calendarDaysInFirstWeek`/`calendarCenturyStart`, and `StlBombOutLayer`.
- **Wave 2B (Calendars, Sub-Byte BitOrder, ValueLength, Text Numbers):** Restricted default timezone injection to `BinaryCalendarRep::Packed`, separated numeric vs prose timezones, added UTC-instant timezone-aware comparisons (`calendar_to_utc_instant`), added DFI tables + `EncodingKind::Packed6BitMsbf` / `is_inherently_msbf()`, recorded `content_start_bit` post-prefix-length for `contentLength`/`valueLength` (bypassing cache when `textTrimKind`/`textPadKind != None`), and tightened `parse_int`/`parse_uint` when `textNumberPattern` is set.
- **Wave 2C (Escapes, Optional Absence, `occursIndex`, `currentPosition`, Float Pattern, TDML Config):**
  - Removed erroneous `escapeEscapeCharacter` self-escaping branches in [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L320-L430).
  - Treated optional zero-length simple represented elements (`count >= min_occurs`, `is_simple_repr`, non-nilled, no default) as absent under `treatAsEmpty` while preserving `TrailingEmptyStrict` errors and required `minOccurs` empty elements in [`element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L656-L700).
  - Preserved enclosing `dfdl:occursIndex()` across scalar children and nested arrays in [`element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L73-L90) and [`element/unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L94-L105).
  - Wired `current_bit_pos: Option<usize>` into [`ExprContext`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/context.rs#L48-L202) and implemented 1-based `dfdlx:currentPosition("bits" | "bytes")` in [`functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L882-L902).
  - Stopped `parse_flexible_f64_with_props` from stripping `$`/`#`/`€`/`£` currency prefixes ([`numbers/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L123)) and restricted `parse_float` non-normalized fallback under explicit `textNumberPattern` ([`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L274-L307)).
  - Added external `.xml` config path resolution fallbacks in [`tdml/runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L596-L625).
- **Wave 2D (Operators, `lookAhead`, Braces, Negative Subpatterns, Justification Trim, Unaligned LE, TDML Packing & EOL):**
  - Preserved lexical `(String, String)` comparisons in [`eval_binary`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs#L227-L233).
  - Wired `dfdlx:lookAhead` + `current_bit_pos` into `execute_set_variables` and `execute_new_variable_instances` ([`kernel/parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L415-L505)).
  - Unescaped leading `"{{"` in `parse_default_value` ([`dfdl-schema/src/compiler/lower/helpers.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L159-L166)).
  - Ignored empty negative subpatterns after `;` in [`numbers/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L247) & [`numbers/pattern.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/pattern.rs#L250).
  - Added `TextTrimKind::PadChar` ([`enums.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/enums.rs#L151-L163)) and shared [`ResolvedProperties::effective_trim_kind`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1070-L1097) respecting `Left` / `Right` / `Center` justification in [`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L51-L62) and [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L291-L310).
  - Supported non-byte-multiple Little-Endian MSBF integer ordering via [`order_integer_bytes`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L474-L497) and its exact unparse inverse [`order_integer_bytes_unparse`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L500-L518) wired across [`unparser/element/binary.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L305-L370).
  - Packed TDML `byte`/`hex` parts continuously across unaligned `bits` parts in [`tdml/document.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/document.rs#L150-L253) and fixed [`is_float_lexical`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L37-L44) + XML 1.0 §2.11 EOL normalization in [`tdml/infoset.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L102-L129).

---

## 3. Verified Conformance & Test Progression

| Stage | Official TDML (`4336` cases) | Non-Official `dfdl-tests` |
|---|---|---|
| Pre-Phase 1 (with P0-3 bypass) | ~4128 / 4336 (masked by substring bypass) | — |
| Post-Phase 1 (strict `verify_infoset`) | **4153 / 4336 (95.8%)** — 183 failed | 151 passed; 16 failed; 1 ignored |
| Post-Wave 2A | **4216 / 4336 (97.2%)** — 120 failed (+63) | 151 passed; 13 failed; 1 ignored |
| Post-Wave 2B | **4266 / 4336 (98.4%)** — 70 failed (+50) | 155 passed; 9 failed; 1 ignored |
| Post-Wave 2C | **4294 / 4336 (99.0%)** — 42 failed (+28) | 158 passed; 6 failed; 1 ignored |
| **Final (Post-Wave 2D)** | **4310 / 4336 (99.4%)** — 26 failed (+16) | **159 passed; 5 failed; 1 ignored** |

### Final Verification Commands Observed Passing After Last Edit
- `cargo test --workspace --exclude dfdl-tests`: **All passed, 0 failed** (including `dfdl-core`: **330 passed; 0 failed** + 4 doc-tests passed; `dfdl-schema`: **126 passed; 0 failed**; `dfdl-layers`: **7 passed; 0 failed**; `dfdl-benchmark`: **16 passed; 0 failed**). Note: `dfdl-core --lib` also passed **5/5 consecutive runs** after serializing `GLOBAL_REGISTRY_STATE` test mutations.
- `cargo clippy --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**.
- `cargo check --no-default-features` across `dfdl-core`, `dfdl-layers`, `dfdl-schema`, `dfdl-xml`, `dfdl-regex`: **all passed, exit 0**.
- `cargo test -p dfdl-tests --lib tdml::tests`: **19 passed; 0 failed**.
- `cargo test -p dfdl-tests test_dfdl_2262`: **passed (8/8 cases in `UserSubmittedTests.tdml`)**.
- `cargo test -p dfdl-tests test_unsupported_types_and_formatters_cluster`: **passed**.
- `graft build`: **exited 0** (refreshed repo graph across 262 files).

---

## 4. Multi-Domain Post-Fix Review Remarks

1. **Software Engineering:** Changes stay modular and DRY—`ResolvedProperties::effective_trim_kind` unifies justification mapping across `parse_scalar.rs` and `occurrence.rs`; `order_integer_bytes` delegates to a single internal `swap_bytes` closure; `parse_element_with_separators` uses a wrapper/inner pattern guaranteeing `current_occurs_index` restoration across every early exit. Workspace lint hygiene (`clippy --workspace --all-targets -- -D warnings`) and `#![no_std]` invariants hold across all crates.
2. **DFDL 1.0 Conformance:** Official suite stands at **4310 / 4336 (99.4%)** with **0** schema compilation rejections, **0** unexpected parse errors, **0** expected-error-not-raised, and **0** unparse failures. Only **26** official infoset mismatches remain (`Entities.tdml` 4, `stringAsXML.tdml` 4, `BitOrder.tdml` 3, `expressions.tdml` 3, `udfs.tdml` 2, plus 10 singletons).
3. **External `dfdl_schemas` / Non-Official Remaining 5 Failures:**
   - `test_dfdlschema_pcap2` (0/1): upstream `udp-fragmented.pcap.xml` is literally a stub (`<PCAP>\n<!-- JUST A STUB FOR NOW -->\n</PCAP>`), not an engine defect.
   - `test_dfdlschema_syslog` (18/19): 1 case (`syslog_5424_invalid_hostname_char`, `'mymachine. example.com'` vs `'mymachine.\u{E007}example.com'`).
   - `test_dfdlschema_envelope_payload` (1/2), `test_dfdlschema_png` (171/175), `test_dfdlschema_pcap` (8/9).
4. **Safety & Concurrency:** Zero new `unsafe` introduced anywhere. `dfdl-jit` memory-corruption items (`P0-1`, `P0-2`, `P1-2`) remain open by explicit user exclusion and should not be used on untrusted schemas/bitstreams until fixed. The `#![no_std]` `SpinMutex` TTAS loop and serialized layer-registry test mutex eliminated the observed parallel test race cleanly.
