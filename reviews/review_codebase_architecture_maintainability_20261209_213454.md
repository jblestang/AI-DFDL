# Senior Software Developer Codebase Review — Architecture, Complexity, Parsers & Maintainability

**Date:** 2026-12-09 21:34:54 CET  
**Scope:** Full workspace (`/Users/jean-baptiste/AI-DFDL`, all 11 crates, 209,923 total Rust LOC: 99,149 prod LOC + 110,774 test LOC)  
**Review Lens:** Staff/Principal Rust & Systems Architecture — cyclomatic complexity, readability, separation of concerns, `.pest` grammar vs. hand-written parser boundaries, structural duplication, error/state architecture, monomorphization & allocation costs, auxiliary crate hygiene, and test maintainability.

---

## 1. Executive Summary & Quantitative Health Dashboard

### Overall Verdict
The codebase achieves **impressive functional conformance and memory-safety discipline**: core crates are `#![no_std] + alloc`, workspace lints enforce `deny` on `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, and `arithmetic_side_effects` with **zero production violations** in core crates, and `unsafe` is confined to just two subsystems (`SpinMutex` in `dfdl-core` and Cranelift FFI in `dfdl-jit`).

However, rapid conformance-wave iteration has created **severe structural technical debt** that now directly threatens maintainability, compile times, and bug-fix safety:
1. **Extreme function monoliths:** Multiple production functions exceed **1,000–2,650 LOC**, **CC 300–890**, and **14–24 levels of brace nesting** (`parse_single_element_occurrence_inner`, `eval_fn_call`, `run_suite_with_base_dir`, `parse_term_inner_with_parent`, `parse_schema_document_internal`, `validate_binary_and_text_resolved`).
2. **Active copy-paste drift bugs already in production:** Duplicated 200-LOC prefixed-length convergence loops, duplicated ordered/unordered suspension resolvers, duplicated separator matchers, and 7-way property tables have **already diverged** in ways that cause latent bugs (missing rollback truncation, rejected valid DFDL properties, inconsistent `%#d` entity handling).
3. **Control-flow smuggling & prose string-matching:** Unparser suspensions are smuggled via a mutable `bool` on `DFDLError` (easily lost across `.map_err`), and production control flow branches on `.contains("...")` checks against human-readable error strings in >20 sites.
4. **Under-utilized & bypassed `.pest` grammars:** Existing `.pest` grammars are parsed and then **thrown away and re-parsed** (XPath predicates re-parsed up to 4× + on every runtime eval; `calendar_props.pest` results discarded and re-parsed by hand; `zoned_pattern` re-parsed per value at runtime), while hand-written loops bypass `dfdl_entities.pest`.
5. **30,374 LOC of generic engine monomorphization** (`ParserEngine<'a, S>` / `UnparserEngine<'a, S>`) where **6,421 LOC** never touch I/O and both `ByteSource` / `ByteSink` are already object-safe.
6. **Severe test-suite bloat:** 53.9k LOC of `#[cfg(test)]` tests live inside `dfdl-core/src` (including 15.5k-LOC and 12.3k-LOC wave-appended monoliths with single `#[test]` functions over 1,300 LOC), slowing every incremental compile and eliminating failure isolation.

### Workspace Metrics (All 11 Crates)

| Crate | Prod LOC | Test LOC | Prod Doc Ratio (`///`/`//!`) | Key Architectural Health Signal |
| --- | ---: | ---: | ---: | --- |
| `dfdl-core` | 59,568 | 83,047 | 5.2% | Core engine; 30.4k LOC generic `impl<'a, S>`, 28 prod wave-tags, 53.9k inline `src/` tests |
| `dfdl-schema` | 16,643 | 9,350 | **1.9%** | Lowest doc ratio; 6-stage validation split, 26 `__dfdl_*` sentinel keys, dead `XsdArena` |
| `dfdl-tests` | 5,247 | 10,041 | **2.5%** | `runner.rs` 2,090-LOC depth-24 god fn; XML-to-XML re-serialization in `parser.rs` |
| `dfdl-regex` | 4,312 | 457 | 13.6% | **Cleanest crate boundary** (zero internal workspace deps, `#![no_std]`) |
| `dfdl-payload-generator` | 3,114 | 1,244 | 11.5% | Disables all safety lints crate-wide; PRNG `% 0` bug; broken CLI parser; PCAP endian bug |
| `dfdl-jit` | 3,102 | 1,614 | 8.4% | 32-bit `I64` vs `usize` ABI UB in `transmute`; fragile `ResolvedProperties` denylist |
| `dfdl-layers` | 2,051 | 465 | 6.6% | Clean `#![no_std]`, but ships 6 Daffodil test-only `stl` stubs in prod registry |
| `dfdl-benchmark` | 1,666 | 276 | 21.3% | Cross-crate `include_str!` target of `dfdl-dump`; per-iter `Instant::now()` skew; `.DS_Store` |
| `dfdl-example` | 1,624 | 2,596 | 24.7% | 1,489-LOC flat `lib.rs`; incompatible duplicate `infoset_to_xml`; unused `dfdl-xml` dep |
| `dfdl-xml` | 1,142 | 581 | 11.0% | Clean streaming wrapper, but coupled to whole `dfdl-core` just for `DFDLError`/`QName` |
| `dfdl-dump` | 680 | 1,103 | 17.0% | `include_str!("../../dfdl-benchmark/...")` reach-around; `/Volumes/NO NAME/` in tests |
| **Total** | **99,149** | **110,774** | — | **209,923 LOC**; 0 prod `unwrap`/`panic`/`indexing_slicing` in core crates; 23 `too_many_arguments` |

---

## 2. Barely Comprehensible Code & Extreme Cyclomatic Complexity

Functions above CC ~50 or depth >6 are already hard to verify mentally; the workspace currently has **20+ functions exceeding CC 130–890 and 500–2,650 LOC**.

### Top Complexity Hotspots (Verified via Rust-Lexed Analysis)

| # | Function | Location | LOC | Est. CC | Max Depth | Primary Complexity Driver |
| ---: | --- | --- | ---: | ---: | ---: | --- |
| 1 | `eval_fn_call` | [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L467-L2555) | 2,089 | ~894 | 10 | Single `match` dispatching ~75 functions across 5 namespaces + hardcoded test UDFs |
| 2 | `parse_single_element_occurrence_inner` | [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L315-L2968) | **2,654** | ~611 | **16** | 9 sequential/speculative DFDL phases sharing ~15 mutable flags + 1,353-LOC inline nil engine |
| 3 | `run_suite_with_base_dir` | [runner.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1003-L3092) | 2,090 | ~413 | **24** | Schema discovery, sbt scraping, config, compile, parse, unparse, 3-pass roundtrip pyramid |
| 4 | `parse_calendar_with_compiled_opts` | [parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L259-L1208) | 950 | ~373 | 7 | ICU token matching, lenient/strict validation, Julian math, week/era/AM-PM, TZ in one loop |
| 5 | `parse_element_with_separators_inner` | [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L90-L1301) | 1,212 | ~343 | 11 | All 5 `occursCountKind` modes, separator suppression, IVC shortcut, 11× 9-field rollbacks |
| 6 | `validate_binary_and_text_resolved` | [repr_checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L48-L1230) | 1,183 | ~326 | 11 | Append-only conformance validation rules across all binary & text representations |
| 7 | `lookup_dfdl_property` | [properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1418-L1880) | 463 | ~314 | 6 | Manual 108-arm string reflection mirroring `PropertyKey` |
| 8 | `eval_expr_fn_call` | [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L264-L1132) | 869 | ~306 | 9 | Special-form functions + overlapping dispatch with `eval/functions.rs` + length measurement |
| 9 | `parse_binary_value` | [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/binary.rs#L392-L1615) | 1,224 | ~301 | 9 | Cross-product of `BinaryNumberRep` × `DfdlSimpleType` × `LengthKind` |
| 10 | `decode_text_scalar_value` | [parse_scalar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L25-L1221) | 1,197 | ~298 | 9 | Standard/zoned/pattern numbers, booleans, hexBinary, calendars, coercion (I/O-free!) |
| 11 | `parse_schema_document_internal` | [schema_doc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L21-L1327) | 1,307 | ~294 | **19** | Flat streaming `XmlEvent` loop with inline complexType/simpleType/import/format sub-loops |
| 12 | `parse_term_inner_with_parent` | [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L959-L2294) | 1,336 | ~285 | **18** | Inlines 504-LOC `Sequence`, 550-LOC `Choice`, and `GroupRef` directly inside `match` |
| 13 | `validate_element_pre_resolution` | [pre_resolution.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L13-L1014) | 1,002 | ~254 | 11 | Monolithic raw-`PropertyStore` validation rules |
| 14 | `read_text_payload` | [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L83-L1110) | 1,028 | ~238 | **14** | `LengthKind` × sub-byte encoding × `EscapeKind` × `TextTrimKind` |
| 15 | `validate_rep_type_and_facets_resolved` | [rep_type_and_facets.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L52-L840) | 789 | ~231 | 7 | `repType` + XSD facet resolution and cross-checks |
| 16 | `parse_element_node` | [elements.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L441-L1242) | 802 | ~210 | 9 | 13 boolean/depth flags in flat XML loop + interleaved semantic validation |
| 17 | `unparse_element_with_index_internal` | [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1489-L2516) | 1,028 | ~193 | 11 | NVI, IVC, OVC, framing, inline 196-LOC nil prefix loop, dispatch, `setVariable` |
| 18 | `unparse_binary_value_for_type` | [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L118-L936) | 819 | ~193 | 8 | Monolithic binary encoder across all types & reps |
| 19 | `TdmlTestSuite::parse_xml` | [tdml/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L209-L1002) | 794 | ~188 | 13 | 32 mutable local flags in a flat XML event loop + manual XML re-serialization |
| 20 | `unparse_sequence_members` | [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1647-L2526) | 880 | ~177 | 10 | Ordered sequence walker + separator suppression + stop values + 5-part suspension checkpoints |

*(Note on naive complexity scanners: `annotations.rs::resolve_qname_properties` at [annotations.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L807-L845) is actually 39 LOC — naive brace counters miscount the `'{'` char literal at `L813`. The true monolith in that file is `parse_annotation_container` at [annotations.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L973-L1476), 504 LOC, ~CC 108.)*

### Concrete Decomposition Blueprints for the Worst Offenders

1. **`occurrence.rs::parse_single_element_occurrence_inner` (2,654 LOC → ~120 LOC orchestrator)**
   - **Problem:** Interleaves 9 DFDL §9/§12/§13 phases with ~15 loose mutable flags, immediately-invoked closures (`(|| -> DFDLResult<()> { ... })()`), an inline `enum SimpleParsed` (`L2264`), a 1,353-LOC inline nil engine (`L558-L1910`), and 3 duplicated copies of post-element `stopValue` / `setVariable` / discriminator / assert execution (`L513-L523`, `L1855-L1905`, `L2914-L2965`).
   - **Target structure (`parser/element/occurrence/`):** `OccurrenceFrameState` struct + `ivc.rs` (`L361-L524`), `nil.rs` (`try_parse_logical_nil`, `try_parse_text_nil`, `try_parse_binary_nil`, plus moving nil helpers out of `coercion.rs:L1208-L1412`), `simple.rs` (`L2090-L2435`), `complex.rs` (`L2436-L2840`), and `statements.rs` (single deduplicated `run_post_element_statements`).

2. **`expr/eval/functions.rs::eval_fn_call` (2,089 LOC → thin namespace router)**
   - **Problem:** ~75 functions jammed into one `match` plus embedded `#![no_std]` `ln_f64`/`exp_f64`/`xpath_math_pow` (`L77-L206`) and **hardcoded Daffodil Java/Scala test UDFs** (`sayHello`, `addBoxed`, `primByteFunc` at [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L1852-L1903), [L2033-L2064](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L2033-L2064)) inside `dfdl-core` production runtime!
   - **Target structure (`expr/eval/functions/`):** `string.rs`, `numeric.rs`, `calendar.rs`, `casts.rs`, `dfdl.rs`, `bitwise.rs`, `math_nostd.rs`; move test UDFs behind a pluggable `UserDefinedFunctionRegistry` (or `#[cfg(feature = "test-udfs")]`).

3. **`parser/mod.rs::parse_term_inner_with_parent` (1,336 LOC, depth 18) & `unparser/groups.rs` (6,259 LOC)**
   - Extract `parser/groups/{sequence.rs, choice.rs, group_ref.rs}` and a shared `apply_left_framing` helper (currently duplicated between [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1019-L1065) and [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L220-L267)).
   - Split [unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs) (largest non-test file in the workspace, mixing 6 domains) into `unparser/groups/{mod.rs, choice_match.rs, lookahead.rs, ordered.rs, unordered.rs, stop_value.rs, suspension_replay.rs}`.

4. **`dfdl-schema` compiler monoliths (`schema_doc.rs`, `elements.rs`, `lower/element/validation/*.rs`)**
   - Extract a single shared `parse_simple_type_body` used by both [schema_doc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L380-L748) and [elements.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L864-L1022) (~250 LOC deduplicated), plus per-construct recursive descent helpers to slash nesting depth from 19 → ≤5.
   - Partition the 2,974 LOC across `pre_resolution.rs` / `repr_checks.rs` / `rep_type_and_facets.rs` by DFDL spec domain (`occurs.rs`, `framing_and_length.rs`, `binary_repr.rs`, `text_and_escape.rs`, `calendar_and_number.rs`, `nillable.rs`, `rep_type.rs`, `facets.rs`) sharing a read-only `ElementValidationCtx`.

---

## 3. Separation-of-Concerns & Architectural Boundary Violations

### 3.1 Intra-Crate Module Boundary Leaks ("God Files" & Inverted Dependencies)

1. **Unparser/shared codecs buried inside `kernel/parser/` (inverted dependency):**
   - [parser/numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L1155-L1853) (699 LOC of `format_text_number*`) is called exclusively by the **unparser** and `expr/eval`, never by the parser. Likewise [parser/calendar/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/format.rs) (592 LOC) and [parser/rounding.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/rounding.rs) (531 LOC) are shared/unparser modules.
   - **Fix:** Promote to sibling modules `kernel/numbers/`, `kernel/calendar/`, `kernel/rounding.rs`.
2. **`unparser/element/validation.rs` (2,063 LOC) fuses 3 unrelated subsystems:** XSD facet validation (`L15-L1208`), hand-rolled FNV-1a state hashing with `format!("{:?}")` heap allocations (`L1256-L1360`), and speculative scratch-unparser execution for `dfdl:contentLength`/`dfdl:valueLength` (`L1364-L2063`). Split into `validation.rs` and `unparser/measurement.rs`.
3. **`expr/eval/navigation.rs` (1,752 LOC):** Nearly half the file ([L19-L779](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L19-L779)) is unparse-simulation, encoding/escape application, and value-length bit calculation — even reaching into `crate::kernel::unparser::element::collect_enclosing_group_chain` (`L195`)!
4. **`schema/ir/schema.rs` (2,241 LOC) & `schema/ir/properties.rs` (2,672 LOC):** Both are IR data-definition files bloated with massive behavioral subsystems:
   - `schema.rs` embeds 1,790 LOC (`L451-L2241`) of XPath static type inference and query-style path analysis → extract `schema/static_analysis/`.
   - `properties.rs` embeds 463 LOC of string reflection (`lookup_dfdl_property`) and 758 LOC (`L1914-L2672`) of XSD facet validation & value-space comparators → extract `schema/ir/facets.rs` & `schema/ir/property_lookup.rs`.
5. **`schema/builder.rs` couples IR construction to the runtime parser kernel:** [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L239) calls `crate::kernel::parser::element::coerce_and_validate_ivc_value` during `SchemaBuilder::add_term_with_props`.
6. **`util.rs` (1,580 LOC) is a 6-domain junk drawer:** Header claims panic-free math/slice helpers, yet embeds 550 LOC of IBM Comp-3 Packed/BCD/IBM4690 codecs (`L183-L734`), 200 LOC of IBM System/390 hex-float IEEE-754 transcoding (`L736-L932`), decimal scaling, XML PUA control-char remapping, and endian bit reordering. Move codecs to `kernel/codecs/` and PUA remapping to `infoset/pua.rs`.
7. **`parser/element/checks.rs` (2,244 LOC)** mixes assertions/discriminators (`L14-L756`), recursive prefix-length parsing (`L759-L1731`), simple-value dispatch (`L1733-L2048`), and `xmlparser`-backed `stringAsXml` checking (`L2053-L2155`).

### 3.2 Fragmented 6-Stage Schema Validation & 26 `"__dfdl_*"` Sentinel Keys

Schema validation is currently scattered across **6 overlapping stages spanning 2 crates**:
1. XML attribute extraction ([annotation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L256-L445)): checks ~5 hardcoded enums while deferring ~100 others to Stage 4.
2. Streaming XSD parse ([schema_doc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1147)): prematurely invokes IR `to_resolved_properties(None)` and leaks a Daffodil test name (`"badElementFormProperty2"`) into a production SDE at [annotations.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L1079).
3. Pre-resolution raw string checks ([pre_resolution.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L13-L1014)).
4. Property resolution in `dfdl-core` ([resolution/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/mod.rs#L169-L188)): reaches into internal `dfdl-schema` keys (`__dfdl_set_var_line_N`, `__dfdl_nvi_line_N`).
5. Post-resolution (`repr_checks.rs`) + `SchemaBuilder::validate_schema_ir` ([builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L709-L1245)): re-validates `minOccurs`/`maxOccurs`/`occursCountKind` already checked in Stage 3.
6. Post-build passes ([lower/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L556-L640)): **ordering hazard** — calls `builder.build()?` (running `validate_schema_ir`) *before* copying compiler tunables onto `CompiledSchema` (`L561-L566`), and then re-parses `input_value_calc_str()` with `parse_expr` (`L607-L639`) despite the compiled AST already existing on `input_value_calc_prop`.

Worse, **26 magic `"__dfdl_*"` sentinel keys** (~110+ occurrences: `__dfdl_doc_key`, `__dfdl_element_ref`, `__dfdl_target_ns`, `__dfdl_xsd_raw_type`, `__dfdl_val_err_{N}`, `__dfdl_restriction_missing_base`, `__dfdl_type_and_inline_conflict`, etc.) are smuggled through `PropertyStore` as `PropertyKeyName::Custom(String)` to pass compiler metadata and hack SDE ordering across stages. These belong as **typed fields on `XsdElement`/`XsdSequence`/`XsdChoice`**. Also remove the dead, exported `XsdArena`/`TermId` scaffolding ([xsd_ast.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L86-L170)) and stop exposing `pub Vec` alongside private `NameIndex` (`L216-L320`).

### 3.3 7-Way Stringly-Typed Property Plumbing & Active Table Drift

Adding one DFDL property currently requires manual edits across **7 locations in 3 crates** (`annotation.rs`, 4 match tables in `keys.rs`, `resolution/*.rs`, `ResolvedProperties`, `lookup_dfdl_property`, `dfdl-schema/lower/**`, and `dfdl-jit/layout.rs`). **Verified drift already exists today:**
- **`escapeCharacterPolicy`** is a normative variant in [keys.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs#L58) but **missing from `annotation.rs`** — so `dfdl-schema` rejects it as `"Unknown DFDL property"`.
- **19 properties** in `annotation.rs` (`choiceBranchKeyRanges`, `inputTypeCalc`, `outputTypeCalc`, `parseUnparsePolicy`, `layerEncoding`, `layerLengthKind`, etc.) are missing from `PropertyKey`, silently heap-allocating `PropertyKeyName::Custom(String)` and bypassing `is_inheritable()`.
- **3 diverging `property_allows_expressions` whitelists** exist simultaneously: 12 entries in [entities.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L50-L66), 13 in [calc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calc.rs#L245-L259), and 20 in [functions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions.rs#L317-L341).
- **Fix:** Create a single declarative `define_dfdl_properties!` macro in `dfdl-core` generating `PropertyKey`, `parse`, `as_str`, `is_inheritable`, `allows_expression`, and namespace membership (`Standard`/`Dfdlx`/`Daf`), deleting the duplicate lists in `annotation.rs` and `entities.rs`/`calc.rs`/`functions.rs`.

### 3.4 Cross-Crate Dependency & Boundary Hygiene

| Boundary Issue | Exact Location | Impact & Remediation |
| --- | --- | --- |
| Cross-crate filesystem reach-around | [dfdl-dump/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs#L225-L230) | `include_str!("../../dfdl-benchmark/assets/schemas/DFDLGeneralFormat*.dfdl.xsd")` breaks standalone packaging. Move standard general format XSDs into `dfdl-schema`. |
| Hardcoded Daffodil gzip XSD in compiler | [schema_doc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L820-L830) | Embeds `gzipLayer.dfdl.xsd` XML literal inside the XSD import loop; replace with pluggable built-in schema resolver. |
| Global mutable `LayerRegistry` + prod test stubs | [dfdl-core/layer.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs#L229-L260), [dfdl-layers/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/lib.rs#L53-L71), [lower/helpers.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L237-L241) | `SchemaCompiler` silently rejects valid layers unless host called `dfdl_layers::init()`; `register_all()` ships 6 Daffodil test-only `stl*` stub layers in production binaries (`dfdl-dump` also re-calls `init()` on every compile/parse). Pass `&LayerRegistry` explicitly and gate `stl` behind a `test-layers` feature. |
| Fragile `dfdl-jit` property denylist | [dfdl-jit/layout.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L218-L350) | Inspects raw `ResolvedProperties` fields via manual denylist — any new DFDL property is silently miscompiled by JIT. Replace with exhaustive destructuring or a `JitEligibility` check in `dfdl-core`. |
| Heavy `dfdl-xml` → `dfdl-core` coupling | [dfdl-xml/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/Cargo.toml) & [dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml#L22) | `dfdl-xml` builds all of `dfdl-core` (`chrono`, `icu_*`, `pest`, `dfdl-regex`) just for `DFDLError`/`QName`/`SourceLocation`, while `dfdl-core` depends on `xmlparser` directly for 30 lines in `checks.rs`. Extract a tiny `dfdl-types` leaf crate. |
| Misplaced/unused Cargo deps & dead `std` feature | [dfdl-jit/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/Cargo.toml#L12), [dfdl-example/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/Cargo.toml#L13), [dfdl-payload-generator/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/Cargo.toml#L12-L13), [dfdl-schema/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/Cargo.toml#L10-L12) | Move `dfdl-schema` in `dfdl-jit` to `[dev-dependencies]`; remove unused `dfdl-xml` from `dfdl-example` & `dfdl-payload-generator`; drop prod dependency of `dfdl-payload-generator` on `dfdl-example`; fix `dfdl-schema` `std = ["dfdl-core/std", "dfdl-xml/std"]`; remove unused `check-cfg = ['cfg(dfdl_no_std)']` in root `Cargo.toml:19`. |

---

## 4. Hand-Written Parsers vs. `.pest` Grammars Audit

There are 5 existing `.pest` grammars (321 lines total): `dfdl_expression.pest`, `dfdl_entities.pest`, `calendar_pattern.pest`, `number_pattern.pest`, and `calendar_props.pest`. A pragmatic senior-engineer audit splits every hand-written parser in the workspace into **three buckets**:

### Bucket A — Move Into (or Fix Inside) an EXISTING `.pest` Grammar

1. **XPath predicate re-parsing & hand-written `PathStep` parsers → `dfdl_expression.pest`**
   - [expr/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs#L412-L432): `dfdl_expression.pest:61` already parses `predicate = { "[" ~ expr ~ "]" }`, yet `parse_path_from_pair` **throws away** the inner `Rule::expr` pair, slices brackets, calls `let _ = parse_expr(trimmed)?;` a **2nd time**, and stores `predicate_expr: Option<String>`. It is then re-parsed a **3rd time** in `validate_ast_namespaces` ([expr/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/mod.rs#L234)), a **4th time** in `ast_references_local_name` ([navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1375)), and **on every runtime evaluation** in `normalize_infoset_path` ([navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1273))!
   - **Bonus bug eliminated:** Storing `predicate_ast: Option<Box<ExprAst>>` directly eliminates the broken substring check `pred_str.contains('@') || pred_str.contains("attribute::")` at [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs#L1209) (which false-positives on string literals containing `'@'`).
   - **Grammar bugs to fix:** `parse_path` ([expr/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs#L318-L331)) parses `Rule::path` **without `SOI`/`EOI`**, silently truncating trailing garbage (`"foo !!! bar"`). Add `standalone_path = { SOI ~ path ~ EOI }` and delete the dead `"not" => UnaryOp::Not` arm at `parser.rs:211`.
   - **Hand-written path duplication:** `StepTarget::parse` / `PathStep::from_segment` / `InfosetPath::try_push` ([types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L347-L382), [L493-L584](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L493-L584), [L697-L718](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L697-L718)) use `find('[')`/`rfind(']')` — breaking on `item[']']`, nested brackets `a[b[1]]`, and multiple predicates. Stop string-roundtripping paths through `from_segment()`.

2. **Bypassed `%...;` entity scanners & `%#rXX;` parsers → `dfdl_entities.pest`**
   - [resolution/nil.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/nil.rs#L26-L96): two copy-pasted byte-by-byte `%`..`;` scanners (`validate_logical_value_nil_value`, `validate_literal_character_nil_value`) completely bypass `entity_parser::parse_entity_tokens` and diverge on uppercase `#R` (`L42`) and nested `%foo%bar;`.
   - [resolution/framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/framing.rs#L352-L367) (`fillByte`) re-implements `%#rXX;` parsing manually; [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/framing.rs#L181-L183) (`outputNewLine`) uses `!lit.contains("%NL;")` which false-positives on escaped `%%NL;`.
   - **10+ sites** (`entities.rs:362,380,391`, `number_text.rs:230,429`, `text.rs:226`, `builder.rs:850,1148`, `element/mod.rs:1390,1407`) use `.split_whitespace()` on DFDL string literal lists instead of `parse_delim_alternatives`.
   - **Existing grammar bugs:** [dfdl_entities.pest](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/dfdl_entities.pest#L18) defines `dec_body = @{ ("#d" | "#") ~ ASCII_DIGIT+ ~ &";" }`, causing inconsistent `#d` behavior (`entities.rs:309,682` reject `#d`, while `delimiter.rs:124`, `entities.rs:483,582` accept `%#d13;`); remove `"#d" |` per DFDL §6.3.1. Also [entity_parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entity_parser.rs#L235) parses `Rule::delim_alt` without `SOI`/`EOI`.

3. **Discarded Pest parse trees in `calendar_props.pest` ([iso.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/iso.rs#L69-L103))**
   - `validate_calendar_time_zone` and `is_valid_xs_date_time_epoch` parse with Pest (`Rule::tz_property`, `Rule::xs_date_time`), discard the pairs, and immediately re-parse the raw `&str` by hand! Meanwhile [resolution/calendar.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/resolution/calendar.rs#L119-L123) uses `split('-').nth(2)` to extract the day for diagnostics, which breaks on negative years (`-0001-01-32T00:00:00` extracts month `"01"`). Extract structured fields directly from the Pest pairs.

4. **Runtime re-parsing of `zoned_pattern` → pre-compile via `number_pattern.pest`**
   - [numbers/zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L204-L236), [L312](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L312), [L401-L454](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/zoned.rs#L401-L454): `number_pattern.pest` already defines `zoned_pattern`, yet runtime parse/unparse re-validates the pattern, slices `'V'`/`'+'`/`'P'`, and calls `CompiledNumberPattern::parse_lenient(pat)` **on every value**. Pre-compile zoned sign position & slots into `CompiledNumberPattern`.

5. **Brittle XPath string-slicing in `dfdl-payload-generator` → reuse `dfdl_core::expr::parse_expr`**
   - [schema_walk.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/schema_walk.rs#L21-L57) hand-parses XPath with `find('(')`/`rfind(')')`/`split('/')` instead of walking the `ExprAst` from `dfdl_core::expr::parse_expr`.

### Bucket B — Pre-Compile at Schema Resolution (Rather Than Runtime Re-Parsing; Pest Optional)

These tiny property formats do not need a new `.pest` grammar, **but must stop being re-parsed on every runtime element**:
- `binaryPackedSignCodes` ([util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs#L183-L254), re-parsed per value at `L266, L571`) → pre-parse into `Option<PackedSignCodes>` (`(u8, u8, u8, u8)`) in `ResolvedProperties`.
- `choiceBranchKeyRanges` ([builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L1183-L1225), re-parsed per choice dispatch at [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1762-L1785)) → store `Vec<(i128, i128)>` in `ResolvedProperties`.
- `occursStopValue` ([builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L823-L885), re-tokenized on every array occurrence at [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L1386-L1430) and [groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L3236-L3360)) → pre-parse via `dfdl_entities.pest::delim_list` into typed stop values in IR.

### Bucket C — Intentionally KEEP Hand-Written (Pragmatic Senior Assessment)

Do **not** rewrite these into Pest — PEG grammars would worsen performance, streaming semantics, or error quality:
1. **`crates/dfdl-regex/src/parser.rs` (1,433 LOC):** DFDL §19 regexes require stateful mid-pattern `(?x)` free-spacing mode toggling, character-class set subtraction/intersection (`[a-z&&[^d-f]]`), Table 68 disallowed-construct diagnostics with exact byte offsets, `\Q...\E`, and `max_depth` guards. Keep recursive descent; simply split into `escapes.rs`, `char_class.rs`, and `groups.rs`.
2. **`crates/dfdl-xml/src/reader.rs` (867 prod LOC):** Zero-copy streaming wrapper over `xmlparser::Tokenizer` enforcing `#![no_std]` resource limits. Pest buffers whole inputs and builds parse trees. Keep streaming; deduplicate `decode_entities` vs `decode_attribute_value` (`L395-L517`, 90% identical) via an `EntityDecodeMode` enum and split `next_event` (247 LOC).
3. **Runtime wire-data parsers (`parser/numbers/*`, `parser/calendar/parse.rs`, `PropertySyntax::parse`):** Wire-format hot paths driven by dynamic schema separators/encodings would suffer severe throughput regressions under Pest. Keep hand-written, but decompose `parse_calendar_with_compiled_opts` and `format_text_number_with_compiled`, and unify the **4–6 duplicated lexical validators** below.
4. **Ad-hoc XML/CLI hacks in `dfdl-tests` / `dfdl-dump` / `dfdl-payload-generator`:** Don't use Pest — replace hand-written XML scanners ([tdml/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L53-L134), [tdml/infoset.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L74-L96)) with proper `XmlReader` event handling, and replace broken hand-written CLI flag loops ([dfdl-payload-generator/src/main.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/main.rs#L138-L251)) with `clap` or a validated argument parser.

---

## 5. Cross-Cutting Maintainability Debt, Latent Bugs & Performance Hazards

### 5.1 Error-Handling Architecture & Control-Flow Smuggling
- **Mutable `DFDLError::is_suspension_retryable: bool`** ([error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs#L76)): Set in ~18 sites and intercepted in ~10 sites. Every `.map_err(...)` wrapper in [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1858) (`L1858, 1883, 1903, 2252, 2340`) must manually copy `is_suspension_retryable` and `location`, and any wrapper reconstructing `DFDLError::new(...)` (e.g., [unparser/element/binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/binary.rs#L1354)) silently drops both!
- **Prose `.contains(...)` control flow in >20 production sites:**
  - [occurrence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L433-L438): 5 substring checks (`"does not exist"`, `"is out of range"`, `"does not have a value"`, `"does not have a simple value"`, `"Circular"`) decide fatal RSDE vs. backtrackable Parse Error!
  - [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L62-L65) (`"byte boundary"` / `"not byte aligned"`), [L2237](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2237) (`"bcd only positive, cannot be negative"`).
  - [checks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/checks.rs#L524) (`L524, 681, 1023, 2027`), [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L910) (`L910, 1632, 1654` — even heap-allocating `e.message.to_string()` on lookup misses), [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/builder.rs#L244-L290), [calendar/parse.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs#L1973) (checks `"Tunable Limit Exceeded Error"` string instead of `DFDLErrorKind::ImplementationLimit`), [compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs#L479) (`"Circular dfdl:defineFormat"`).
- **Missing `core::error::Error` impl:** `DFDLError` implements `Display` but not `core::error::Error` (stable since Rust 1.81, `#![no_std]` compatible).
- **Fix:** Add an internal typed `ErrorSubkind` enum (`ForwardDependency`, `MissingInfosetNode`, `ArrayIndexOutOfBounds`, `UndefinedVariable`, `CircularReference`, `AlignmentBoundary`, `CircularDefineFormat`, etc.), a `DFDLError::wrap_context(...)` helper that preserves metadata automatically, and `impl core::error::Error for DFDLError`.

### 5.2 Manual Checkpoint/Rollback Boilerplate & Active Copy-Paste Drift Bugs
- **300+ manual checkpoint/rollback lines** across `unparser/groups.rs` (215 occurrences), `unparser/mod.rs` (41), `parser/element/mod.rs` (31), `parser/mod.rs` (28), `parser/delimiters/scanning.rs` (24), `parser/element/unordered.rs` (21).
- **Latent Bug #1 — 3× duplicated `MAX_PASSES = 4` prefix-length convergence loop (~600 LOC total):**
  - Copy 1: [unparser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/mod.rs#L45-L246) (simple)
  - Copy 2: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1995-L2190) (nil — 0.864 similarity)
  - Copy 3: [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L2606-L2802) (complex — **already drifted**: omits `val_err_len`/`warn_len` rollback truncation AND omits `est_init_bo` convergence tracking!).
- **Latent Bug #2 — Ordered vs. unordered separator matching drift:**
  - [parser/element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L593-L674) was upgraded to `find_longer_in_scope_terminator` + `peek_any_in_scope_delimiter()`, whereas [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L31-L79), [L107-L155](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L107-L155) still use the older `is_in_scope_terminator_longer` without `peek_any_in_scope_delimiter()`.
- **Major Copy-Paste Duplications:**
  - `resolve_unordered_suspensions` ([groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L5383-L5799), 417 LOC) vs. `resolve_and_splice_suspensions` ([groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L5801-L6257), 457 LOC): **0.867 similarity** (~400 LOC redundant).
  - Triplicated `EscapeBlock` state machine in [read_payload.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L583-L770) (`L583-770`, `L1292-1460`, `L1618-1756`) — unify behind a small private `trait EscapeBlockCursor` (~300 LOC removed).
  - **11× manual 15–18 field `UnparserEngine` scratch cloning** (`unparser/mod.rs` 5×, `groups.rs` 3×, `element/mod.rs` 2×, `validation.rs` 1×) and 25-field `ParserEngine::run_sub_engine` cloning.
  - **4–6 copies of lexical parsers:** XSD date/time/tz (5 copies across `infoset/value.rs`, `calendar/iso.rs`, `expr/eval/helpers.rs`, `expr/eval/functions.rs`, `schema/ir/properties.rs`, `calendar/parse.rs`), decimal parsing/scaling (6 copies), float special literals (4 copies, with `"+INF"` divergence between `value.rs:485` and `properties.rs:2633`), and `xpath_round` (`functions.rs:41` drops `-0.0` unlike `helpers.rs:200`).
  - **Parameter explosion (`#[allow(clippy::too_many_arguments)]` × 30 in kernel / 23 prod crate-wide):** peaking at 20 params (`suspend_unordered_tail`), 18 params (`suspend_ovc_and_capture_tail`, `measure_element_content_core`), and a **9-element nested return tuple** in `eval_suspended_segment` ([groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L5229-L5251)).

### 5.3 Monomorphization Bloat & Hot-Path Allocations
- **30,374 LOC of generic engine code:** `impl<'a, S: ByteSource> ParserEngine<'a, S>` (16,288 LOC across 13 files) + `impl<'a, S: ByteSink> UnparserEngine<'a, S>` (14,086 LOC across 7 files). Every nested `SliceByteSource`/`VecByteSink` sub-engine forces duplicate LLVM instantiations when outer callers use `BoundedSource` or `FixedSliceByteSink`.
  - **Zero-risk first step:** Lift the **6,421 LOC of I/O-free methods** (2,841 LOC in `ParserEngine`, 3,580 LOC in `UnparserEngine`, including `decode_text_scalar_value` and `unparse_text_value_for_type_with_trunc`) out of `impl<'a, S>` into non-generic state/free functions.
  - **High-leverage second step:** Both `ByteSource` and `ByteSink` ([io/traits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/traits.rs#L44-L86)) are **already object-safe**. Type-erasing `&mut dyn ByteSource` / `&mut dyn ByteSink` on the outer engine structs (while keeping `BitReader`/`BitWriter`'s 64-bit word buffer register-local) cuts monomorphized IR by 2×–4×.
- **Hot-path cloning & formatting:**
  - `unparser/element/validation.rs:1661, 1748, 1831` deep-clones the 78-field `(*term.properties).clone()` inside `contentLength`/`valueLength` measurement instead of extending `DynamicUnparseOverrides`.
  - [unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1525-L1534) allocates `format!("{}", start_path)` into `unparsed_start_bits` on **every element**, even when the schema uses zero `contentLength`/`valueLength` expressions; and `ovc_values` / `unparsed_start_bits` `BTreeMap`s are full-cloned on every speculative checkpoint (unlike `VariableMap`, which already uses an O(1) undo log).

### 5.4 Safety, Hygiene & Documentation Debt
- **Real UB hazard in `dfdl-jit`:** [structure.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L48-L54), [L274-L275](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L274-L275), [L317-L323](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L317-L323), [L483-L484](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/compiler/structure.rs#L483-L484) declare `src_len: usize` / `dst_len: usize` as `types::I64` instead of `ptr_type` before `unsafe transmute` (UB on 32-bit targets), and lack `// SAFETY:` comments.
- **4 `#[allow(dead_code)]` production items** (`helpers.rs:274`, `framing.rs:592`, `unparser/element/binary.rs:94, 938`) and 1 `#[allow(clippy::large_enum_variant)]` (`xsd_ast.rs:74`) ready for cleanup.
- **Wave-tag clutter & low docs:** 28+ ephemeral ticket tags (`P0-14`, `P1-42`, `T2-P0-2`) in `dfdl-core` production comments (and 800+ in tests); production doc ratios are **1.9%** in `dfdl-schema`, **2.5%** in `dfdl-tests`, and **5.2%** in `dfdl-core`. Replace ticket IDs with evergreen DFDL 1.0 §-section invariants.

---

## 6. TDML Harness, Auxiliary Tooling Crates & Test Suite Architecture

### 6.1 TDML Harness (`crates/dfdl-tests/src/tdml/`)
- [runner.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs#L1003-L3092): 2,090-LOC god function reaching **24 levels of brace nesting** (`L2720-L2803`), ~200 LOC of duplicated external schema discovery + two copy-pasted recursive directory walkers (`L1222`, `L1433`), 8× duplicated error/warning finalization, an inline Scala `build.sbt` string scraper (`L1137-L1170`), a 545-LOC hardcoded `UPSTREAM_TDML_DEFECTS` table (`L84-L629`), an anonymous 10-tuple `SchemaCacheKey` with an out-of-sync doc comment ([tdml/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs#L35-L50)), and a dead debug filter (`L3061` matches `"bytes mismatch"` while `L2855` emits `"bitstream mismatch"`).
- [tdml/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs#L209-L1002): 32 mutable local flags; manually re-serializes `<tdml:infoset>` XML events into a `String` only for `infoset.rs:830` to re-parse that exact XML string.
- [tdml/infoset.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/infoset.rs#L412-L803): 10-arg recursive comparator calling `std::env::var("TDML_DEBUG_COMPARE")` on **every recursive element visit** (`L424` — syscall per node!), plus a hardcoded `CARGO_MANIFEST_DIR/tests/daffodil` path (`L943-L966`).
- [tdml/error_match.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs#L284-L376): 18 ad-hoc phrasing heuristics, some overly broad (`"zoned"` / `"separator"`), risking false-positive negative test passes.

### 6.2 Auxiliary Crates Highlights
- **`dfdl-payload-generator`:** Disables all workspace safety lints crate-wide ([lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/lib.rs#L10-L17), [main.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/main.rs#L6-L12)); `next_range_i64(i64::MIN, i64::MAX)` wraps `diff` to `0u64` and panics on `% 0` ([prng.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/prng.rs#L56-L63)); CLI silently ignores invalid flag values; `PcapFile` reads/writes native-endian without checking magic number.
- **`dfdl-jit`:** Partial choice dispatch silently drops un-JITtable branches (`layout.rs:681-694`) and matches `choiceDispatchKey` by string equality (`L614-L617`); 4 active `#[test]` functions run 100k-iteration timing loops during `cargo test` (`lib.rs:166-429`).
- **`dfdl-layers`:** `GpsSpsParityLayer` stubs register as known layers yet always return SDE; `gzip.rs:291-294` mis-detects trailing `0x1F 0x8B` bytes after a GZIP member as a second member; `ipv4_checksum.rs` hardcodes 20-byte headers (`IHL == 5`).
- **Cross-crate duplication & repo clutter:** `infoset_to_xml` duplicated incompatibly across `dfdl-dump` & `dfdl-example`; PCAP + IPv4 checksum duplicated across 3 crates; `dfdl-dump/src/tests.rs:433,626` hardcode `/Volumes/NO NAME/link16ed6-*`; committed `.DS_Store` (`dfdl-benchmark/assets/.DS_Store`) and ephemeral study/review markdowns in crate roots (`dfdl-jit/`, `dfdl-example/`).

### 6.3 Test Suite Architecture & Developer Velocity
- **53,909 LOC (37.8% of `dfdl-core/src`)** are `#[cfg(test)]` modules compiled on every `dfdl-core` edit:
  - [delimiters_and_edges.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/tests/delimiters_and_edges.rs): **15,501 LOC**, 45 tests (avg 344 LOC/test; largest single `#[test]` is **1,322 LOC**).
  - [suspensions_and_edge_cases.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/suspensions_and_edge_cases.rs): **12,295 LOC**, 39 tests (avg 315 LOC/test; largest single `#[test]` is **903 LOC**).
- **183 of 1,038 tests (17.6%)** have opaque wave names (`test_wave_pu42_p1_2_and_p2_1_parser`) bundling 10–30 unrelated assertions into one function (zero failure isolation, poor parallelism, unusable `cargo test <feature>` filtering).
- **Missing test DSL:** `SchemaBuilder::new()` appears **355×** and `add_term*` appears **1,011×** across just those two files. A small `#[cfg(test)] mod test_dsl` fixture builder would cut test boilerplate by ~50–65%.

---

## 7. Prioritized Phased Refactoring Roadmap

Ordered by **correctness risk & ROI per engineering hour**, with clear verification gates (no behavior change unless fixing a verified latent bug):

### Phase 0 — Immediate Bug & Safety Fixes (Small, Surgical, Highest ROI)
1. **Fix `dfdl-jit` 32-bit ABI mismatch** (`ptr_type` for `usize` in `structure.rs:48-54, 317-323`) + add `// SAFETY:` comments.
2. **Fix complex-element prefix loop rollback/bitOrder drift** by extracting a single `unparse_with_prefix_length` helper (eliminates ~460 LOC across `unparser/element/mod.rs` & `unparser/mod.rs`).
3. **Fix `dfdl-core` grammar & property drift bugs:** add `escapeCharacterPolicy` via unified `define_dfdl_properties!`, fix `dfdl_entities.pest` `#d` rule & `SOI`/`EOI` on `standalone_path`/`delim_alt`, fix `xpath_round` `-0.0` in `functions.rs:41`, fix `prng.rs:60` `% 0` panic, fix `dfdl-schema/Cargo.toml` `std` forwarding, and gate `dfdl-layers` `stl` stubs behind `test-layers`.
4. **Fix `dfdl-dump` cross-crate `include_str!` reach-around** (move `DFDLGeneralFormat*.dfdl.xsd` to `dfdl-schema`) & remove unused Cargo deps / `.DS_Store` / `/Volumes/NO NAME/` paths.
   - *Verify:* `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo check -p dfdl-schema --no-default-features`.

### Phase 1 — High-ROI Structural Abstractions & Duplication Removal
1. **Introduce `ParserCheckpoint` / `UnparserCheckpoint` + `UnparserEngine::fork_scratch`** — collapses ~450 LOC of manual multi-field rollback/cloning and prevents future state-leak bugs.
2. **Typed `ErrorSubkind` + `DFDLError::wrap_context` + `impl core::error::Error`** — eliminates prose `.contains(...)` control flow and silent loss of `is_suspension_retryable`.
3. **Unify duplicated engines:**
   - `resolve_unordered_suspensions` + `resolve_and_splice_suspensions` (`groups.rs`, ~400 LOC removed).
   - `match_sequence_separator` across `parser/element/mod.rs` & `unordered.rs` (fixes active terminator drift).
   - `EscapeBlockCursor` across the 3 `EscapeBlock` loops in `read_payload.rs` (~300 LOC removed).
   - Single canonical `lexical/{calendar,decimal,float}.rs` deleting 4–6 redundant copies.
4. **Eliminate runtime re-parsing:** Store `predicate_ast: Option<Box<ExprAst>>` directly in `PathStep`; extract Pest pairs directly in `iso.rs`; pre-compile `zoned_pattern`, `binaryPackedSignCodes`, `choiceBranchKeyRanges`, and `occursStopValue` into `ResolvedProperties`; gate `unparsed_start_bits` formatting on schema usage.
   - *Verify:* Full `cargo test -p dfdl-core` + full TDML conformance suite (`cargo test -p dfdl-tests`) + zero benchmark regressions (`dfdl-benchmark`).

### Phase 2 — Monolith Decomposition & Concern Separation
1. **Split top kernel monoliths:**
   - `parser/element/occurrence.rs` (2,654 LOC) → `occurrence/{mod,ivc,nil,simple,complex,statements}.rs`.
   - `unparser/groups.rs` (6,259 LOC) → `groups/{mod,choice_match,lookahead,ordered,unordered,stop_value,suspension_replay}.rs` + `SuspendRequest`/`SuspendedSegmentEval` structs.
   - `expr/eval/functions.rs` (2,089 LOC) → `functions/{string,numeric,calendar,casts,dfdl,bitwise}.rs`.
   - `parser/mod.rs::parse_term_inner_with_parent` → `parser/groups/{sequence,choice,group_ref}.rs`.
   - Split `unparser/element/validation.rs` (`validation.rs` + `measurement.rs`), `parser/element/checks.rs`, `schema/ir/{schema,properties}.rs`, `util.rs`, and promote `numbers/` + `calendar/` + `rounding.rs` out of `parser/`.
2. **Clean up `dfdl-schema`:** Replace the 26 `__dfdl_*` sentinel keys with typed AST fields, extract `parse_simple_type_body`, split `lower/element/validation/` by spec domain, fix `builder.build()` tunable ordering, delete dead `XsdArena`/`TermId`, and remove `dfdl-schema` ↔ `parser` coupling.
3. **Decompose `dfdl-tests/src/tdml/`:** Split `runner.rs` (`schema_resolver.rs`, `config.rs`, `roundtrip.rs`, `upstream_defects.rs`), replace `SchemaCacheKey` tuple with a struct, fix `TDML_DEBUG_COMPARE` per-node env lookup, and eliminate XML-to-XML re-serialization in `tdml/parser.rs`.
   - *Verify:* `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`; verify no function exceeds ~300 LOC or depth 8 in refactored modules.

### Phase 3 — Deep Architecture, Compile-Time Velocity & Test Modernization
1. **De-monomorphize `ParserEngine` / `UnparserEngine`:** First lift the ~6,421 LOC of I/O-free methods out of `impl<'a, S>`; then benchmark `&mut dyn ByteSource` / `&mut dyn ByteSink` erasure on the engine structs to slash compile times & binary size.
2. **Extract `dfdl-types` leaf crate & explicit `&LayerRegistry` injection:** Decouple `dfdl-xml` from `dfdl-core`'s heavy ICU/chrono/pest stack and eliminate global mutable layer registry state.
3. **Modernize test architecture:** Build a `#[cfg(test)] mod test_dsl` fixture builder, break `delimiters_and_edges.rs` (15.5k LOC) and `suspensions_and_edge_cases.rs` (12.3k LOC) into domain-named integration tests under `crates/dfdl-core/tests/`, move `dfdl-jit` timing loops into benchmarks, and strip wave-tag clutter from production comments in favor of evergreen DFDL 1.0 §-section docs.
   - *Verify:* Measure `cargo test -p dfdl-core` incremental rebuild time before/after, confirm 100% test count preservation (splitting mega-tests strictly increases granular `#[test]` count), and re-run `graft build` after major file splits.

