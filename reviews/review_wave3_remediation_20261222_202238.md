# Wave 3 Remediation & Domain Code Review (`AUD-13`–`AUD-20`)

- **Timestamp:** `20261222_202238`
- **Repository:** `/Users/jean-baptiste/AI-DFDL`
- **Branch / HEAD:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree — no `git add`/`git commit` performed)
- **Scope:** Wave 3 findings `AUD-13`–`AUD-20` (following completed Wave 1 `AUD-01`–`AUD-03` and Wave 2 `AUD-04`–`AUD-12`)
- **Remaining Post-Audit Item:** `AUD-21` (HIR/SIR `lookup_dfdl_property` consolidation & full `pest` replacement), intentionally kept out of scope as post-audit architectural work.

---

## 1. Findings Resolved in Wave 3

| Finding | Summary of Changes | Key Files |
| :--- | :--- | :--- |
| **`AUD-13`** | Extracted shared `ParserEngine::parse_rep_type_logical_value` from `simple.rs` and reused it in `try_match_nil_logical_value` so `nilKind="logicalValue"` compares against the transformed logical enumeration value on `dfdlx:repType` elements (also removing the redundant closure in `simple.rs`). Switched `try_parse_nil` dynamic initiator validation under `dfdl:initiatedContent="yes"` from `is_empty_only_delimiter` to `delim_token_matches_empty` (rejecting `%WSP*;`). Extracted `UnparserEngine::map_logical_to_rep_value` in `dfdl-unparser/src/lib.rs` and reused it in `dfdl-unparser/src/element/nil.rs` so `NilKind::LogicalValue` unparsing maps logical nil values through `repValues` before serializing via `wire_plan`. | `dfdl-parser/src/element/occurrence/{simple,nil}.rs`, `dfdl-unparser/src/lib.rs`, `dfdl-unparser/src/element/nil.rs`, `dfdl-tests/tests/wave3_regressions.rs` |
| **`AUD-14`** | Rejected `EncodingKind::Ucs2Be \| EncodingKind::Ucs2Le` in `validate_zoned_encoding`. Added `find_unmappable_char` `SchemaDefinition` validation in `boundaryMark` layer instead of lossy `'?'` substitution. Changed `checkDigit` `read_check_digit_length` to keep `None => Ok(10)` when absent while rejecting explicit invalid values (`<= 0`, non-numeric, overflow) with `DFDLErrorKind::Parse`. Capped JIT `BinaryBoolean` width to `1..=32` bits per GFD.240 §13.10. | `dfdl-kernel/src/shared/numbers/zoned.rs`, `dfdl-layers/src/{boundary_mark,check_digit}.rs`, `dfdl-jit/src/layout.rs`, `dfdl-jit/src/tests/parity_and_gates.rs` |
| **`AUD-15`** | Enforced single offset-0 XML declaration (`seen_decl`, `span.start() != 0`, `!self.seen_root`) per XML 1.0 §2.8 and unified `resolve_default_ns()` to consult ambient `""` `initial_bindings` matching `in_scope_namespace_bindings()` in `dfdl-xml`. Rejected bare top-level `<dfdl:format>`, `<dfdl:defineFormat>`, `<dfdl:defineVariable>`, `<dfdl:defineEscapeScheme>`, and `<dfdl:escapeScheme>` directly under `<xs:schema>` when `MissingPropertyPolicy::StrictDfdl10` is active (GFD.240 §6.2), while keeping `Compat` shorthand compatible. Wrapped bare `<dfdl:format>` / `<dfdl:defineVariable>` lines in strict test fixtures (`dfdl-dump/src/tests.rs` and 12 lines in `ogf_dfdl10_conformance.rs`). | `dfdl-xml/src/{reader,reader_tests}.rs`, `dfdl-schema/src/compiler/schema_doc/mod.rs`, `dfdl-schema/src/compiler/tests/wave2_conformance.rs`, `dfdl-dump/src/tests.rs`, `dfdl-tests/src/tests/ogf_dfdl10_conformance.rs` |
| **`AUD-16`** | Added live engine-global `suspension_replay_budget` on `UnparserEngine` (initialized in `new`/`with_limits`/`set_limits`, propagated into/back from layer `sub_unparser` and `prefix.rs` scratch unparser). Removed `remaining_steps: &mut usize` from `resolve_suspensions` and decremented `self.suspension_replay_budget` directly across all 3 call sites (`suspension_replay.rs`, `groups/ordered/mod.rs`, `groups/unordered.rs`) so nested sequences share one live ceiling. Hardened `skip_term_children_visited_capped` to short-circuit `term.framing.is_hidden` on all term kinds (`Sequence`, `Choice`, `GroupRef`, elements) and enforce `sibling_name_cap` alongside `occurrence.max_occurs`. | `dfdl-unparser/src/{lib,prefix}.rs`, `groups/{ordered/mod,unordered,suspension_replay,emptiness}.rs`, `tests/internal_suspensions_and_choices.rs` |
| **`AUD-17`** | Re-exported `try_remap_raw_chars_to_pua`, `try_remap_pua_to_raw_chars`, and `try_remap_pua_to_raw_chars_legacy` in `dfdl-core/src/util.rs`; switched `dfdl-sir/src/common/facets.rs:224` to fallible `try_remap_raw_chars_to_pua(s)?`; added explicit doc warnings on infallible PUA wrappers in `dfdl-infoset/src/pua.rs`. Aligned `dfdl-parser/src/calendar/binary.rs` out-of-range year (`!(1..=9999)`) error with text calendars (`DFDLErrorKind::ImplementationLimit` + `DFDLErrorCode::TunableLimitExceeded`). | `dfdl-core/src/util.rs`, `dfdl-sir/src/common/facets.rs`, `dfdl-infoset/src/pua.rs`, `dfdl-parser/src/calendar/{binary,tests}.rs` |
| **`AUD-18`** | Added `InfosetBuilder::strip_hidden_in_place` delegating to `self.doc.strip_hidden_in_place()` and invoked it inside `ParserEngine::parse_document_into` so direct callers receive a public DFDL 1.0 §14.5 Infoset without hidden nodes. Narrowed `dfdl-unparser::{framing,measure,suspensions}` and `dfdl-schema::{annotation,xsd_ast}` from `pub mod` to `pub(crate) mod` (marking test-only `parse_property_element` `#[cfg(test)]` and removing unused `DfdlSetVariable` in `xsd_ast.rs`). Changed `BitReader::try_set_bit_order` and `BitWriter::try_set_bit_order` to return `DFDLErrorKind::SchemaDefinition` per GFD.240 §11.4. | `dfdl-core/src/infoset/tree/builder.rs`, `dfdl-parser/src/lib.rs`, `dfdl-unparser/src/lib.rs`, `dfdl-schema/src/{lib,annotation,xsd_ast}.rs`, `dfdl-io/src/io/bitstream.rs`, `dfdl-tests/tests/wave3_regressions.rs` |
| **`AUD-19`** | Guarded the `"Parse Error: "` prefix in `dfdl-parser/src/element/occurrence/complex.rs` so non-`Parse` fatal errors (`SchemaDefinition`, `ImplementationLimit`, etc.) format as `"Failed to populate <qname>: ..."` instead of misleadingly starting with `"Parse Error:"`. | `dfdl-parser/src/element/occurrence/complex.rs`, `dfdl-tests/tests/wave3_regressions.rs` |
| **`AUD-20` & Doc Hygiene** | Enforced strict RFC 4648 §3.5 zero trailing pad bits in `dfdl-layers/src/base64.rs` (`xx==` checks `(d1 & 0x0F) == 0`, `xxx=` checks `(d2 & 0x03) == 0`). Documented all three `AUD-20` policies (`base64_MIME` strict pad bits, `gzip` multi-member `0x1F 0x8B` lookahead, UTF-8 2-byte overlong single-`U+FFFD` replacement) and updated official TDML counts (`4,607 / 80`) in `CONFORMANCE.md`. Reconciled the older prose breakdown (`77`/`66`/`59`) in `UPSTREAM_TDML_DEFECTS.md` with the active **80** entries. | `dfdl-layers/src/base64.rs`, `CONFORMANCE.md`, `crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md` |

---

## 2. Domain Review Remarks

- **DFDL 1.0 Conformance:** All 8 findings align strictly with GFD.240 (`§6.2`, `§11.4`, `§13.10`, `§13.11`, `§13.15`, `§14.3`, `§14.5`), XML 1.0 §2.8, and RFC 4648 §3.5. Tightening `base64_MIME` trailing pad bits and bare top-level `<dfdl:*>` under `StrictDfdl10` produced **zero** regressions across the 4,687 official Apache Daffodil TDML suite and 156 `dfdl-fallback-conformance` tests.
- **Rust Safety / `#![no_std]` / Clippy:** `cargo clippy --workspace --all-targets -- -D warnings` exited 0 with zero warnings. All 16 `#![no_std]` core crates pass `cargo check --no-default-features`.
- **API Surface & Maintainability:** Narrowing `dfdl-unparser::{framing,measure,suspensions}` and `dfdl-schema::{annotation,xsd_ast}` to `pub(crate)` required zero external caller changes across the workspace and surfaced two dead items (`parse_property_element` test-only, `DfdlSetVariable` unused).
- **Test Quality:** Every Wave 3 fix has a dedicated regression test covering both positive and negative cases (including end-to-end round-trip `nilKind="logicalValue"` on `dfdlx:repType`, live global suspension replay budget, `parse_document_into` hidden-group stripping, and standard 32-bit vs. 64-bit JIT boolean gating).
- **Operational Note:** `crates/dfdl-xml/src/reader.rs` contains only 14 `.push(` calls total (mostly public non-`Result` snapshot accessors and string formatting); all state-transition pushes inside fallible parsing paths already use `try_push`.

---

## 3. Verification Results (All Executed & Passed)

| # | Check | Result |
| :-: | :--- | :--- |
| 1 | `cargo fmt --all && cargo fmt --all -- --check` | **PASS** (0 diffs) |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| 3 | `cargo check -p <crate> --no-default-features` (16 core crates) | **PASS** (`16/16`) |
| 4 | `differential_backend_parity` | **PASS** (`2/2`; `schemas=27`, `validator_eligible=12`, `jit_eligible=8`, `total_vectors=950`) |
| 5 | `dfdl-fallback-conformance` | **PASS** (`156/156` across all 6 TDML files, `0` failed) |
| 6 | TDML helper tests (`test_apache_daffodil_official_tdml_suite_`) | **PASS** (`2/2`) |
| 7 | Workspace tests (`--skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`) | **PASS** (`1,403 passed`, `0 failed`, `9 ignored`; +13 from Wave 2, +30 from Wave 1) |
| 8 | Release official Apache Daffodil TDML suite | **PASS** (`4,687 total`: `4,607 passed` [98.3%], `80 XFailed` [1.7%], `0 failed` [0.0%], `8.98 s`) |
| 9 | Release `test_dfdlschema_jpeg` | **PASS** (`JPEG: 6/6`, `JPEG-main: 2/2`, `46.78 s`) |

---

## 4. Overall Waves 1–3 Remediation Status

- **Wave 1 (`AUD-01`–`AUD-03`):** **DONE & VERIFIED** ([review_wave1_remediation_20261222_193518.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_wave1_remediation_20261222_193518.md))
- **Wave 2 (`AUD-04`–`AUD-12`):** **DONE & VERIFIED** ([review_wave2_remediation_20261222_195931.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_wave2_remediation_20261222_195931.md))
- **Wave 3 (`AUD-13`–`AUD-20`):** **DONE & VERIFIED** (this report)
- **Post-Audit Backlog (`AUD-21`):** Dual HIR/SIR `lookup_dfdl_property` mirror consolidation, non-optional lowered IR types, and optional full `pest` replacement remain cleanly deferred as post-audit architectural work.
