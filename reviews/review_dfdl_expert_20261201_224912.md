# Deep DFDL v1.0 Expert Audit

**Timestamp:** `20261201_224912`  
**Prior Audit:** [`reviews/review_wave2_dfdl_conformance_20261201_223824.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_wave2_dfdl_conformance_20261201_223824.md)  
**Scope:** Specification conformance audit of `dfdl-core` and `dfdl-schema` beyond Wave 2 (no source files modified).

---

## 1. Wave 2 Conformance Verification (Confirmed Sound)

- **§9.5.1 / §9.5.2 Statement Evaluation Order:** `dfdl:discriminator` executes before `dfdl:assert` across all 7 parser sites, and sequence expression discriminators still evaluate on failed sequence bodies against partial infosets ([`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1136-L1157), [`occurrence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence.rs#L73-L81)).
- **§12.3.2 Final Terminator at EOF:** Enforced strictly when `documentFinalTerminatorCanBeMissing="no"` via `BitReader::is_document_eof()`.
- **§8.1 Lexical Property Scoping:** `lexical_child_parent_props`, `resolve_member_occurs_count_kind`, and unified `PropertyKey::is_inheritable()` / `PropertyStore::merge_parent()` isolate local component properties cleanly.
- **XPath 2.0 / F&O §6.2.4 Arithmetic:** `UnsignedLong`, `ExactDecimal`, `integer div integer -> Decimal`, and `parse_non_neg_integral_decimal` coercion in `occursCount` and `length` conform across tested schemas (including PNG `PLTE`).

---

## 2. P0 / High-Severity DFDL v1.0 Findings

### DFDL-P0-1: `dfdl:occursCountKind="stopValue"` Is an Unimplemented Stub (§16.1.5)
- **Locations:** [`crates/dfdl-core/src/kernel/parser/element/mod.rs:253`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L253-L255), [`crates/dfdl-core/src/kernel/parser/element/mod.rs:963-966`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L963-L966)
- **Details:** `dfdl:occursStopValue` has zero production consumers in `dfdl-core` or `dfdl-schema` (only referenced in a test in `lowering_and_discriminators.rs`). In [`mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs#L253-L255), `OccursCountKind::StopValue` is grouped with `OccursCountKind::Fixed` and never parses until or emits a stop value on unparse.
- **Risk:** Schemas declaring `occursCountKind="stopValue"` silently parse as `fixed`/`minOccurs` without recognizing or terminating at `dfdl:occursStopValue`.

### DFDL-P0-2: Escape Scheme Parse & Unparse Symmetry Bugs (§13.2.1)
- **Unparse (`escapeEscapeCharacter` unconditionally doubled):** In [`crates/dfdl-core/src/schema/ir/escape.rs:81-88`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L81-L88) (`EscapeKind::EscapeCharacter`) and [`L174-L182`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs#L174-L182) (`EscapeKind::EscapeBlock`), whenever the input matches `escapeEscapeCharacter`, it is unconditionally doubled even when NOT immediately followed by `escapeCharacter` or `escapeBlockEnd`. Per DFDL §13.2.1, `escapeEscapeCharacter` only escapes an immediately following `escapeCharacter` / `escapeBlockEnd` (and during `EscapeBlock` parsing at [`read_payload.rs:340-358`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L340-L358), a standalone `escapeEscapeCharacter` is preserved literally, causing round-trip corruption).
- **Parse (`escapeBlock` fall-through after closing delimiter):** In [`crates/dfdl-core/src/kernel/parser/text/read_payload.rs:330-382`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs#L330-L382), once the `if is_block { ... break; }` loop consumes `escapeBlockEnd`, execution falls straight into `while !self.reader.is_eof()` (`L371-381`) and reads any extra trailing bytes before the next active delimiter as part of the element payload instead of stopping or rejecting trailing non-whitespace content.

### DFDL-P0-3: Missing `emptyValueDelimiterPolicy` Unparse Handling & Unwired `useNilForDefault` (§12.3.1, §13.15–§13.16)
- **`emptyValueDelimiterPolicy` in unparser:** `empty_value_delimiter_policy` has zero references in `crates/dfdl-core/src/kernel/unparser/`.
  - [`unparser/mod.rs:960-974`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L960-L974) checks `nil_value_delimiter_policy` for nilled elements, but always emits initiators (and terminators) for empty non-nil elements regardless of `emptyValueDelimiterPolicy` (`none`, `initiator`, `terminator`, `both`).
  - [`unparser/groups.rs:381-447`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L381-L447) (`is_empty_infoset_element`) assumes an empty `String` with `has_initiator || has_terminator` is never empty representation rather than consulting `emptyValueDelimiterPolicy`.
- **`dfdl:useNilForDefault`:** Present only in [`PropertyKey::parse`/`as_str`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/keys.rs#L242) and never resolved or applied during default value processing.

### DFDL-P0-4: Variable State Machine Violations (§7.7)
- **Silent creation of undeclared variables:** [`new_variable_instance`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L551-L570) and [`set_external_variable`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L499-L503) silently define unknown variables as `DfdlSimpleType::String` instead of returning a `SchemaDefinition` error.
- **Unparse bypass on set-after-read:** [`set_variable_validated`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs#L386-L400) allows overwriting a variable in `VariableState::Read` whenever `!is_parsing`, violating DFDL §7.7 single-assignment semantics.
- **Namespace-blind direction lookup:** [`execute_new_variable_instances`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L598-L600) checks `VariableDirection::UnparseOnly` by `local_name` without verifying namespace URI matching.

---

## 3. P1 / Medium-Severity DFDL v1.0 Findings

### DFDL-P1-1: Unordered Sequence Conformance Gaps (§14.3, §16.1.4)
- **Location:** [`crates/dfdl-core/src/kernel/parser/element/unordered.rs:143-363`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs#L143-L363)
- **Details:**
  - Speculative rollback (`L192-243`, `L280-284`) rolls back reader, builder, variables, and `validation_errors`, but fails to truncate `warnings`, `in_scope_delimiters`, and `in_scope_terminators`.
  - `_sep_policy` (`L149`) is unused.
  - Zero-consumption guard (`L220`) compares full `Checkpoint` (which now includes `bit_order`) instead of `bit_position`.
  - `L326-332` raises a `Parse` error when `parsed_cnt < elem.min_occurs` even when `occursCountKind="parsed"`, whereas under DFDL §16.1.4 `minOccurs` on `occursCountKind="parsed"` is a validation constraint only.
  - No unparser-side support exists for `SequenceKind::Unordered`.

### DFDL-P1-2: Complex `lengthKind="prefixed"` Unparse Fidelity (§12.3.4)
- **Location:** [`crates/dfdl-core/src/kernel/unparser/mod.rs:1192-1256`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L1192-L1256)
- **Details:**
  - Hardcodes `BitOrder::MostSignificantBitFirst` (`L1194`) rather than `self.writer.bit_order()`.
  - Computes `LengthUnits::Bits` from byte-rounded `buf.len() * 8` (`L1233`) and writes whole bytes (`L1256`) rather than exact bit length via `write_bit_chunk`.
  - Sub-unparser setup omits `current_namespaces`, `ovc_values`, `dynamic_overrides`, and `warnings` propagation.

### DFDL-P1-3: `choiceLengthKind="explicit"` Sub-Byte & Encoding Discrepancies (§15.1.2)
- **Unparse ([`unparser/mod.rs:692-701`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L692-L701)):** Uses raw `term.properties.fill_byte` with manual MSBF bit shifting rather than `fill_byte_value` + `write_fill_padding` (broken for LSBF or entity/hex `fillByte`).
- **Parse ([`parser/mod.rs:1367-1383`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L1367-L1383)):** Pre-check multiplies `LengthUnits::Characters` by 8 bits (`_ => b_len.saturating_mul(8)`), miscomputing explicit branch sizes for UTF-16/UTF-32 and sub-byte charsets.

### DFDL-P1-4: Cross-Sequence OVC Suspensions & String-Coupled Error Gating (§17, §23)
- **Location:** [`crates/dfdl-core/src/kernel/unparser/groups.rs:20-33, 1148-1310`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L1148-L1310)
- **Details:** `DeferredSegment` resolution runs per sequence instance, so an OVC inside an earlier child sequence/complex element cannot suspend waiting on a later sibling in an enclosing sequence. Additionally, `is_suspendable_ovc_error` still classifies forward-dependency errors by message substring instead of a dedicated `DFDLErrorKind` or suspension marker.

---

## 4. Recommended Prioritization (Wave 3 Backlog)

1. **P0:** Fix `escapeBlock` trailing-data fallthrough & `escapeEscapeCharacter` doubling rule ([`escape.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/escape.rs), [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs)).
2. **P0:** Wire `emptyValueDelimiterPolicy` in unparser delimiter/empty-rep logic ([`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), [`unparser/groups.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs)) and either implement `useNilForDefault` & `occursCountKind="stopValue"` or emit explicit `SchemaDefinition` diagnostics rather than silent `Fixed` behavior.
3. **P0:** Tighten variable state transitions in [`variables.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs) and namespace matching in [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs).
4. **P1:** Complete rollback, `occursCountKind="parsed"` `minOccurs` validation, and bit-position check in [`unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs); fix bit-level `prefixed` complex unparse and `choiceLengthKind="explicit"` fill/character calculations.
