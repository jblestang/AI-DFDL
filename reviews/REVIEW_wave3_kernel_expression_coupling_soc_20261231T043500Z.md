# Multi-Domain Review — Wave 3 (`dfdl-kernel` & `dfdl-expression`)

- **Date (UTC):** 2026-12-31T04:35:00Z
- **Scope:** `crates/dfdl-kernel`, `crates/dfdl-expression`
- **Constraints checked:** `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, zero new `#[allow(...)]`, 100% public API preserved, root `Cargo.toml` untouched.

## Changes Executed

### `dfdl-kernel`
- Split `src/shared/numbers/pattern.rs` (1,278 code LOC) → `src/shared/numbers/pattern/{mod,affixes,normalize}.rs`.
  - Decomposed `resolve_pattern_affixes_and_sign_compiled` into `match_two_subpatterns` and `match_single_subpattern`.
  - Decomposed `normalize_text_number_with_compiled` via `GroupingValidationCtx` + `validate_and_strip_grouping`.
- Decomposed `src/shared/numbers/format.rs::format_text_number_with_compiled` (811 lines) into `NumberFormatCtx` + 6 mode helpers (`format_patternless_number`, `format_sig_digits_body`, `format_scientific_body`, `format_virtual_decimal_body`, `format_scaling_p_body`, `format_standard_decimal_body`).
- Decomposed `src/shared/calendar/format.rs::format_calendar_with_compiled_opts` (673 lines) into `CalendarRenderCtx` + `render_date_token`, `write_year_digits`, `render_time_token`, `render_tz_token`.
- Decomposed `src/shared/escape.rs::escape_text_with_encoding` (441 lines) into `escape_character_mode` and `escape_block_mode`.
- Bundled `src/shared/delimiters.rs::match_delim_tokens_prefix_inner` (6p → 3p via `DelimMatchCtx`) and extracted `match_raw_byte_token`.
- Preserved `pub fn write_fixed_ascii_padded_to_writer` signature verbatim in `src/shared/fixed_binary.rs` to keep the public API intact.

### `dfdl-expression`
- Split `src/operators.rs` (2,179 total lines) → `src/operators/{mod,exact_decimal,arithmetic,compare}.rs`.
  - Kept `ExactDecimal` internals private to `operators` (`pub(super)`) and exposed only crate-level operator entry points.
- Extracted `src/fn_dispatch.rs` from `src/lib.rs` (1,836 lines), moving `unwrap_node_target`, `normalize_fn_path`, `bits_to_requested_units`, `is_dfdlx_ns`, and `eval_expr_fn_call`.
  - Decomposed `eval_expr_fn_call` into 6 focused special-form helpers: `try_eval_fn_count`, `try_eval_fn_exactly_one`, `try_eval_fn_local_name`, `try_eval_fn_nilled`, `try_eval_fn_namespace_uri`, and `try_eval_fn_check_constraints`.
- Decomposed `src/functions/xsd.rs::eval` (814 lines) into `cast_double`, `cast_float`, `cast_decimal`, `cast_integer`, `cast_boolean`, `cast_date`, `cast_datetime`, and `cast_time`.
- Decomposed `src/navigation/value_length.rs::calc_elem_value_length_bits` (641 lines) into `find_elem_term`, `calc_empty_leaf_length_bits`, `calc_nil_length_bits`, `TextScalarLenCtx` + `calc_text_scalar_length_bits`, `calc_simple_value_length_bits`, and `calc_complex_value_length_bits`.

## Multi-Domain Review Findings

| Domain | Assessment | Remarks |
|---|---|---|
| Architecture & SoC | Strong | Clear vertical slicing by pattern mode, operator family, cast target, and representation mode. `lib.rs` and `operators.rs` God files eliminated. |
| Rust / `#![no_std]` | Strong | Zero `std` leakage; both crates compile and pass 100% of unit tests under `--no-default-features` and `--all-features`. Zero `unsafe`, zero new `#[allow(...)]`. |
| Safety & Correctness | Strong | All arithmetic/slicing guards preserved verbatim; `ExactDecimal` overflow invariants untouched; `format_calendar_with_compiled_opts` keeps its full doc contract. |
| API Compatibility | Strong | 100% of public API signatures and re-exports preserved; `cargo check --workspace --all-targets` passes across all 23 crates. |
| Residual Debt (Low) | Note | `format_scientific_body` (~240 lines) and `format_text_number_with_compiled` caller-side `pub fn` arity (`7p`) remain intentionally unchanged to avoid breaking public API callers across `dfdl-unparser` and `dfdl-expression`. |

## Verification Results
- `cargo clippy -p dfdl-kernel --all-targets`: **0 warnings, 0 errors**
- `cargo test -p dfdl-kernel --no-default-features`: **36/36 PASS**
- `cargo test -p dfdl-kernel --all-features`: **36/36 PASS**
- `cargo clippy -p dfdl-expression --all-targets`: **0 warnings, 0 errors**
- `cargo test -p dfdl-expression --no-default-features`: **65/65 PASS**
- `cargo test -p dfdl-expression --all-features`: **65/65 PASS**
- `cargo check --workspace --all-targets`: **23/23 PASS**
