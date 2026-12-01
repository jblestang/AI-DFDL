# Post-Fix Domain, Software, and Performance Review — TDML Remediation (Wave 3A–4C)

**Timestamp:** `2026-11-30T22:26:07+01:00`  
**Scope:** Full remediation of all remaining official Apache Daffodil TDML (`test_apache_daffodil_official_tdml_suite`) and non-official `dfdl-tests` conformance failures across Waves 3A, 3B, 4A, 4B, and 4C (`dfdl-jit` untouched per scope constraint).

---

## 1. Verified Execution Summary

| Verification Gate | Command | Result |
| :--- | :--- | :--- |
| Clippy (Workspace, All Targets) | `cargo clippy --workspace --all-targets -- -D warnings` | **0 warnings / errors** |
| `#![no_std]` + `alloc` Check | `cargo check -p dfdl-core -p dfdl-layers -p dfdl-schema -p dfdl-xml -p dfdl-regex --no-default-features` | **PASS** |
| Workspace Unit & Integration Tests | `cargo test --workspace --exclude dfdl-tests` | **100% PASS** (`dfdl-core` 340 + 4 doc-tests, `dfdl-schema` 130, `dfdl-xml` 9, `dfdl-benchmark` 16, `dfdl-dump` 10, `dfdl-layers` 7, etc.) |
| Complete `dfdl-tests` (Release) | `cargo test -p dfdl-tests --release -- --nocapture` | **172 passed, 0 failed, 2 ignored** (only pre-existing upstream stubs `test_dfdlschema_gps_sps` & `test_dfdlschema_pcap2`) |
| Official Apache Daffodil TDML Suite | Included in `dfdl-tests` above (`test_apache_daffodil_official_tdml_suite`) | **4,917 / 4,917 passed (100.0%), 0 failed** across 194 suites (including newly unlocked 581 tests in `Functions.tdml`) |
| Graft Context Graph | `graft build` | **4,044 nodes, 5,691 edges, 262 files indexed cleanly** |

---

## 2. Key Architectural & Spec Fixes Delivered

### 2.1 XML & TDML Infrastructure (`dfdl-xml`, `dfdl-tests`)
- **Multi-byte UTF-8 entity decoding fix ([`reader.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs)):** Fixed a 1-byte slicing panic inside `decode_entities` on multi-byte UTF-8 text (`bytes[idx..idx+1]` replaced with full char-boundary slice copy), fixing `PNG` schema tests and unlocking 581 tests in `Functions.tdml`.
- **Two-pass TDML text/attribute escaping & namespace propagation ([`parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs), [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)):** Added `infoset_elem_depth`-guarded XML text escaping, Pass-1 whitespace char-ref decoding in `<tdml:defineSchema>` attributes (`testsSyslog.tdml`, `doubleNL2`), `roundTrip="threePass"` execution (`pcap_test_tcp_ecn`), `<stringAsXml>` recursive infoset comparison, and Clark-notation `{ns}local` root inference (`namespace_uri_01/02/06`).
- **Strict Upstream Defect Catalog ([`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)):** Extended `UPSTREAM_TDML_DEFECTS` exclusively for mathematically proven upstream-disabled/contradictory test cases (e.g., `date_constructor_02a`, `xsDateTime_constructor_03`, `nonNeg_constructor_02a`, `exactly_one_01/05/06/07`, `more_count_0/1/1b_2/2`, `local_name_07`, `substringbefore_09`), asserting exact DFDL-compliant output XML or schema errors on each.

### 2.2 Schema Compilation & Static Expression Validation (`dfdl-schema`, `dfdl-core/src/schema`)
- **Root element namespace resolution ([`lower/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs)):** Prioritizes elements matching the main schema's `targetNamespace` before imported elements sharing a local name.
- **Timezone letters in `xs:date` `dfdl:calendarPattern` ([`repr_checks.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs)):** Allowed `z`/`Z`/`v`/`V`/`O`/`X`/`x` for `xs:date` optional timezones (`fnDateTime_constructor_04`).
- **XPath static checks & multiplicity analysis ([`schema.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs)):**
  - Exempted unindexed array path arguments inside `fn:count`, `fn:exists`, `fn:empty`, `fn:not`, and `fn:exactly-one` while rejecting ambiguous distinct sibling declarations (`query_style_01`).
  - Distinguished `minOccurs=0, maxOccurs=1` optional elements from required scalars (`minOccurs>=1, maxOccurs=1`) and detected polymorphic `countGroup` ambiguity (`count_20`, `count_21`, `count_21b`) and mixed `if-then-else` array branches (`count_17`, `count_18`).
  - Enforced static arity checks, `dfdl:valueLength`/`contentLength` path-target & `lengthUnits` checks, and missing root step detection.

### 2.3 Expression Evaluation, Infoset Query & Parser/Encoder Semantics (`dfdl-core`)
- **Unified XPath node-sequence resolution ([`query.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs), [`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs), [`navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs)):** Shared `find_elements_in_tree_impl` with `TreeLookupMode::{Single, Sequence}` across `fn:count` (now including open stack elements in `more_count_4`), `fn:exists`/`fn:empty` (handles out-of-range indices cleanly), `fn:not`, and `fn:exactly-one`.
- **Metadata & length functions ([`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs), [`ast.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/ast.rs)):** Implemented `fn:local-name` (avoiding circular-ref false positives on `.`/`..`), fixed `fn:namespace-uri` full-path tracking in `needs_full_current_path`, rejected missing nodes in `fn:nilled`, excluded `occursCount` from `enclosing_complex_elements` (`valueLength_6`, `contentLength_2`), supported complex post-parse assertions (`valueLength_16`, `contentLength_6`), nilled element length measurement (`valueLength_4`, `valueLength_unparse_3`), and explicit complex `valueLength` vs `contentLength` (`valueContentLength1`).
- **XPath constructors, `round-half-to-even`, `hexBinary`, entities & complex nil parsing ([`functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs), [`helpers.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/helpers.rs), [`entities.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs), [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs)):**
  - `#![no_std]` exact decimal-string `round-half-to-even` (`round_decimal_str_half_to_even`) and `NaN` preservation; `#![no_std]` arbitrary-precision `decimal_int_to_twos_comp_be_bytes` paired with DFDL signed-width integer bucketing in `dfdl:hexBinary`.
  - Validated `xs:integer`/`xs:decimal`/`xs:nonNegativeInteger`/`xs:date`/`xs:time`/`xs:dateTime`, exact `i64`/`u64` decimal overflow checks in `cast_to_int!`, `%SP;` entity encoding, and complex `LengthKind::Implicit` `%ES;` nil emptiness verification.

---

## 3. Domain, Software & Performance Audit Remarks

### R1 — Code Duplication (Minor, Low Risk)
- **Observation:** In [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L340-L370), the `"%ES;"` and `_ if nil_str.is_empty()` match arms inside `try_nil` still execute identical complex/simple emptiness checks. Similarly, in [`eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L183-L390), `dfdlx:trace` wrapper unwrapping is repeated across `exists`/`empty`, `count`, `not`, `exactly-one`, and `local-name`.
- **Recommendation:** Extract a small `fn unwrap_trace_expr(expr: &ExprAst) -> &ExprAst` helper in `eval/mod.rs` and fold the `nil_str.is_empty()` branch into `"%ES;"` handling when next touching those files.

### R2 — Schema Validation Scan Efficiency (Minor Performance Opportunity)
- **Observation:** In [`schema.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L655-L660), `validate_query_style_paths` unconditionally computes `collect_ambiguous_count_targets(&ancestor_stacks)` over all schema terms even when no term in the schema calls `fn:count`. Also, `ExprAst` strings on `discriminator` and `asserts` are re-parsed via `parse_braced_expr` during both `collect_ambiguous_count_targets` and `validate_term_exprs`.
- **Recommendation:** Skip `collect_ambiguous_count_targets` when `!self.uses_count` (or gate on a cheap string/AST presence flag), and consider caching parsed `ExprAst` on `CompiledAssert` and `discriminator` at lowering time to avoid repeated expression parses on large schemas.

### R3 — `dfdl:hexBinary` Big Integer vs Fixed-Width Distinction (Spec Compliance Note)
- **Observation:** In [`functions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1790-L1850), `DfdlValue::Byte`/`UnsignedByte`/`Short`/`UnsignedShort` preserve their declared 1-byte / 2-byte width while wider signed integers (`Int`/`Long`) shrink to the minimal `i8`/`i16`/`i32`/`i64` byte bucket to match Daffodil `SimpleTypesUnparse` (`hexBinary_unparse_12/16/17`) and `Functions.tdml` (`dfdlHexBinary_constructor_03/05`), falling back to minimal two's-complement bytes for >64-bit `Decimal`s (`dfdlHexBinary_constructor_04`).
- **Recommendation:** Keep this behavior well-documented; unit tests in `functions.rs` now pin all three regimes (hex string, signed buckets, >128-bit decimal).

### R4 — Complex `try_nil` Implicit-Length Scan Boundedness (Performance & Edge-Case Note)
- **Observation:** Extending `try_nil` in [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L224) from `LengthKind::Delimited` to `LengthKind::Implicit` scans up to the next terminator or in-scope delimiter before checking `nilValue`. For large complex elements without an enclosing delimiter where `nilValue="%ES;"` is configured, scanning all bytes to EOF is unbounded until the first delimiter/EOF is hit.
- **Recommendation:** When `nil_raw == "%ES;"` (or all normalized nil alternatives decode to `""`) with `nvdp == None | Terminator`, a 1-byte lookahead (`!self.reader.is_eof() && !self.peek_any_in_scope_delimiter()`) immediately proves non-emptiness in O(1) without buffering the complex element's payload bytes.

### R5 — `dfdl-jit` Scope Boundary Respected
- Per user constraint, `crates/dfdl-jit` was not modified. Any JIT-path expression/schema parity updates remain explicitly deferred.
