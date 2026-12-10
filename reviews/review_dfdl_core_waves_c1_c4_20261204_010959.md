# DFDL v1.0 Schema Conformance Remediation & Expert Review — `dfdl-core` Waves C1–C4

**Date:** 2026-12-04 01:09:59 CET  
**Baseline Audited:** [review_dfdl_core_schema_expert_20261203_212658.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_dfdl_core_schema_expert_20261203_212658.md) (`18 P0`, `24 P1`, `11 P2`)  
**Scope:** Full remediation across **Waves C1, C2, C3, C4A, and C4B** in `dfdl-core` (with targeted coordination in `dfdl-schema`) under OGF DFDL v1.0, W3C XML Schema 1.0, and XPath 2.0 / F&O rules.

---

## 1. Executive Summary

All **53 conformance findings** (`18 P0`, `24 P1`, `11 P2`) from the `dfdl-core` schema-conformance audit have been remediated across four waves and verified without modifying any official Apache Daffodil test fixture under `crates/dfdl-tests/tests/daffodil/`:

| Wave | Findings Covered | Status |
|---|---|---|
| **Wave C1** | Identity, Scoping, Entities & Property Resolution (`P0-1`, `P0-7`–`P0-12`, `P1-6`–`P1-12`) | **Complete & Verified** |
| **Wave C2** | Schema IR, Types, Patterns, Delimiters & Escapes (`P0-2`–`P0-6`, `P1-1`–`P1-5`) | **Complete & Verified** |
| **Wave C3** | Infoset Path Navigation & Schema-Coupled Expressions (`P0-13`–`P0-15`, `P1-13`–`P1-18`) | **Complete & Verified** |
| **Wave C4A** | Kernel Runtime Semantics (`P0-16`–`P0-18`, `P1-19`–`P1-24`) | **Complete & Verified** |
| **Wave C4B** | Medium & Edge-Case Defects (`P2-1`–`P2-11`) + `graft build` | **Complete & Verified** |

---

## 2. Verification Gates (Final Post-Wave-C4B Run)

All four required workspace gates ran cleanly after the final edit:

1. **`no_std` + `alloc` Check:**  
   `cargo check --no-default-features -p dfdl-core -p dfdl-schema` → **exit 0**
2. **Clippy Lint Gate:**  
   `cargo clippy --workspace --all-targets -- -D warnings` → **exit 0** (`0` warnings; enforces `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::arithmetic_side_effects)]`)
3. **Workspace Unit & Conformance Tests:**  
   `cargo test --workspace --exclude dfdl-tests` → **exit 0**
   - `dfdl-core`: **395 passed, 0 failed** (includes new Wave C1–C4 unit suites, e.g., `test_wave_c4a_*` and `test_wave_c4b_*`)
   - `dfdl-schema`: **188 passed, 0 failed**
   - `dfdl-benchmark`: **16 passed, 0 failed**
   - `dfdl-xml`: **9 passed, 0 failed**
   - Doc-tests: **4 passed, 0 failed**
4. **Full TDML & Real Schema Suite (Release Mode):**  
   `cargo test -p dfdl-tests --release --lib` → **exit 0**  
   - **185 passed, 0 failed, 2 ignored** (finished in `100.97s`), including `test_apache_daffodil_official_tdml_suite` and all active `test_dfdlschema_*` suites (`bmp`, `envelope_payload`, `jpeg`, `mil_std_2045`, `pcap`, `png`).
5. **Repository Context Graph Rebuild:**  
   `graft build` → **exit 0**

---

## 3. Domain Review & Architecture Notes (Waves C4A & C4B)

### 3.1 Runtime Schema Semantics (Wave C4A: `P0-16`..`P0-18`, `P1-19`..`P1-24`)

- **Variable Scoping & Atomicity (`P0-16`):**  
  Moved `dfdl:newVariableInstance` push/pop inside per-occurrence element parsing ([occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs)) and unparsing ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)), added `pop_new_variable_instances_up_to` atomic partial-push rollback on default expression errors ([parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs), [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs)), and guarded exit cleanup with closure scopes so early returns and layered sequences never leak variable frames.
- **Sub-Byte `LengthUnits::Characters` (`P0-18`):**  
  Kept `EncodingKind::unit_bits()` returning `1` for sub-byte alignment rules while adding `EncodingKind::char_width_bits()` and `encoding_char_width_bits` ([encoding/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/mod.rs)), routing all 10 character-width sizing sites (`endOfParent`, `prefixIncludesPrefixLength`, text prefixes, complex character lengths, and text nil explicit lengths) through character width instead of `1`-bit alignment unit width.
- **Binary Bounds, OVC, `occursCountKind="expression"`, Escapes (`P0-17`):**  
  - Reordered [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs)::validate_unparse_value so simple-type lexical/type range validation (`"not a valid xs:int"`) executes *before* explicit bit-width bounds (`check_explicit_binary_int_bit_bounds`) on both fast-path and generic paths, preserving `SimpleTypes.tdml::binaryInt_unparseError`.
  - Allowed signed explicit binary lengths `1 <= bits < 64` to accept `[-(2^(bits-1)), 2^bits - 1]` (`check_signed_range` in [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs) and `check_explicit_binary_int_bit_bounds` in [validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs)), preserving signed negative checks while allowing unsigned-pattern OVC values such as `255` in 8-bit `xs:int` (`outputValueCalc2.tdml::ovcIgnoreOVCElem`).
  - Added static fixed-width sequence `precheck_sequence_bit_order_boundaries` ([unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)) so off-byte-boundary `bitOrder` transitions report SDE prior to element value overflow (`BitOrder.tdml::bitOrderChangeInvalid2Unparser`).
  - Enforced `occursCountKind="expression"` bounds as Validation Errors (not Parse Errors when `count < minOccurs`, plus unparse `> maxOccurs` validation) and implemented bounded (`unescape_bounded_text`) and sub-byte (`read_sub_byte_delimited_escaped`) escape scheme unescaping ([read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs)) plus sub-byte escape serialization ([text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/text.rs)).
- **Statement Ordering, Implicit Strings, Defaults, `choiceLength`, Prefixes, Nillables, `encodingErrorPolicy` (`P1-19`..`P1-24`):**  
  - Ordered Sequence/Choice execution to `NVI -> left framing -> pattern statements -> setVariable -> initiator -> body -> terminator -> expression statements -> right framing` and added `peek_pattern_text` without infoset fallback ([checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs)).
  - Added `ResolvedProperties::implicit_string_length()` ([properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs)) for `xs:string` with `lengthKind="implicit"`.
  - Materialized absent/partial array defaults on unparse and gated parse `useNilForDefault` with `(!is_occurrence_pou || matched_initiator)`.
  - Saved/restored `bit_limit` across `choiceLengthKind="explicit"` and capped `trailingEmpty` separator consumption ([parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs)).
  - Populated `PrefixLengthDescriptor` with its own `encoding`/`byte_order`/`bit_order` ([type_resolution.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs)), centralized `count_payload_length_units` with `Utf16Width::Variable` surrogate-pair counting ([unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [unparser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs)), wrote raw single-byte binary `literalValue` nil values without UTF-8 expansion, wired `validate_unparse_facets_and_fixed` across `ElementState::{Value, Empty, NoValue, Absent}` (skipping `inputValueCalc` per §17.1 to keep `mil-std-2045` valid), added `decode_sub_byte_char_strict` under `encodingErrorPolicy="error"` ([encoding/traits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/encoding/traits.rs), `encoding/sub_byte/{icao,dfi_alpha,dfi_264,dfi_1661,mod}.rs`), and added `escapeBlock` trailing pad consumption.

### 3.2 Medium & Edge-Case Fixes (Wave C4B: `P2-1`..`P2-11`)

- **`P2-1` / `P2-2` / `P2-11` (`schema/ir/schema.rs`, `schema/builder.rs`):**  
  Added `(alignment > 1 && alignment_kind == AlignmentKind::Automatic)` to `term_has_representation_impl` and `leading_skip > 0 || trailing_skip > 0` to `term_requires_representation_impl`; converted `AlignmentUnits::Bits` skip values via `.div_ceil(8)` in `validate_schema_ir`. (`P2-2` `find_term_by_path` and `P2-11` `alloc_id`/exponent digits/`infer_static_expr_type` were already closed in C1–C3.)
- **`P2-3` ([types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs)):**  
  `InfosetPath::fmt` now omits leading `/` on relative paths; `InfosetPath::try_push` keeps `{uri}local` Clark URIs intact instead of splitting on `:`; `PathStep::from_segment` and `StepTarget::parse` handle `child::`/`parent::`/`self::` axes cleanly.
- **`P2-4` / `P2-5` ([keys.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs), [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/framing.rs), [string.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/string.rs), [number_binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/number_binary.rs), [annotation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs)):**  
  Renamed `PropertyKey::TextNumberBase` to `TextStandardBase`, added 17 missing normative DFDL 1.0 properties to `PropertyKey`, removed non-normative aliases (`"textNumberBase"`, `"BE"`, `"LE"`, `"MSBF"`, `"LSBF"`, `"textPadChar"` — while normalizing legacy `http://www.dfdl.org/7793` `textPadChar` in `annotation.rs`), and added strict `binaryPackedSignCodes` nibble validation (`4` hex codes `A..=F`, distinct `+`/`-`).
- **`P2-6` / `P2-7` ([operators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/operators.rs), [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs), [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/value.rs)):**  
  Replaced >38-digit `Decimal` `f64` fallback with explicit overflow error on arithmetic and arbitrary-precision decimal string comparison (`cmp_decimal_str_arbitrary`), switched `div 0`/`mod 0` to `DFDLErrorKind::Parse`, moved `checkRange*` to exact `eval_cmp`, tightened `dfdl:testBit` argument checks, added 0-arg `fn:string()`/`fn:string-length()`, fixed `Decimal("-0.0").is_negative()`, restricted float/double specials to `"INF"`/`"-INF"`/`"NaN"`, formatted finite floats/doubles outside `[1e-6, 1e6)` in XPath 2.0 scientific notation, and aligned XSD 1.0 negative leap-year validation.
- **`P2-8` / `P2-9` / `P2-10` ([parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs), [parser/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs), [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)):**  
  Enforced Unparse Error on required hidden simple elements lacking default/`outputValueCalc`/`nillable`; restored `bitOrder` on child exit strictly at byte boundaries (`position().0 % 8 == 0`); added `emptyElementParsePolicy="treatAsAbsent"` and `trailingEmptyStrict` to unordered sequence parsing plus hidden/default/forward-OVC suspension resolution (`resolve_unordered_suspensions`) to unordered unparsing; read exact leading 4-bit nibble for `8k+4`-bit packed/BCD/IBM4690Packed binary calendars; and scaled suspension resolution loop passes by `segments.len().max(MAX_SUSPENSION_PASSES)`.
