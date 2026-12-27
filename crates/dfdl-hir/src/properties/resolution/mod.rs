//! DFDL Property Resolution Engine (DFDL 1.0 §6.3, §7, §8.1, §11–§17).
//!
//! # Architecture Role
//!
//! Entry point for compiling a raw, string-keyed `PropertyStore` (plus an optional
//! enclosing/default `parent` `PropertyStore`) into a typed, validated `ResolvedProperties`
//! IR struct consumed by the schema compiler, parser, and unparser.
//!
//! Organizes property compilation into spec-aligned category submodules:
//! - [`framing`]: §11 Content/Encoding/ByteOrder & §12.1–§12.2 Framing/Delimiters/Alignment
//! - [`length`]: §12.3 Length Calculation Properties
//! - [`text`]: §13.2–§13.3 Properties Common to Text Representation, Escape Schemes & Bidi
//! - [`string`]: §13.4 Properties Specific to String
//! - [`number_text`]: §13.5–§13.6 Properties Specific to Number (Common & Text Representation)
//! - [`number_binary`]: §13.7–§13.8 Properties Specific to Number & Float/Double with Binary Representation
//! - [`boolean`]: §13.9–§13.10 Properties Specific to Boolean (Text & Binary Representation)
//! - [`calendar`]: §13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation)
//! - [`nil`]: §13.15–§13.16 Properties for Nillable Elements
//! - [`groups`]: §14 Sequence Groups, §15 Choice Groups & §16 Arrays/Occurs
//! - [`calc`]: §17 Calculated Value Properties & §7 Assertions/Discriminators/Variables
//! - [`extensions`]: `dfdlx:`/`daf:` Extensions, `parseUnparsePolicy`, XSD Facets & Namespaces
//!
//! # Key Invariants
//!
//! - **Inheritance & Precedence**: Each category resolves properties along the lookup
//!   chain `local store -> inherited parent store -> Compat-mode fallback` (enforced as SDE under `StrictDfdl10`), while
//!   preserving explicit local overrides and tracking per-binding namespace environments
//!   and source line numbers.
//! - **Cold-Storage Boxing**: Rarely used or type-specific property groups
//!   (`TextNumberExtras`, `BooleanProperties`, `CalendarProperties`, `ColdExtProperties`)
//!   are constructed as stack candidates and boxed into `Option<Box<T>>` only when they
//!   differ from `Default::default()`, keeping `ResolvedProperties` compact in the hot path.
//! - **Cross-Category Expression Validation**: Expressions resolved in other modules
//!   (`length`, `occursCount`, `byteOrder`, `choiceDispatchKey`) are passed into
//!   `calc::compile_calc_and_statements` alongside `in_scope_namespaces` so QName
//!   prefixes and XPath ASTs are validated uniformly.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Statements: Assertions, Discriminators, Variables)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution Rules)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (DFDL Properties Overview)
//! - [DFDL 1.0 Appendix G](https://daffodil.apache.org/docs/dfdl/#_Toc62570274) (Property Precedence and Summary)

extern crate alloc;

/// DFDL §13.9–§13.10 boolean text and binary representation properties.
pub mod boolean;
/// DFDL §17 calculated value properties (`inputValueCalc`, `outputValueCalc`) and §7 statements.
pub mod calc;
/// DFDL §13.11–§13.13 calendar common, text, and binary representation properties.
pub mod calendar;
/// Non-normative `dfdlx:`/`daf:` extensions, `parseUnparsePolicy`, XSD facets, and namespaces.
pub mod extensions;
/// DFDL §11 encoding/byteOrder/bitOrder and §12.1–§12.2 framing, alignment, and delimiters.
pub mod framing;
/// DFDL §14 sequence, §15 choice, and §16 array/occurs property resolution.
pub mod groups;
/// DFDL §12.3 length calculation, `lengthUnits`, and `prefixLengthType` properties.
pub mod length;
/// DFDL §13.15–§13.16 nillable element property resolution and validation.
pub mod nil;
/// DFDL §13.7–§13.8 binary number and floating-point property resolution.
pub mod number_binary;
/// DFDL §13.5–§13.6 common and text-representation number property resolution.
pub mod number_text;
/// DFDL §13.4 string justification, padding, and truncation property resolution.
pub mod string;
/// DFDL §13.2–§13.3 text padding/trimming, escape schemes, and bidirectional text properties.
pub mod text;

use crate::ir::{CalendarProperties, ResolvedProperties, TextNumberExtras};
use dfdl_types::error::DFDLResult;

use super::store::PropertyStore;

// Re-export `is_valid_xs_date_time` for unit tests verifying XSD `xs:dateTime` calendar epoch syntax.
#[cfg(test)]
pub(crate) use calendar::is_valid_xs_date_time;
// Re-export `parse_byte_order` for callers parsing dynamic or static `dfdl:byteOrder` values.
pub use framing::parse_byte_order;

/// Parses an optional raw DFDL property string into `Option<DfdlProp<String>>`.
///
/// Preserves explicit empty strings (`Some("")`) as `Some(DfdlProp::constant(""))`
/// rather than collapsing them to `None` or rejecting them, so callers retain the
/// lossless distinction between `.is_some()` (property explicitly set to empty) and
/// `.is_some_and(|s| !s.is_empty())` (non-empty property). Non-empty strings are parsed
/// through `DfdlProp::parse_str` to detect `{ expr }` DFDL expressions and unescape
/// literal `{{` prefixes.
///
/// # Arguments
///
/// * `raw` - Optional raw property attribute string retrieved from a `PropertyStore`.
///
/// # Returns
///
/// - `Ok(None)` when `raw` is `None`.
/// - `Ok(Some(DfdlProp::Constant("")))` when `raw` is `Some("")`.
/// - `Ok(Some(DfdlProp))` containing either a literal or compiled expression for non-empty `raw`.
///
/// # Errors
///
/// Returns a `DFDLError` (`SchemaDefinition`) if a non-empty `raw` string contains an
/// unterminated `{` brace or invalid XPath expression syntax inside `{ ... }`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[inline]
pub(super) fn parse_optional_prop_str(
    raw: Option<&str>,
) -> DFDLResult<Option<crate::ir::DfdlProp<alloc::string::String>>> {
    // Map present strings: short-circuit `""` to constant, otherwise parse expression/literal syntax.
    raw.map(|s| {
        if s.is_empty() {
            // Preserve explicit empty string as a constant `DfdlProp` without invoking expression parser.
            Ok(crate::ir::DfdlProp::constant(alloc::string::String::new()))
        } else {
            // Parse non-empty string for `{ ... }` DFDL expressions or `{{` escaped literal braces.
            crate::ir::DfdlProp::parse_str(s)
        }
    })
    .transpose()
}

impl PropertyStore {
    /// Compiles this `PropertyStore` into `ResolvedProperties` using default `dfdl_types::limits::ResourceLimits`.
    ///
    /// Convenience wrapper around `to_resolved_properties_with_limits` for schema nodes
    /// and tests that do not specify custom regex/resource bounds.
    ///
    /// # Arguments
    ///
    /// * `parent` - Optional enclosing or default-format `PropertyStore` providing inheritable property fallbacks.
    ///
    /// # Returns
    ///
    /// `Ok(ResolvedProperties)` containing all resolved, typed, and expression-compiled DFDL properties.
    ///
    /// # Errors
    ///
    /// Propagates any `SchemaDefinition` or resource-limit error encountered while resolving
    /// category properties, validating literals, or compiling DFDL expressions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution)
    /// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (DFDL Properties)
    pub fn to_resolved_properties(
        &self,
        parent: Option<&PropertyStore>,
    ) -> DFDLResult<ResolvedProperties> {
        // Delegate to the limit-aware resolver using default `ResourceLimits`.
        self.to_resolved_properties_with_limits(
            parent,
            &dfdl_types::limits::ResourceLimits::default(),
        )
    }

    /// Compiles this `PropertyStore` into `ResolvedProperties` for a schema term with explicit `dfdl_types::limits::ResourceLimits`.
    ///
    /// Executes all spec-aligned category resolvers in dependency order, compiles
    /// expressions and DFDL statements against the term's in-scope namespace bindings,
    /// allocates optional cold-storage property boxes only when non-default values exist,
    /// and records per-binding namespace environments and source line numbers for
    /// diagnostics and QName resolution.
    ///
    /// # Arguments
    ///
    /// * `parent` - Optional enclosing or default-format `PropertyStore` for inheritable property lookup.
    /// * `limits` - Resource bounds enforced during property resolution (e.g. compiled regex size/depth).
    ///
    /// # Returns
    ///
    /// `Ok(ResolvedProperties)` ready for attachment to a schema IR term.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (`SchemaDefinition` or `ResourceLimit`) if any category
    /// resolver rejects an invalid enum/literal/entity, a regex exceeds `limits`, an XPath
    /// expression or QName prefix fails validation, or `try_push` hits allocation bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Precedence)
    /// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (DFDL Properties)
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) through [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    pub fn to_resolved_properties_with_limits(
        &self,
        parent: Option<&PropertyStore>,
        limits: &dfdl_types::limits::ResourceLimits,
    ) -> DFDLResult<ResolvedProperties> {
        // Phase 0: Capture exact set of normative properties defined in scope before any
        // resolution helper applies fallback defaults.
        let defined_properties = crate::properties::defined_properties_from_stores(self, parent);

        // Phase 1: Resolve independent DFDL property categories (§11–§17 + extensions).
        // Framing (§11, §12.1–§12.2) uses `limits` for bounded regex/delimiter compilation.
        let f = framing::resolve_framing(self, parent, limits)?;
        // Text common & escape scheme properties (§13.2–§13.3).
        let t = text::resolve_text_common(self, parent)?;
        // Sequence, choice, and array occurrence properties (§14–§16).
        let g = groups::resolve_groups(self, parent)?;
        // Length calculation and prefix length properties (§12.3).
        let l = length::resolve_length(self, parent)?;
        // Nillable element properties (§13.15–§13.16).
        let n = nil::resolve_nil(self, parent)?;
        // String-specific padding and justification properties (§13.4).
        let s = string::resolve_string(self, parent)?;
        // Pre-parse assertion/discriminator metadata before full expression compilation (§7).
        let meta = calc::resolve_asserts_and_discriminator_meta(self)?;
        // Common and text-representation numeric properties (§13.5–§13.6).
        let nt = number_text::resolve_number_text(self, parent)?;
        // Binary-representation numeric and float properties (§13.7–§13.8).
        let nb = number_binary::resolve_number_binary(self, parent)?;
        // Text and binary boolean properties (§13.9–§13.10).
        let b = boolean::resolve_boolean(self, parent)?;
        // Calendar properties across common, text, and binary representations (§13.11–§13.13).
        let cal = calendar::resolve_calendar(self, parent)?;
        // Vendor extensions, XSD facets, blob/layer flags, and in-scope XML namespaces.
        let ext = extensions::resolve_extensions(self, parent)?;

        // Phase 2: Compile §17 calculated values, §7 statements, and cross-category expressions
        // using the resolved in-scope namespace map for QName prefix validation.
        let (c, choice_dispatch_key_ast) = calc::compile_calc_and_statements(
            self,
            &ext.in_scope_namespaces,
            meta,
            calc::ExternalExprRefs {
                // Prefer compiled `DfdlProp` expression text; fall back to deferred raw expression string.
                length_expr: l
                    .length_prop
                    .as_ref()
                    .and_then(crate::ir::DfdlProp::raw_expr)
                    .or(l.raw_length_expr_unparsed.as_deref()),
                // Same fallback for `occursCount` when expression compilation was deferred in `groups`.
                occurs_count_expr: g
                    .occurs_count_prop
                    .as_ref()
                    .and_then(crate::ir::DfdlProp::raw_expr)
                    .or(g.raw_occurs_count_expr_unparsed.as_deref()),
                // Dynamic `byteOrder` expression (if `byteOrder` is not a static `bigEndian`/`littleEndian`).
                byte_order_expr: f.byte_order_prop.raw_expr(),
                // Optional `choiceDispatchKey` expression compiled into `choice_dispatch_key_ast`.
                choice_dispatch_key: g.choice_dispatch_key.as_deref(),
            },
        )?;

        // Phase 3: Materialize cold-boxed property bundles only when non-default values are present.
        // Build `TextNumberExtras` candidate and box it only if it differs from `Default`.
        let extras_candidate = TextNumberExtras {
            text_number_pattern: nt.text_number_pattern,
            compiled_number_pattern: nt.compiled_number_pattern,
            text_standard_decimal_separator_prop: nt.text_standard_decimal_separator_prop,
            text_standard_decimal_separator_explicit: nt.text_standard_decimal_separator_explicit,
            text_standard_grouping_separator_prop: nt.text_standard_grouping_separator_prop,
            text_standard_grouping_separator_explicit: nt.text_standard_grouping_separator_explicit,
            text_standard_exponent_rep_prop: nt.text_standard_exponent_rep_prop,
            text_number_pad_character: nt.text_number_pad_character,
            text_standard_nan_rep: nt.text_standard_nan_rep,
            text_standard_infinity_rep: nt.text_standard_infinity_rep,
            text_standard_zero_rep: nt.text_standard_zero_rep,
            text_number_rounding_mode: nt.text_number_rounding_mode,
            text_number_rounding_explicit: nt.text_number_rounding_explicit,
            text_number_rounding_increment: nt.text_number_rounding_increment,
            text_zoned_sign_style: nt.text_zoned_sign_style,
        };
        let text_number_extras = if extras_candidate != TextNumberExtras::default() {
            Some(alloc::boxed::Box::new(extras_candidate))
        } else {
            None
        };

        // Build `BooleanProperties` candidate and box it only if non-default.
        let bool_candidate = crate::ir::BooleanProperties {
            text_boolean_true_rep_prop: b.text_boolean_true_rep_prop,
            text_boolean_false_rep_prop: b.text_boolean_false_rep_prop,
            text_boolean_justification: b.text_boolean_justification,
            text_boolean_pad_character: b.text_boolean_pad_character,
            binary_boolean_true_rep: b.binary_boolean_true_rep,
            binary_boolean_false_rep: b.binary_boolean_false_rep,
        };
        let boolean = if bool_candidate != crate::ir::BooleanProperties::default() {
            Some(alloc::boxed::Box::new(bool_candidate))
        } else {
            None
        };

        // Build `CalendarProperties` candidate and box it only if non-default.
        let cal_candidate = CalendarProperties {
            calendar_pattern_prop: cal.calendar_pattern_prop,
            compiled_calendar_pattern: cal.compiled_calendar_pattern,
            calendar_language_prop: cal.calendar_language_prop,
            calendar_time_zone_prop: cal.calendar_time_zone_prop,
            calendar_check_policy: cal.calendar_check_policy,
            calendar_first_day_of_week: cal.calendar_first_day_of_week,
            text_calendar_justification: cal.text_calendar_justification,
            text_calendar_pad_character: cal.text_calendar_pad_character,
            binary_calendar_rep: cal.binary_calendar_rep,
            binary_calendar_epoch: cal.binary_calendar_epoch,
            calendar_days_in_first_week: cal.calendar_days_in_first_week,
            calendar_century_start: cal.calendar_century_start,
            calendar_observe_dst: cal.calendar_observe_dst,
            calendar_pattern_kind_explicit: cal.calendar_pattern_kind_explicit,
        };
        let calendar = if cal_candidate != CalendarProperties::default() {
            Some(alloc::boxed::Box::new(cal_candidate))
        } else {
            None
        };

        // Phase 4: Align `setVariable` and `newVariableInstance` schema source line numbers
        // to the compiled statement vectors; omit the vector entirely if all entries are `None`.
        let set_variable_lines: alloc::vec::Vec<Option<usize>> =
            if c.set_variables_compiled.is_empty() {
                // Fast path: no `setVariable` statements means no line table is needed.
                alloc::vec::Vec::new()
            } else {
                let raw_lines = &self.meta().set_variable_lines;
                // Zip each compiled statement index with its optional source line in `PropertyStoreMeta`.
                let lines: alloc::vec::Vec<Option<usize>> = (0..c.set_variables_compiled.len())
                    .map(|idx| raw_lines.get(idx).copied().flatten())
                    .collect();
                // Only retain the per-statement line vector when at least one line number is known.
                if lines.iter().any(Option::is_some) {
                    lines
                } else {
                    alloc::vec::Vec::new()
                }
            };
        let new_variable_instance_lines: alloc::vec::Vec<Option<usize>> =
            if c.new_variable_instances_compiled.is_empty() {
                // Fast path: no `newVariableInstance` statements means no line table is needed.
                alloc::vec::Vec::new()
            } else {
                let raw_lines = &self.meta().new_variable_instance_lines;
                // Preserve 1-to-1 index correspondence with `c.new_variable_instances_compiled`.
                let lines: alloc::vec::Vec<Option<usize>> =
                    (0..c.new_variable_instances_compiled.len())
                        .map(|idx| raw_lines.get(idx).copied().flatten())
                        .collect();
                // Same sparsity rule: drop an all-`None` line vector to keep `ColdExtProperties` default-comparable.
                if lines.iter().any(Option::is_some) {
                    lines
                } else {
                    alloc::vec::Vec::new()
                }
            };

        // Phase 5: Collect per-binding namespace environments (when distinct from the term's
        // in-scope namespaces) and source line numbers for diagnostics and QName resolution.
        let mut binding_ns_envs: alloc::vec::Vec<(
            dfdl_core::expr::PropertyKeyName,
            alloc::vec::Vec<(alloc::string::String, alloc::string::String)>,
        )> = alloc::vec::Vec::new();
        let mut binding_source_lines: alloc::vec::Vec<(dfdl_core::expr::PropertyKeyName, u32)> =
            alloc::vec::Vec::new();

        // First scan local bindings on `self` (highest precedence).
        for binding in self.bindings() {
            if binding.ns_env != super::keys::NsEnvId::INHERITED {
                let ns = self.binding_namespaces_by_id(binding.ns_env);
                // Store only non-empty namespace maps that differ from the term-wide `in_scope_namespaces`.
                if !ns.is_empty() && ns != ext.in_scope_namespaces.as_slice() {
                    // Use bounded `try_push` to guard against unbounded schema allocation.
                    dfdl_core::util::try_push(
                        &mut binding_ns_envs,
                        (binding.key.clone(), ns.to_vec()),
                    )?;
                }
            }
            if let Some(line) = binding.source_line {
                // Record the local binding's XML source line for schema diagnostics.
                dfdl_core::util::try_push(&mut binding_source_lines, (binding.key.clone(), line))?;
            }
        }
        // Then inherit namespace environments and source lines from `parent` for all keys
        // resolved from `parent` (not overridden locally on `self`).
        if let Some(parent_store) = parent {
            for binding in parent_store.bindings() {
                if self.get_property(&binding.key).is_some() {
                    continue;
                }
                if binding.ns_env != super::keys::NsEnvId::INHERITED {
                    let ns = parent_store.binding_namespaces_by_id(binding.ns_env);
                    // Avoid duplicating entries already recorded for the same key.
                    if !ns.is_empty()
                        && ns != ext.in_scope_namespaces.as_slice()
                        && !binding_ns_envs.iter().any(|(k, _)| k == &binding.key)
                    {
                        // Propagate the parent's distinct namespace map to this term via `try_push`.
                        dfdl_core::util::try_push(
                            &mut binding_ns_envs,
                            (binding.key.clone(), ns.to_vec()),
                        )?;
                    }
                }
                if let Some(line) = binding.source_line {
                    // Preserve first-seen source line per property key.
                    if !binding_source_lines.iter().any(|(k, _)| k == &binding.key) {
                        // Record the inherited binding's source line via `try_push`.
                        dfdl_core::util::try_push(
                            &mut binding_source_lines,
                            (binding.key.clone(), line),
                        )?;
                    }
                }
            }
        }

        // Phase 6: Construct `ColdExtProperties` and box it only when at least one field is non-default.
        // This gathers rarely accessed fields across `nb`, `ext`, `g`, `t`, `f`, `l`, and `n`.
        let ext_candidate = crate::ir::ColdExtProperties {
            binary_packed_sign_codes: nb.binary_packed_sign_codes,
            layer: ext.layer,
            hidden_group_ref: g.hidden_group_ref,
            escape_scheme_ref: t.escape_scheme_ref,
            text_bidi: t.text_bidi,
            rep_type: ext.rep_type,
            rep_simple_type: ext.rep_simple_type,
            fill_byte_raw: f.fill_byte_raw,
            length_pattern: l.length_pattern,
            length_pattern_regex: l.length_pattern_regex,
            output_new_line_prop: f.output_new_line_prop,
            is_blob: ext.is_blob,
            is_floating: g.floating,
            set_variable_lines,
            new_variable_instance_lines,
            use_nil_for_default: n.use_nil_for_default,
            occurs_stop_value: g.occurs_stop_value,
            utf16_width: f.utf16_width,
            binary_float_rep: nb.binary_float_rep,
            binary_float_rep_prop: nb.binary_float_rep_prop,
            binary_number_check_policy: nb.binary_number_check_policy,
            // Element XSD `fixed` value is attached later by schema element compilation, not `PropertyStore`.
            fixed_value: None,
            alignment_is_implicit: f.alignment_is_implicit,
            implicit_alignment_bits: f.implicit_alignment_bits,
            binding_ns_envs,
            binding_source_lines,
        };
        let cold_ext = if ext_candidate != crate::ir::ColdExtProperties::default() {
            Some(alloc::boxed::Box::new(ext_candidate))
        } else {
            None
        };

        // Phase 7: Assemble the final `ResolvedProperties` IR from all category outputs.
        // Large optional sub-structs (`prefix_length_type`, `escape_scheme`, compiled ASTs/regexes)
        // are individually boxed so the inline footprint of `ResolvedProperties` stays small.
        Ok(ResolvedProperties {
            // §11 Content & Framing Common
            byte_order: f.byte_order,
            byte_order_prop: f.byte_order_prop,
            bit_order: f.bit_order,
            encoding: f.encoding,
            encoding_prop: f.encoding_prop,
            encoding_char_bits: f.encoding_char_bits,
            encoding_unit_bits: f.encoding_unit_bits,
            encoding_error_policy_error: f.encoding_error_policy_error,
            encoding_error_policy_defined: f.encoding_error_policy_defined,
            ignore_case: f.ignore_case,
            // §12.1–§12.2 Framing & Delimiters
            alignment: f.alignment,
            alignment_units: f.alignment_units,
            alignment_kind: f.alignment_kind,
            leading_skip: f.leading_skip,
            trailing_skip: f.trailing_skip,
            fill_byte: f.fill_byte,
            fill_byte_defined: f.fill_byte_defined,
            initiator_prop: f.initiator_prop,
            terminator_prop: f.terminator_prop,
            document_final_terminator_can_be_missing: f.document_final_terminator_can_be_missing,
            empty_value_delimiter_policy: f.empty_value_delimiter_policy,
            empty_element_parse_policy: f.empty_element_parse_policy,
            // §12.3 Length Properties
            length_kind: l.length_kind,
            length: l.length,
            length_prop: l.length_prop,
            length_units: l.length_units,
            // Box `prefix_length_type` only when `lengthKind="prefixed"` specifies a type QName.
            prefix_length_type: l.prefix_length_type.map(alloc::boxed::Box::new),
            prefix_includes_prefix_length: l.prefix_includes_prefix_length,
            // §13.1 Properties Common to All Simple Types
            representation: f.representation,
            // §13.2 Text Common & §13.2.1 EscapeScheme
            text_pad_kind: t.text_pad_kind,
            text_trim_kind: t.text_trim_kind,
            text_output_min_length: t.text_output_min_length,
            // Box resolved `EscapeScheme` only when an `escapeSchemeRef` is active on this term.
            escape_scheme: t.escape_scheme.map(alloc::boxed::Box::new),
            // §13.4 Properties Specific to String
            text_string_justification: s.text_string_justification,
            text_pad_char: s.text_pad_char,
            truncate_specified_length_string: s.truncate_specified_length_string,
            // §13.5 Properties Specific to Number with Text or Binary Representation
            decimal_signed: nt.decimal_signed,
            // §13.6 Properties Specific to Number with Text Representation
            text_number_rep: nt.text_number_rep,
            text_number_check_policy: nt.text_number_check_policy,
            text_number_justification: nt.text_number_justification,
            text_standard_base: nt.text_standard_base,
            text_number_extras,
            // §13.7 Properties Specific to Number with Binary Representation
            binary_number_rep: nb.binary_number_rep,
            binary_decimal_virtual_point: nb.binary_decimal_virtual_point,
            // §13.9–§13.10 Properties Specific to Boolean Representation
            boolean,
            // §13.11–§13.13 Properties Specific to Calendar Representation
            calendar,
            // §13.15–§13.16 Properties for Nillable Elements
            nil_kind: n.nil_kind,
            nil_value_prop: n.nil_value_prop,
            nil_value_delimiter_policy: n.nil_value_delimiter_policy,
            // §14 Sequence Groups
            sequence_kind: g.sequence_kind,
            separator_prop: g.separator_prop,
            separator_position: g.separator_position,
            separator_suppression_policy: g.separator_suppression_policy,
            initiated_content: g.initiated_content,
            is_hidden: g.is_hidden,
            // §15 Choice Groups
            choice_length_kind: g.choice_length_kind,
            choice_length: g.choice_length,
            choice_dispatch_key: g.choice_dispatch_key,
            // Box compiled XPath AST for `choiceDispatchKey` when present.
            choice_dispatch_key_ast: choice_dispatch_key_ast.map(alloc::boxed::Box::new),
            choice_branch_key: g.choice_branch_key,
            choice_branch_key_ranges: g.choice_branch_key_ranges,
            // §16 Arrays and Optional Elements
            occurs_count_kind: g.occurs_count_kind,
            occurs_count_prop: g.occurs_count_prop,
            // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
            input_value_calc_prop: c.input_value_calc_prop,
            output_value_calc_prop: c.output_value_calc_prop,
            asserts: c.asserts,
            discriminator: c.discriminator,
            // Box compiled discriminator expression AST or regex pattern according to `testKind`.
            discriminator_ast: c.discriminator_ast.map(alloc::boxed::Box::new),
            discriminator_regex: c.discriminator_regex.map(alloc::boxed::Box::new),
            discriminator_test_kind: c.discriminator_test_kind,
            discriminator_message: c.discriminator_message,
            set_variables_compiled: c.set_variables_compiled,
            new_variable_instances_compiled: c.new_variable_instances_compiled,
            // Extensions & XSD Facets
            parse_unparse_policy: ext.parse_unparse_policy,
            facets: ext.facets,
            // Attach boxed cold extension/diagnostic properties only when non-default.
            ext: cold_ext,
            in_scope_namespaces: ext.in_scope_namespaces,
            string_as_xml: ext.string_as_xml,
            defined_properties,
        })
    }
}
