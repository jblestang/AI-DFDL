# Multi-Domain Code Review: Full ICU / DFDL `textNumberPattern` Grammar in Pest

**Date:** 2026-12-09 08:40:50 +0100
**Files Reviewed:**
- `crates/dfdl-core/src/schema/ir/number_pattern.pest` (175 lines)
- `crates/dfdl-core/src/schema/ir/number_pattern.rs` (1,355 lines)
- `crates/dfdl-core/src/kernel/parser/numbers/zoned.rs` (640 lines)

---

## 1. Architecture & Grammar Lifting Summary

The previous 23-line tokenizer in `number_pattern.pest` only split quotes, `*<pad>`, and `;`, leaving subpattern affix/body boundaries, pad placement, and all 4 numeric body grammars (`@`, `V`, `P`, standard/scientific decimal, integer grouping intervals) in Rust (`find_body_bounds`, `classify_and_validate_body`, and `validate_zoned_pattern_tokens`).

Now `number_pattern.pest` encodes the full grammar directly:
1. **`strict_pattern`**: Parses `pos_subpattern` and optional `neg_subpattern` separated by `subpattern_sep` (`;`), including:
   - Exact pad positions (`pad_before_prefix`, `pad_after_prefix`, `pad_before_suffix`, `pad_after_suffix`), forbidding `*` padding on `V`/`P` via `paddable_body`.
   - Affixes (`prefix`, `suffix`) built from `escaped_quote`, `quoted_literal`, `plus_sign`, `minus_sign`, `percent_sign`, `permille_sign`, `affix_ws`, and `affix_literal`, while excluding unquoted special tokens (`E`, `.`, `,`, `V`, `P`, `@`, `#`, `0-9`, `_`, `¤`).
   - All 4 body rules: `sig_digits_body` (`@`, `#`, `exponent`), `virtual_decimal_body` (`grouped_int_with_dot?`, `V`, `v_frac_part`), `scaling_p_body` (`p_leading` / `p_trailing`), and `standard_body` (`sci_body` / `decimal_body` / `grouped_int_no_dot` / `frac_part`).
   - Negative affix-only forms (such as `#;'text'`) via the final `| prefix` arm of `neg_subpattern`.
2. **`zoned_pattern`**: Parses DFDL §13.6.2 zoned patterns (`+` allowed strictly leading or trailing, never both; `zoned_virtual_decimal`, `scaling_p_body`, or `zoned_digits`), consumed by `validate_zoned_pattern` and `zoned.rs::validate_zoned_pattern_tokens`.
3. **`diag_pattern`**: Compact lexical fallback used strictly on validation error paths (`diagnose_invalid_pattern`) to preserve exact legacy SDE substrings and by `parse_lenient` (`compile_fallback`) for non-strict synthetic test inputs (`"0';'0;(-0';'0)"`).

---

## 2. Rust, `#![no_std]`, and Workspace Lint Review

- **Zero new dependencies; `#![no_std]` + `alloc` clean:** Verified with `cargo check -p dfdl-core --no-default-features` (exits `0`, 0 warnings).
- **Zero-panic / zero-lint-warning:** Verified with `cargo clippy --workspace --all-targets -- -D warnings` (exits `0`, 0 warnings). All pair children are traversed via safe `Option` / iterator combinators and checked arithmetic (`saturating_add`, `saturating_sub`).
- **Omitted affix default bug caught & fixed:** Manual `impl Default for CompiledAffix` sets `lax_optional_no_plus: true` and `lax_optional_allow_plus: true` (matching empty affix slices) so omitted suffixes/prefixes remain optional under `textNumberCheckPolicy="lax"` (e.g., `'optional:'0000` and `' '0`).

---

## 3. DFDL 1.0 Conformance & SDE Parity

- **Grouping intervals (`extract_grouping_from_int_node`):** Distinguished `Rule::grouped_int_with_dot` from `Rule::grouped_int_no_dot` for trailing-comma detection (`"#,##0,.00"` -> `None`, whereas `"#,##0"` -> `(3, 3)`), and gated `secondary` extraction on `seg_lens.len() >= 3` so single-comma `"#,##0"` / `"#,##0.00"` yields `Some((3, 3))` while multi-comma `"#,##,###0"` yields `Some((4, 2))`.
- **Inherited zoned `textNumberPattern` compatibility (`P0-27`):** `compile_inner(..., is_zoned = true)` accepts inherited patterns containing quoted literals such as `'V'00` (verified by `test_wave_s3_p0_25_and_p0_27_inherited_applicability_and_no_bypass`), while rejecting unquoted disallowed tokens (`@`, `E`, `e`, `;`, `.`, `,`, `%`, `‰`, or invalid `+`). Strict DFDL §13.6.2 syntax (`Rule::zoned_pattern`) is enforced via `validate_zoned_pattern` in `zoned.rs` when parsing actual zoned elements.
- **SDE substring preservation:** Preserved exact diagnostics verified across unit tests and the 4,687-case Daffodil TDML suite.

---

## 4. PEG Ordered-Choice & Backtracking Review

- **`hash_only_seg` negative lookahead (`!("#" | ASCII_DIGIT)`):** Prevents `"#"+` from splitting a `"##0"` segment during PEG backtracking on grouped patterns such as `"#,##0"`.
- **Pad priority ordering in `pos_subpattern` / `neg_subpattern`:** Ordering `pad_before_prefix` before `pad_after_prefix` and `pad_before_suffix` before `pad_after_suffix` resolves `*0#,##0` as `BeforePrefix` and `#,##0*0` as `BeforeSuffix` deterministically without ambiguity.
- **Disjoint token classes:** `affix_forbidden` cleanly separates `affix_literal` from all structural pattern metacharacters, eliminating exponential backtracking across `prefix`, `body`, and `suffix`.

---

## 5. Verification Results (Post-Final-Edit)

- `cargo test -p dfdl-schema -- wave_s3_p0_25`: **1 passed, 0 failed** (187 filtered).
- `cargo check -p dfdl-core --no-default-features`: **exits `0`** (0 warnings).
- `cargo clippy --workspace --all-targets -- -D warnings`: **exits `0`** (0 warnings across all 10 workspace crates).
- `cargo test --workspace --exclude dfdl-tests`: **exits `0`**:
  - `dfdl-core`: **497 passed** unit tests + **4 passed** doc-tests
  - `dfdl-schema`: **188 passed**
  - `dfdl-example`: **6** unit + **7** `integration_tests` + **29** `test_adexp` + **9** `test_stanag5602_simple` passed
  - `dfdl-payload-generator`: **20** `test_payload_generator` passed
  - `dfdl-regex`: **18 passed**
  - `dfdl-benchmark`: **16 passed**
  - `dfdl-jit`: **15** unit + **1** `test_dump_assembly` + **2** `test_faketdl_comparison` passed
  - `dfdl-dump`: **11 passed**, 2 pre-existing `#[ignore]` benchmarks
  - `dfdl-layers`: **10 passed**
  - `dfdl-xml`: **9 passed**
- `cargo test --release -p dfdl-tests`: **exits `0`** (**185 passed, 0 failed, 2 pre-existing `#[ignore]`**: `test_dfdlschema_gps_sps` and `test_dfdlschema_pcap2`), including `test_apache_daffodil_official_tdml_suite`, `test_dfdlschema_jpeg`, `test_dfdlschema_pcap`, `test_dfdlschema_png`, and `test_dfdlschema_mil_std_2045`.
