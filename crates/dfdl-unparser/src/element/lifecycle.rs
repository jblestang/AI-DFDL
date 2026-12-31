//! Element unparsing lifecycle methods on [`UnparserEngine`].
//!
//! Extracted from `lib.rs` to separate crate-root orchestration and public API from
//! element framing, IVC/OVC, nil/empty/default, coercion, and arena-slice fast paths.

extern crate alloc;
use alloc::string::String;

use crate::element::validate_unparse_value_sir;
use crate::{stack_ns_for, write_fill_padding, ActiveDelimiter, UnparserEngine};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::infoset::InfosetNodeRef;
use dfdl_sir::semantic::{ExprOrigin, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{
    AlignmentKind, EmptyValueDelimiterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind,
    LengthUnits, NilValueDelimiterPolicy, NodeId, ParseUnparsePolicy, Representation, TextPadKind,
};

/// Bundled escape-property descriptor for [`UnparserEngine::check_escape_delim_conflict`].
struct EscapeDelimConflictCheck<'a> {
    prop_raw: Option<&'a str>,
    precompiled_ast: Option<&'a dfdl_core::expr::ExprAst>,
    prop_key: &'static str,
    allow_empty: bool,
}

impl<'a> UnparserEngine<'a> {
    /// Unparses a non-array element occurrence (or root element) with `occurs_index = None`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element declaration in `self.core.schema`.
    /// * `elem` - Infoset element to serialize.
    ///
    /// # Errors
    ///
    /// Propagates any schema definition, unparse, framing, or encoding error from
    /// `unparse_element_with_index`.
    pub(crate) fn unparse_element(
        &mut self,
        term_id: NodeId,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        self.unparse_element_with_index(term_id, elem, None)
    }

    /// Unparses a single element occurrence with an optional 1-based `occurs_index`,
    /// saving and restoring `current_namespaces`, `current_term_id`, and `dynamic_overrides`.
    ///
    /// Isolating these per-term fields prevents dynamic `dfdl:encoding`/`dfdl:byteOrder`
    /// overrides or nested namespace tables from leaking into sibling occurrences.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence to serialize.
    /// * `occurs_index` - `Some(1..=N)` when inside an array (`dfdl:occursIndex()`), or `None` for scalars.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the element's framing, delimiters, content, and post-element variable
    /// statements have completed.
    ///
    /// # Errors
    ///
    /// Propagates errors from `unparse_element_with_index_internal` while always restoring
    /// the enclosing scope's namespaces, term ID, and dynamic property overrides.
    pub(crate) fn unparse_element_with_index(
        &mut self,
        term_id: NodeId,
        elem: InfosetNodeRef<'_>,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        // Snapshot outer element context before entering child/occurrence scope.
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.core.current_term_id;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_element_with_index_internal(term_id, elem, occurs_index);
        // Restore enclosing term state even if unparsing fails or suspends.
        self.dynamic_overrides = prev_overrides;
        self.core.current_term_id = prev_term_id;
        self.current_namespaces = prev_ns;
        res
    }

    /// Core per-element unparse driver executed inside `unparse_element_with_index`.
    ///
    /// Orchestrates the full DFDL element lifecycle:
    /// 1. Validates `dfdlx:parseUnparsePolicy` (rejecting `parseOnly` elements).
    /// 2. Scopes `dfdl:newVariableInstance` per occurrence before pushing `path_stack` (§7.7).
    /// 3. Pushes `(local_name, ns, occurs_index)` onto `path_stack` and records `unparsed_start_bits`.
    /// 4. Short-circuits `dfdl:inputValueCalc` elements via `unparse_ivc_element` (no physical bits).
    /// 5. Evaluates dynamic `byteOrder`/`encoding`, pushes active terminators, and checks escape conflicts.
    /// 6. Applies left framing (`leadingSkip`, `alignment`, `bitOrder`) and validates nil/simple-child invariants.
    /// 7. Evaluates `dfdl:outputValueCalc` if present and determines `is_nil` and `is_empty_rep`.
    /// 8. Emits `initiator` per `nilValueDelimiterPolicy` / `emptyValueDelimiterPolicy`, updates
    ///    `unparsed_start_bits` to content start, and serializes OVC / nil / value / empty-or-default payload.
    /// 9. Emits `terminator` and `trailingSkip` via `apply_right_framing`, then runs post-element `dfdl:setVariable`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence being serialized.
    /// * `occurs_index` - Optional 1-based array occurrence index for path tracking.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for missing schema nodes, `parseOnly`
    /// elements, or invalid dynamic properties; returns `DFDLErrorKind::Unparse` for
    /// non-nillable nil attributes, simple elements with children, or payload/framing failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Nil and empty/default unparsing)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilValueDelimiterPolicy`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` and `outputValueCalc`)
    pub(crate) fn unparse_element_with_index_internal(
        &mut self,
        term_id: NodeId,
        elem: InfosetNodeRef<'_>,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let term = self.core.schema.semantic_term(term_id).ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.core.current_term_id = Some(term_id);

        // Update active namespace bindings only when this element defines a non-empty table.
        let term_ns = self.core.schema.term_namespaces(term_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }

        // Reject elements marked `dfdlx:parseUnparsePolicy="parseOnly"`.
        if term.framing.parse_unparse_policy == ParseUnparsePolicy::ParseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot unparse element '{}' without unparse support (dfdlx:parseUnparsePolicy is 'parseOnly')",
                term.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }

        // Scope dfdl:newVariableInstance per occurrence before path_stack.push so NVI
        // default expressions observe the enclosing parent element context (§7.7).
        // Suppressed when emitting synthetic `stopValue` array terminators.
        let has_nvi = !self.control.suppress_stop_value_side_effects
            && term.stmt_flags.has_new_variable_instances();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        // Push path frame only when the schema evaluates unparse-time expressions/statements.
        let pushed_path = self.core.schema.capabilities().needs_unparse_path();
        if pushed_path {
            self.path_stack.push((
                term.name.local_name.as_str(),
                stack_ns_for(term, elem),
                occurs_index,
            ));
        }
        // Only allocate/format path keys when the compiled schema contains `contentLength`/`valueLength` calls.
        let start_path_key = if self.core.schema.needs_unparsed_start_bits() {
            let key = self.try_current_infoset_path_key()?;
            self.unparsed_start_bits.insert(
                key.clone(),
                self.writer
                    .position()
                    .0
                    .saturating_add(self.control.start_bit_base_offset),
            );
            key
        } else {
            String::new()
        };
        #[cfg(feature = "std")]
        if self.debug_trace {
            let _curr_pos = self.writer.position().0;
            std::eprintln!(
                "[UNP_START] elem={}, is_hidden={}, bit_pos={}",
                term.name.local_name,
                elem.is_hidden(),
                _curr_pos
            );
        }
        let saved_delims_len = self.active_delimiters.len();
        let has_ivc = self.has_ivc(term);
        let has_ovc = self.has_ovc(term);
        // Resolve `nilValueDelimiterPolicy` from compiled `NilPlan` (defaults to `None`).
        let nil_delim_policy = term
            .nil_plan(self.core.schema)
            .map_or(NilValueDelimiterPolicy::None, |n| {
                n.nil_value_delimiter_policy
            });

        // Execute element body in an inner closure so `active_delimiters`, `path_stack`,
        // and NVI instances are always cleaned up on early return or error.
        let res = (|| {
            // `dfdl:inputValueCalc` elements emit no physical framing or content.
            if has_ivc {
                return self.unparse_ivc_element(term, elem);
            }
            // Evaluate dynamic encoding/byteOrder, push terminators, and check escape conflicts.
            self.prepare_element_framing_and_delims(term, elem)?;

            let framing = &term.framing;
            let saved_elem_bit_order = self.writer.bit_order();
            // Pre-align bitOrder if already byte-aligned; otherwise `apply_left_framing` pads first.
            if framing.bit_order != saved_elem_bit_order
                && self.writer.position().0.checked_rem(8) == Some(0)
            {
                self.writer.set_bit_order(framing.bit_order);
            }
            self.apply_left_framing(framing, term)?;

            // Enforce infoset structural invariants: non-nillable cannot carry nil; simple cannot have children.
            if term.is_element() {
                if elem.nil_attribute().is_some() && !term.is_nillable() {
                    let msg = alloc::format!(
                        "Unparse Error: Element '{}' defines nil property but is not nillable",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::NilMismatch,
                        &msg,
                    ));
                }
                if term.simple_type().is_some() && elem.has_children() {
                    let msg = alloc::format!(
                        "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::MissingInfosetElement,
                        &msg,
                    ));
                }
            }

            // Resolve OVC before deciding nil/empty delimiter policies so OVC string emptiness is known.
            let ovc_resolved = self.resolve_element_ovc(term, elem)?;
            // OVC elements are never treated as nil; otherwise check `Nil` state or `xsi:nil="true"`.
            let is_nil =
                ovc_resolved.is_none() && (elem.is_nil() || elem.nil_attribute() == Some(true));
            let is_empty_rep = !is_nil
                && self.is_empty_element_content_unparse(term, elem, ovc_resolved.as_ref())?;
            // Gate `initiator` emission on `nilValueDelimiterPolicy` (when nil) or
            // `emptyValueDelimiterPolicy` (when empty simple representation); normal values always emit.
            let emit_initiator = if is_nil {
                matches!(
                    nil_delim_policy,
                    NilValueDelimiterPolicy::Initiator | NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    framing.empty_value_delimiter_policy,
                    EmptyValueDelimiterPolicy::Initiator | EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            if emit_initiator {
                self.emit_term_delimiter(term, "initiator", framing.initiator)?;
            }
            // Update start-bit anchor past initiator so `contentLength` / `valueLength` start at content.
            if self.core.schema.needs_unparsed_start_bits() {
                self.unparsed_start_bits.insert(
                    start_path_key,
                    self.writer
                        .position()
                        .0
                        .saturating_add(self.control.start_bit_base_offset),
                );
            }

            // Dispatch content serialization according to OVC / nil / element state.
            if let Some((val, is_measurement_placeholder)) = ovc_resolved {
                self.unparse_ovc_element_content(term, elem, val, is_measurement_placeholder)?;
            } else if is_nil {
                self.unparse_nilled_element_content(term, elem)?;
            } else if self.try_unparse_arena_borrowed_slice(term, elem)? {
                // Zero-alloc borrowed `xs:string` / `xs:hexBinary` fast path completed.
            } else if let Some(val_cow) = elem.value_cow()? {
                self.unparse_valued_element_content(term, elem, val_cow.as_ref())?;
            } else if elem.is_no_value() || elem.is_absent() {
                // Missing/absent value: prefer XSD default/fixed before empty fallback.
                self.unparse_empty_or_default_element_content(term, elem, false)?;
            } else if elem.is_empty_state() {
                // Explicit empty element: prefer empty string/hexBinary before default.
                self.unparse_empty_or_default_element_content(term, elem, true)?;
            }

            // Gate `terminator` emission symmetrically with `emit_initiator` per delimiter policy.
            let emit_terminator = if is_nil {
                matches!(
                    nil_delim_policy,
                    NilValueDelimiterPolicy::Terminator | NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    framing.empty_value_delimiter_policy,
                    EmptyValueDelimiterPolicy::Terminator | EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            self.apply_right_framing(framing, term, emit_terminator, saved_elem_bit_order)?;

            // Non-OVC elements execute `dfdl:setVariable` statements after unparsing their content
            // (OVC elements execute `setVariable` right after OVC resolution inside `unparse_ovc_element_content`).
            if !has_ovc
                && !self.control.suppress_stop_value_side_effects
                && term.stmt_flags.has_set_variables()
            {
                self.execute_set_variables(term)?;
            }
            Ok(())
        })();

        #[cfg(feature = "std")]
        if self.debug_trace {
            std::eprintln!(
                "[UNP_END] elem={}, bit_pos={}",
                term.name.local_name,
                self.writer.position().0
            );
        }
        // Unwind delimiter stack, element path frame, and occurrence-scoped NVI in reverse entry order.
        self.active_delimiters.truncate(saved_delims_len);
        if pushed_path {
            self.path_stack.pop();
        }
        if has_nvi {
            self.pop_new_variable_instances(term);
        }
        res
    }

    /// Handles an element carrying `dfdl:inputValueCalc` during unparse (§17.1).
    ///
    /// Per DFDL §17.1, `inputValueCalc` elements have no physical representation on the wire
    /// (zero bits emitted, no framing or delimiters). Still validates nillability, absence of
    /// child elements on simple types, and simple value domain constraints when a value is
    /// present in the infoset, and executes any `dfdl:setVariable` annotations unless suppressed.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` declaring `dfdl:inputValueCalc`.
    /// * `elem` - Infoset element node (if present in the infoset).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a non-nillable element has a nil state/attribute,
    /// if a simple element carries child elements, or if simple-value validation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` on unparse)
    fn unparse_ivc_element(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let elem_name = elem.name().unwrap_or(&term.name);
        if term.is_element() {
            // Even without physical output, non-nillable elements cannot carry `nil` in the infoset.
            if (elem.is_nil() || elem.nil_attribute().is_some()) && !term.is_nillable() {
                let msg = alloc::format!(
                    "Unparse Error: Element '{}' defines nil property but is not nillable",
                    term.name.local_name
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::NilMismatch,
                    &msg,
                ));
            }
            if let Some(ref st) = term.simple_type() {
                // Simple IVC elements cannot contain nested infoset child elements.
                if elem.has_children() {
                    let msg = alloc::format!(
                        "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::MissingInfosetElement,
                        &msg,
                    ));
                }
                // Validate non-nil simple value (or implicit empty/default value) even though no bits are written.
                if !elem.is_nil() && elem.nil_attribute() != Some(true) {
                    let ivc_val_opt = if let Some(val_cow) = elem.value_cow()? {
                        Some(val_cow.into_owned())
                    } else if elem.is_empty_state() || elem.is_no_value() || elem.is_absent() {
                        match st {
                            dfdl_core::infoset::DfdlSimpleType::String => {
                                Some(DfdlValue::String(alloc::string::String::new()))
                            }
                            dfdl_core::infoset::DfdlSimpleType::HexBinary => {
                                Some(DfdlValue::HexBinary(alloc::vec![]))
                            }
                            _ => term.effective_default_value().cloned(),
                        }
                    } else {
                        None
                    };
                    if let Some(ref val) = ivc_val_opt {
                        // Share coercion and domain validation with the normal simple-element path (`R2-M01`).
                        self.coerce_and_validate_unparse_scalar(
                            term,
                            &elem_name.local_name,
                            st,
                            val,
                        )?;
                    }
                }
            }
        }
        // Execute `dfdl:setVariable` annotations attached to the IVC element unless suppressed.
        if !self.control.suppress_stop_value_side_effects && term.stmt_flags.has_set_variables() {
            self.execute_set_variables(term)?;
        }
        Ok(())
    }

    /// Evaluates dynamic `byteOrder`/`encoding`, validates complex variable-width character
    /// length restrictions, pushes the element's terminator onto `active_delimiters`, and checks
    /// delimited `xs:string` escape-character conflicts before emitting left framing.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` being prepared for unparsing.
    /// * `_elem` - Infoset element occurrence (reserved for symmetry/diagnostics).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when a complex element uses `Explicit` or
    /// `Prefixed` length in `Characters` units with a variable-width encoding (e.g., UTF-8),
    /// or when an escape character conflicts with an active delimiter (§13.2.1).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Complex elements and `lengthUnits="characters"`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes and delimiter conflicts)
    fn prepare_element_framing_and_delims(
        &mut self,
        term: &SemanticTerm,
        _elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        // Binary numeric/boolean/calendar elements read `dfdl:byteOrder`; `HexBinary`/`String` do not
        // unless they use unsignaled UTF or inherit byte order via a prefixed length.
        let reads_byte_order = term.framing.representation == Representation::Binary
            && term.simple_type().is_some_and(|st| {
                !matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::HexBinary
                        | dfdl_core::infoset::DfdlSimpleType::String
                )
            });
        self.evaluate_unparse_dynamic_bo_enc(term, reads_byte_order)?;

        let is_complex = term.complex_child_id().is_some();
        // Complex elements with `Explicit` or `Prefixed` `lengthUnits="characters"` under
        // variable-width encodings (UTF-8, UTF-16 variable) are handled via scratch-buffer
        // character counting in `unparse_complex_element_content_inner` (GFD.240 §12.3.3/§12.3.4).

        // Complex and OVC elements may defer dynamic terminator evaluation until after content
        // when forward-referencing child/sibling values.
        let allow_defer = is_complex || self.has_ovc(term);
        self.push_term_active_delimiters("terminator", term.framing.terminator, term, allow_defer)?;

        // For delimited strings with `escapeKind="escapeCharacter"`, verify neither `escapeCharacter`
        // nor `escapeEscapeCharacter` begins any active enclosing terminator/separator.
        let is_simple_string =
            term.simple_type() == Some(dfdl_core::infoset::DfdlSimpleType::String);
        if is_simple_string
            && term.framing.length_kind == LengthKind::Delimited
            && !self.active_delimiters.is_empty()
        {
            if let Some(scheme) = term.escape_scheme(self.core.schema) {
                if scheme.escape_kind == EscapeKind::EscapeCharacter {
                    self.check_escape_delim_conflict(
                        EscapeDelimConflictCheck {
                            prop_raw: scheme.escape_character.as_deref(),
                            precompiled_ast: scheme.escape_character_ast.as_deref(),
                            prop_key: "escapeCharacter",
                            allow_empty: false,
                        },
                        term,
                    )?;
                    self.check_escape_delim_conflict(
                        EscapeDelimConflictCheck {
                            prop_raw: scheme.escape_escape_character.as_deref(),
                            precompiled_ast: scheme.escape_escape_character_ast.as_deref(),
                            prop_key: "escapeEscapeCharacter",
                            allow_empty: true,
                        },
                        term,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Checks that an `escapeCharacter` or `escapeEscapeCharacter` does not match the leading
    /// character of any active enclosing `dfdl:terminator` or `dfdl:separator`.
    ///
    /// # Arguments
    ///
    /// * `prop_raw` - Raw DFDL property string (literal or `{expr}`), or `None` if unset.
    /// * `precompiled_ast` - Optional precompiled expression AST for `prop_raw`.
    /// * `prop_key` - Property name (`"escapeCharacter"` or `"escapeEscapeCharacter"`).
    /// * `allow_empty` - `true` for `escapeEscapeCharacter` (may resolve to empty string).
    /// * `term` - Active element `SemanticTerm` used to resolve encoding.
    ///
    /// # Errors
    ///
    /// Emits `DFDLErrorKind::Unparse` if either the escape property or conflicting delimiter is
    /// dynamic (expression-evaluated), or `DFDLErrorKind::SchemaDefinition` if both are static.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape scheme delimiter conflict rules)
    fn check_escape_delim_conflict(
        &mut self,
        check: EscapeDelimConflictCheck<'_>,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let EscapeDelimConflictCheck {
            prop_raw,
            precompiled_ast,
            prop_key,
            allow_empty,
        } = check;
        let Some(raw) = prop_raw else {
            return Ok(());
        };
        let ch_str = self.eval_escape_char_prop(raw, precompiled_ast, prop_key, allow_empty)?;
        let eff_enc = self.eff_encoding(term);
        if let Some(ch) = ch_str.chars().next() {
            // Treat promoted constant-folded escape expressions as dynamic so runtime conflict
            // error classification (`Unparse` vs static `SchemaDefinition`) stays exact (Lot S1).
            let is_dyn = dfdl_core::expr::is_expression(raw)
                || dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(prop_key).is_some_and(
                    |k| {
                        self.core
                            .schema
                            .term_expr_ast(term.id, ExprOrigin::DynamicProperty(k))
                            .is_some()
                    },
                );
            for entry in &self.active_delimiters {
                let (delim, ic, delim_is_dynamic) = match entry {
                    ActiveDelimiter::Resolved {
                        text,
                        ignore_case,
                        is_dynamic,
                    } => (text.as_str(), *ignore_case, *is_dynamic),
                    ActiveDelimiter::Deferred { prop_name } => {
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Deferred dynamic dfdl:{} must resolve before checking escape-character conflict",
                                prop_name
                            ),
                        )
                        .into_suspension_retryable());
                    }
                };
                if dfdl_kernel::shared::delimiters::try_delim_starts_with_char(
                    delim, ch, ic, &eff_enc,
                )? {
                    // Dynamic conflicts are runtime Unparse Errors; purely static conflicts are SDEs.
                    let err_kind = if delim_is_dynamic || is_dyn {
                        DFDLErrorKind::Unparse
                    } else {
                        DFDLErrorKind::SchemaDefinition
                    };
                    let pfx = if err_kind == DFDLErrorKind::Unparse {
                        "Unparse Error"
                    } else {
                        "Schema Definition Error"
                    };
                    let msg = alloc::format!(
                        "{}: dfdl:terminator and dfdl:separator may not begin with the dfdl:{} '{}'",
                        pfx, prop_key, ch_str
                    );
                    return Err(DFDLError::from_class(
                        dfdl_core::ErrorClass::default_for(err_kind),
                        &msg,
                    ));
                }
            }
        }
        Ok(())
    }

    /// Evaluates `dfdl:outputValueCalc` for `term` if present, coercing and validating the result
    /// against `term`'s simple type.
    ///
    /// During `measuring_length = true` (e.g., `dfdl:contentLength` on an enclosing complex type),
    /// if evaluating a forward-referencing OVC expression fails and `term` has a value-independent
    /// fixed bit width (`has_value_independent_bit_width`), returns a default primitive placeholder
    /// flagged with `is_measurement_placeholder = true` so measurement succeeds without polluting
    /// `ovc_values` or running `setVariable`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` possibly declaring `dfdl:outputValueCalc`.
    /// * `elem` - Infoset element occurrence used for error context.
    ///
    /// # Returns
    ///
    /// - `Ok(None)` if `term` does not declare OVC (or lacks an OVC expression).
    /// - `Ok(Some((val, is_measurement_placeholder)))` with the coerced OVC value and placeholder flag.
    ///
    /// # Errors
    ///
    /// Propagates `SchemaDefinition` errors verbatim, or wraps expression/coercion/value-validation
    /// errors as `DFDLErrorKind::Unparse` (preserving suspension markers when applicable).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    fn resolve_element_ovc(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<Option<(DfdlValue, bool)>> {
        if !self.has_ovc(term) {
            return Ok(None);
        }
        let elem_name = elem.name().unwrap_or(&term.name);
        let mut is_measurement_placeholder = false;
        let eval_res =
            match self.resolve_and_eval_term_expr_opt(term.id, ExprOrigin::OutputValueCalc) {
                Ok(Some(v)) => Ok(v),
                Ok(None) => return Ok(None),
                Err(e) => Err(e),
            };
        let raw_val = match eval_res {
            Ok(v) => v,
            Err(err) => {
                let eff_enc = self.eff_encoding(term);
                // Allow fixed-width OVC placeholders during scratch length measurement.
                if self.control.measuring_length
                    && self.has_value_independent_bit_width(term, &eff_enc)
                {
                    is_measurement_placeholder = true;
                    // Synthesize a zero/empty typed dummy value matching the term's kind;
                    // its exact value does not affect bit width because `has_value_independent_bit_width` holds.
                    match &term.kind {
                        SemanticTermKind::SimpleElement { simple_type, .. } => {
                            simple_type.default_primitive_value()
                        }
                        SemanticTermKind::ComplexElement { .. } => DfdlValue::String(String::new()),
                        _ => DfdlValue::Int(0),
                    }
                } else if err.is_fatal()
                    || err.class()
                        == dfdl_core::ErrorClass::Unparse(
                            dfdl_core::UnparseKind::DeadlockedSuspension,
                        )
                {
                    // Preserve fatal errors (`SchemaDefinition`, `ImplementationLimit`, `InternalInvariant`)
                    // and `DeadlockedSuspension` verbatim without downgrading to `Unparse(General)`.
                    return Err(err);
                } else {
                    // Wrap runtime/suspension errors as `DFDLErrorKind::Unparse` while preserving error code.
                    let msg = alloc::format!("Unparse Error: {}", err);
                    return Err(err.with_kind_and_message(DFDLErrorKind::Unparse, msg));
                }
            }
        };
        // Coerce and validate real OVC results against the target simple type.
        let coerced_val = if is_measurement_placeholder {
            raw_val
        } else if let Some(ref st) = term.simple_type() {
            // Coerce evaluated XPath value into the target DFDL simple type (including `positiveInteger` checks).
            let coerced =
                dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                    &raw_val,
                    st,
                    term.is_positive_integer(),
                )
                .map_err(|e| {
                    if e.kind == DFDLErrorKind::SchemaDefinition {
                        e
                    } else {
                        let msg = alloc::format!(
                            "Unparse Error: outputValueCalc on '{}' failed coercion: {}",
                            elem_name.local_name,
                            e
                        );
                        e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
                    }
                })?;
            // Validate numeric bounds / packed BCD / hexBinary length constraints on coerced OVC value.
            validate_unparse_value_sir(
                &coerced,
                st,
                self.core.schema,
                term,
                self.core.schema.max_hex_binary_length_in_bytes(),
            )
            .map_err(|e| {
                let msg_str = e.message.as_str();
                let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
                let msg = alloc::format!(
                    "Unparse Error: element '{}' {}",
                    elem_name.local_name,
                    detail
                );
                e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
            })?;
            coerced
        } else {
            raw_val
        };
        Ok(Some((coerced_val, is_measurement_placeholder)))
    }

    /// Records a resolved `outputValueCalc` value into `ovc_values` (unless it is a scratch
    /// measurement placeholder), runs post-OVC `setVariable` and validation, and serializes
    /// the simple value.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence (for QName diagnostics).
    /// * `val` - Coerced OVC value or measurement placeholder.
    /// * `is_measurement_placeholder` - `true` to skip `ovc_values`, `setVariable`, and validation.
    ///
    /// # Returns
    ///
    /// `Ok(())` once OVC side effects (when non-placeholder) and physical serialization finish.
    ///
    /// # Errors
    ///
    /// Propagates path-key allocation, `setVariable` evaluation, or value serialization errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    fn unparse_ovc_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
        val: DfdlValue,
        is_measurement_placeholder: bool,
    ) -> DFDLResult<()> {
        let elem_name = elem.name().unwrap_or(&term.name);
        if !is_measurement_placeholder {
            // Cache resolved OVC value only when another unparse expression may read an OVC element.
            if self.core.schema.capabilities().has_ovc_readers() {
                let key = self.try_current_infoset_path_key()?;
                self.ovc_values.insert(key, val.clone());
            }
            // Run `dfdl:setVariable` bindings declared to evaluate after OVC resolution.
            if !self.control.suppress_stop_value_side_effects {
                self.execute_set_variables_after_ovc(term)?;
            }
            // Validate facets and `fixed` constraints against the computed OVC value.
            self.validate_unparse_facets_and_fixed(term, &val, elem_name, false)?;
        }
        self.unparse_simple_value_for_term(term, &val, term.simple_type())
    }

    /// Unparses a nilled element (`ElementState::Nil` or `nil_attribute == Some(true)`),
    /// emitting its schema-defined `dfdl:nilValue` (wrapped in a prefix length when
    /// `lengthKind="prefixed"`).
    ///
    /// # Arguments
    ///
    /// * `term` - Nillable element `SemanticTerm`.
    /// * `elem` - Infoset element verified to have neither `ElementState::Value` nor children.
    ///
    /// # Returns
    ///
    /// `Ok(())` after emitting the nil representation (and prefix length if prefixed).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a nilled element carries a value or children, if
    /// `term` is not nillable, or if `dfdl:nilValue` is undefined on `term`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil representation on unparse)
    fn unparse_nilled_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        // Nilled elements are mutually exclusive with scalar values and child elements.
        if elem.has_value() || elem.has_children() {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::NilMismatch,
                "Unparse Error: nilled element cannot have value or child content",
            ));
        }
        // Reject nilled infoset nodes when the schema element does not declare `nillable="true"`.
        if term.is_element() && !term.is_nillable() {
            let msg = alloc::format!(
                "Unparse Error: Element '{}' defines nil property but is not nillable",
                term.name.local_name
            );
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::NilMismatch,
                &msg,
            ));
        }
        if let Some(nil_plan) = term
            .nil_plan(self.core.schema)
            .filter(|n| !matches!(n.spec, dfdl_sir::semantic::CompiledNilSpec::Absent))
        {
            // Prefixed elements measure and prepend the length of the nil payload itself.
            if self.eff_length_kind(term) == LengthKind::Prefixed {
                // Determine whether nil representation is text or binary for `lengthUnits="characters"`.
                let eff_rep = dfdl_kernel::shared::coercion::effective_nil_representation_term(
                    term.simple_type(),
                    term.framing.representation,
                );
                let is_eff_text = eff_rep == Representation::Text;
                self.unparse_with_prefix_length(term, is_eff_text, |sub| {
                    sub.unparse_nil_payload_for_term(term, nil_plan)
                })
            } else {
                self.unparse_nil_payload_for_term(term, nil_plan)
            }
        } else {
            Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::NilMismatch,
                "Element in Nil state but nilValue property is not defined in schema",
            ))
        }
    }

    /// Coerces and validates a simple-element scalar value before unparsing or during IVC checks (`R2-M01`).
    ///
    /// Handles `xs:decimal` scientific-notation expansion, propagates `xs:positiveInteger`
    /// coercion/range errors instead of swallowing them (`AUD-M09`), and formats canonical
    /// `Unparse Error` diagnostics (including signed BCD negativity wording).
    fn coerce_and_validate_unparse_scalar(
        &self,
        term: &SemanticTerm,
        elem_name: &str,
        st: &dfdl_core::infoset::DfdlSimpleType,
        val: &DfdlValue,
    ) -> DFDLResult<DfdlValue> {
        let positive_int = term.is_positive_integer();
        // Coerce to target simple type, expanding scientific notation for `xs:decimal` strings if needed.
        // If coercion fails, preserve the original `val` so `validate_unparse_value_sir` reports the canonical error.
        let coerced_res =
            dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                val,
                st,
                positive_int,
            )
            .or_else(|err| {
                // `xs:decimal` infoset strings may arrive in scientific notation (`1.5E+2`); expand before coercing.
                if *st == dfdl_core::infoset::DfdlSimpleType::Decimal {
                    if let DfdlValue::String(raw) = val {
                        if raw.contains(['e', 'E']) {
                            let expanded =
                                dfdl_kernel::shared::rounding::expand_exponent(raw.trim());
                            return dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                &DfdlValue::String(expanded),
                                st,
                                positive_int,
                            );
                        }
                    }
                }
                Err(err)
            });
        let coerced = match coerced_res {
            Ok(c) => c,
            // Do not swallow `xs:positiveInteger` range/coercion errors (`AUD-M09`).
            Err(err) if positive_int => {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: element '{}' {}",
                        elem_name,
                        err.message.as_str()
                    ),
                ));
            }
            Err(_) => val.clone(),
        };
        // Validate representation-independent domain constraints (e.g., range, BCD sign, hexBinary max length).
        validate_unparse_value_sir(
            &coerced,
            st,
            self.core.schema,
            term,
            self.core.schema.max_hex_binary_length_in_bytes(),
        )
        .map_err(|e| {
            let msg_str = e.message.as_str();
            let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
            // Preserve specialized diagnostic wording for negative signed-BCD values.
            let msg = if e.code == Some(dfdl_core::error::DFDLErrorCode::BcdNegativeValue) {
                alloc::format!(
                    "Unparse Error: Signed {} ({} cannot be negative)",
                    detail,
                    elem_name
                )
            } else {
                alloc::format!("Unparse Error: element '{}' {}", elem_name, detail)
            };
            e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
        })?;
        Ok(coerced)
    }

    /// Attaches schema QName and source location context to an unparse error if not already present.
    fn attach_unparse_schema_context(
        &self,
        term: &SemanticTerm,
        elem_name: &dfdl_core::types::QName,
        e: DFDLError,
    ) -> DFDLError {
        if e.has_schema_context() {
            return e;
        }
        let qname = self.core.schema.format_element_qname(term, elem_name);
        let loc_ctx = self
            .core
            .schema
            .source_name()
            .map_or_else(String::new, |s| alloc::format!(" Location in {}", s));
        let wrapped_msg = alloc::format!(
            "{} (Schema context: {}{})",
            e.message.as_str(),
            qname,
            loc_ctx
        );
        e.wrap_message(wrapped_msg).with_schema_context()
    }

    /// Zero-alloc fast path serializing `ArenaValue::String` / `ArenaValue::HexBinary`
    /// directly from `InfosetArena::bytes_slab()` without allocating a `DfdlValue`.
    ///
    /// Declines (returns `Ok(false)`) when validation is enabled, `raw_stop_bytes_override` is
    /// pending, a deferred SDE exists, `RepType` / `Prefixed` / non-matching representation
    /// applies, or the node is not a matching arena slice value.
    fn try_unparse_arena_borrowed_slice(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<bool> {
        let eff_len_kind = self.eff_length_kind(term);
        if self.core.validation_mode != dfdl_core::kernel::ValidationMode::Off
            || self.raw_stop_bytes_override.is_some()
            || eff_len_kind == LengthKind::Prefixed
            || self.core.schema.check_deferred_sde(term.id, false).is_err()
        {
            return Ok(false);
        }
        let InfosetNodeRef::Arena { arena, id } = elem else {
            return Ok(false);
        };
        if matches!(
            self.core.schema.codec_plan(term.id),
            Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType { .. })
        ) {
            return Ok(false);
        }
        let Some(node) = arena.node(id) else {
            return Ok(false);
        };
        let dfdl_core::infoset::ArenaElementState::Value(av) = node.state else {
            return Ok(false);
        };
        let elem_name = elem.name().unwrap_or(&term.name);
        let slab = arena.bytes_slab();
        match (term.simple_type(), av) {
            (
                Some(dfdl_core::infoset::DfdlSimpleType::String),
                dfdl_core::infoset::ArenaValue::String(span),
            ) => {
                // Skip non-base-10 text numeric string coercion and binary-encoded string fallbacks.
                let tf_opt = term.text_format(self.core.schema);
                let text_base = tf_opt.map_or(10, |t| t.text_standard_base);
                let is_plan_text = self
                    .core
                    .schema
                    .codec_plan(term.id)
                    .is_none_or(|p| p.effective_representation() == Representation::Text);
                if !is_plan_text || text_base != 10 {
                    return Ok(false);
                }
                let start = span.offset as usize;
                let Some(end) = start.checked_add(span.len as usize) else {
                    return Ok(false);
                };
                let Some(raw) = slab.get(start..end) else {
                    return Ok(false);
                };
                let Ok(s) = core::str::from_utf8(raw) else {
                    return Ok(false);
                };
                self.unparse_borrowed_string_for_term(s, term)
                    .map_err(|e| self.attach_unparse_schema_context(term, elem_name, e))?;
                Ok(true)
            }
            (
                Some(dfdl_core::infoset::DfdlSimpleType::HexBinary),
                dfdl_core::infoset::ArenaValue::HexBinary(span),
            ) => {
                if term.framing.length_units == LengthUnits::Characters
                    || !matches!(
                        eff_len_kind,
                        LengthKind::Explicit | LengthKind::Delimited | LengthKind::EndOfParent
                    )
                {
                    return Ok(false);
                }
                let start = span.offset as usize;
                let Some(end) = start.checked_add(span.len as usize) else {
                    return Ok(false);
                };
                let Some(bytes) = slab.get(start..end) else {
                    return Ok(false);
                };
                let max_bytes = self.core.schema.max_hex_binary_length_in_bytes();
                if let Some(max_b) = max_bytes {
                    if bytes.len() > max_b {
                        return Ok(false);
                    }
                }
                let requested_bits_opt = self.resolve_explicit_length(term)?.map(|len| match term
                    .framing
                    .length_units
                {
                    LengthUnits::Bits => len,
                    LengthUnits::Bytes | LengthUnits::Characters => len.saturating_mul(8),
                });
                if requested_bits_opt.is_some_and(|b| b % 8 != 0) {
                    return Ok(false);
                }
                self.unparse_binary_hex_binary(bytes, term, requested_bits_opt)
                    .map_err(|e| self.attach_unparse_schema_context(term, elem_name, e))?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Coerces, validates, optionally maps via `dfdlx:repType`, and serializes a simple
    /// element carrying an explicit `ElementState::Value(val)`.
    ///
    /// Handles scientific-notation expansion for `xs:decimal` strings, BCD negative-value
    /// error formatting, `dfdlx:repType` logical-to-physical enumeration lookup, facet/fixed
    /// validation, and wrapping unparse errors with schema context (`QName` + source name).
    ///
    /// # Arguments
    ///
    /// * `term` - Simple element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence.
    /// * `val` - Raw `DfdlValue` from `ElementState::Value`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if value validation fails, a `repType` enumeration key
    /// is missing from `facets.rep_values`, or physical encoding fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Facet & `fixed` validation)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple types)
    fn unparse_valued_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
        val: &DfdlValue,
    ) -> DFDLResult<()> {
        let elem_name = elem.name().unwrap_or(&term.name);
        let coerced;
        let positive_int = term.is_positive_integer();
        let val_ref = if let Some(ref st) = term.simple_type() {
            coerced =
                self.coerce_and_validate_unparse_scalar(term, &elem_name.local_name, st, val)?;
            &coerced
        } else {
            val
        };

        // Handle `dfdlx:repType` enumeration mapping: validate logical value, translate to
        // physical representation string, coerce to `rep_simple_type`, and serialize via `wire_plan`.
        if let Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        }) = self.core.schema.codec_plan(term.id)
        {
            self.validate_unparse_facets_and_fixed(term, val_ref, elem_name, false)?;
            let rep_st = rep_simple_type.unwrap_or(*logical_type);
            let rep_val = Self::map_logical_to_rep_value(term, val_ref, rep_st, positive_int)?;
            return self.unparse_simple_value_with_resolved_plan(
                Some(wire_plan.as_ref()),
                &rep_val,
                term,
                Some(rep_st),
            );
        }

        // Standard simple element path: validate facets/fixed and emit physical value,
        // attaching schema QName & file location on error if not already present.
        self.validate_unparse_facets_and_fixed(term, val_ref, elem_name, true)?;
        self.unparse_simple_value_for_term(term, val_ref, term.simple_type())
            .map_err(|e| self.attach_unparse_schema_context(term, elem_name, e))
    }

    /// Unparses an element whose infoset state is `Empty`, `NoValue`, or `Absent`.
    ///
    /// Delegates complex elements to `unparse_complex_element_content`. For simple elements,
    /// resolves the fallback payload per DFDL §9.4.3:
    /// - When `is_empty_state` (`ElementState::Empty`): `""` for `xs:string`, empty bytes for
    ///   `xs:hexBinary`, otherwise `effective_default_value()`.
    /// - When `NoValue`/`Absent`: `effective_default_value()` first, falling back to `""` /
    ///   empty bytes for `xs:string` / `xs:hexBinary`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element node.
    /// * `is_empty_state` - `true` for `ElementState::Empty`, `false` for `NoValue`/`Absent`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a non-string, non-hexBinary simple element has no
    /// value and no default value, or if validation/serialization fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Empty and default values on unparse)
    fn unparse_empty_or_default_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
        is_empty_state: bool,
    ) -> DFDLResult<()> {
        let elem_name = elem.name().unwrap_or(&term.name);
        if !term.is_element() {
            return Ok(());
        }
        // Complex elements ignore `is_empty_state` and recurse into their model group.
        if let Some(child_id) = term.complex_child_id() {
            return self.unparse_complex_element_content(term, child_id, elem);
        }
        let eff_default = term.effective_default_value();
        let st_opt = term.simple_type();
        // Resolve empty-string / empty-hexBinary vs schema default according to state.
        let fallback_val = if is_empty_state {
            // `ElementState::Empty` uses zero-length representation for string/hexBinary, else default.
            match st_opt {
                Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                    Some(DfdlValue::String(alloc::string::String::new()))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                    Some(DfdlValue::HexBinary(alloc::vec![]))
                }
                _ => eff_default.cloned(),
            }
        } else if let Some(def) = eff_default {
            // `NoValue` / `Absent` prefers explicit schema `default`/`fixed` value first.
            Some(def.clone())
        } else {
            // Without an explicit default, absent strings/hexBinary still default to empty.
            match st_opt {
                Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                    Some(DfdlValue::String(alloc::string::String::new()))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                    Some(DfdlValue::HexBinary(alloc::vec![]))
                }
                _ => None,
            }
        };
        // Non-string/non-hexBinary simple types without a value or default cannot be serialized.
        let Some(ref val) = fallback_val else {
            let msg = if is_empty_state {
                alloc::format!(
                    "Unparse Error: Empty non-string simple element '{}' requires a value or default",
                    term.name.local_name
                )
            } else {
                alloc::format!(
                    "Unparse Error: Non-string simple element '{}' has no value and no default",
                    term.name.local_name
                )
            };
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
        };
        // Validate domain constraints on the resolved default/empty simple value.
        if let Some(ref st) = st_opt {
            validate_unparse_value_sir(
                val,
                st,
                self.core.schema,
                term,
                self.core.schema.max_hex_binary_length_in_bytes(),
            )?;
        }
        // Record facet/`fixed` validation diagnostics (if active) and serialize the physical payload.
        self.validate_unparse_facets_and_fixed(term, val, elem_name, false)?;
        self.unparse_simple_value_for_term(term, val, st_opt)
    }

    /// Emits Mandatory Text Alignment (MTA) fill bits before a non-empty delimiter per DFDL §12.1.2.
    ///
    /// When the effective encoding requires alignment (`mta_bits > 1`, typically 8 bits for
    /// byte-oriented encodings or 16/32 bits for UTF-16/UTF-32) and the writer is misaligned:
    /// - Under `AlignmentKind::Automatic`: pads with `fillByte` to the next `mta_bits` boundary.
    /// - Under `AlignmentKind::Manual`: returns `DFDLErrorKind::Unparse` with `DFDLErrorCode::NotByteAligned`.
    ///
    /// # Arguments
    ///
    /// * `term` - `SemanticTerm` owning the delimiter and encoding/alignment properties.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` (`NotByteAligned`) when `alignmentKind="manual"` and
    /// `self.writer` is not aligned to `mta_bits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    pub(crate) fn align_for_delimiter(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let eff_enc = self.eff_encoding_ref(term);
        let mta_bits = dfdl_core::encoding::encoding_mandatory_alignment_bits(eff_enc);
        if mta_bits > 1 {
            let current_pos = self.writer.position().0;
            let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
            if rem > 0 {
                if term.framing.alignment_kind == AlignmentKind::Automatic {
                    let pad = mta_bits.saturating_sub(rem);
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, pad)?;
                } else {
                    // DFDL error diagnostics report 1-based bit positions (`current_pos + 1`).
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::General,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            current_pos.saturating_add(1)
                        ),
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        Ok(())
    }

    /// SIR-native check determining whether `term` always emits padding or fill bytes when unparsing.
    ///
    /// Used by `is_empty_element_content_unparse` to ensure padded fields (e.g., `textPadKind="padChar"`
    /// with positive `minLength`/`length`, or `xs:hexBinary` with positive `explicit` length) are
    /// never misclassified as empty representations under `dfdl:emptyValueDelimiterPolicy`.
    ///
    /// # Arguments
    ///
    /// * `term` - Simple element `SemanticTerm`.
    /// * `explicit_len` - Optional dynamically resolved `dfdl:length` value when `lengthKind="explicit"`.
    ///
    /// # Returns
    ///
    /// `true` if `term` guarantees non-zero padding/fill output even for an empty logical value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textPadKind` and `textOutputMinLength`)
    pub(crate) fn element_will_pad_unparse_sir(
        term: &SemanticTerm,
        explicit_len: Option<usize>,
    ) -> bool {
        let f = &term.framing;
        // Extract XSD length facets from compiled validation constraints.
        let facets = term
            .validation()
            .and_then(|v| v.constraints.as_deref())
            .and_then(|c| c.facets.as_ref());
        let min_length = facets.and_then(|x| x.min_length);
        let max_length = facets.and_then(|x| x.max_length);
        let length_facet = facets.and_then(|x| x.length);
        match term.simple_type() {
            Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                // `xs:hexBinary` pads to positive facets (Delimited/Prefixed/Pattern/EndOfParent/Implicit)
                // or positive explicit length (`explicit_len` overrides static `f.explicit_length`).
                (matches!(
                    f.length_kind,
                    LengthKind::Delimited
                        | LengthKind::Prefixed
                        | LengthKind::Pattern
                        | LengthKind::EndOfParent
                ) && min_length.or(length_facet).is_some_and(|l| l > 0))
                    || (f.length_kind == LengthKind::Implicit
                        && length_facet
                            .or(max_length)
                            .or(min_length)
                            .is_some_and(|l| l > 0))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0))
            }
            Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                // `xs:string` pads when `textPadKind="padChar"` (or `fillByte` defined for Implicit/Explicit)
                // and a positive minimum/implicit/explicit target length applies.
                let min_len = min_length.or(length_facet).unwrap_or(0);
                // Implicit-length strings derive target width from `maxLength` or `length` facets.
                let implicit_str_len = if f.length_kind == LengthKind::Implicit {
                    max_length.or(length_facet)
                } else {
                    None
                };
                (min_len > 0
                    && f.text_pad_kind == TextPadKind::PadChar
                    && matches!(
                        f.length_kind,
                        LengthKind::Delimited
                            | LengthKind::Prefixed
                            | LengthKind::Pattern
                            | LengthKind::EndOfParent
                    ))
                    || (f.length_kind == LengthKind::Implicit
                        && implicit_str_len.is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
            }
            _ => {
                // Non-string/non-hexBinary simple types pad via `textOutputMinLength` or explicit padded length.
                (f.text_output_min_length > 0
                    && f.text_pad_kind == TextPadKind::PadChar
                    && matches!(
                        f.length_kind,
                        LengthKind::Delimited
                            | LengthKind::Prefixed
                            | LengthKind::Pattern
                            | LengthKind::EndOfParent
                    ))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
            }
        }
    }

    /// Returns `true` when an unparsed non-nil simple element produces empty content (zero content bits)
    /// so `dfdl:emptyValueDelimiterPolicy` governs initiator/terminator emission.
    ///
    /// Returns `false` unconditionally for complex elements, measurement placeholders, `xs:string`
    /// with `escapeKind="escapeBlock"` and `generateEscapeBlock="always"`, elements that will
    /// pad (`element_will_pad_unparse_sir`), and non-empty string/hexBinary or typed scalar values.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence.
    /// * `ovc_resolved` - Pre-evaluated `outputValueCalc` result and placeholder flag, if any.
    ///
    /// # Returns
    ///
    /// `true` if serialized content is zero-length and `emptyValueDelimiterPolicy` applies.
    ///
    /// # Errors
    ///
    /// Propagates errors from `resolve_explicit_length` when dynamic `dfdl:length` expressions
    /// must be evaluated to determine whether padding applies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty representation)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)
    fn is_empty_element_content_unparse(
        &mut self,
        term: &SemanticTerm,
        elem: InfosetNodeRef<'_>,
        ovc_resolved: Option<&(DfdlValue, bool)>,
    ) -> DFDLResult<bool> {
        // DFDL §12.3.1: emptyValueDelimiterPolicy applies strictly to simple elements.
        let is_hex_binary = match &term.kind {
            SemanticTermKind::ComplexElement { .. } => return Ok(false),
            SemanticTermKind::SimpleElement {
                simple_type: dfdl_core::infoset::DfdlSimpleType::HexBinary,
                ..
            } => true,
            _ => false,
        };
        // Measurement placeholders always stand in for non-empty fixed-width values.
        if let Some((_, true)) = ovc_resolved {
            return Ok(false);
        }
        // Escape block with `generateEscapeBlock="always"` emits block delimiters even for "".
        let is_string_escape_block_always = term.simple_type()
            == Some(dfdl_core::infoset::DfdlSimpleType::String)
            && term.escape_scheme(self.core.schema).is_some_and(|es| {
                es.escape_kind == EscapeKind::EscapeBlock
                    && es.generate_escape_block == GenerateEscapeBlock::Always
            });
        if is_string_escape_block_always {
            return Ok(false);
        }
        // Evaluate dynamic `dfdl:length` only when padding/fill could turn an empty value non-empty.
        let explicit_len = if self.eff_length_kind(term) == LengthKind::Explicit
            && (is_hex_binary
                || self.eff_text_pad_kind(term) == TextPadKind::PadChar
                || term.framing.fill_byte_defined)
        {
            self.resolve_explicit_length(term)?
        } else {
            self.eff_explicit_length_const(term)
        };
        if Self::element_will_pad_unparse_sir(term, explicit_len) {
            return Ok(false);
        }
        // Check OVC-computed string/hexBinary emptiness first when OVC is active.
        if let Some((ovc_val, _)) = ovc_resolved {
            return Ok(match ovc_val {
                DfdlValue::String(s) => s.is_empty(),
                DfdlValue::HexBinary(b) => b.is_empty(),
                _ => false,
            });
        }
        // Otherwise inspect the infoset element's state and schema default without allocating
        // for `InfosetArena` slice values (`ArenaValue::String` / `HexBinary`).
        if let InfosetNodeRef::Arena { arena, id } = elem {
            if let Some(dfdl_core::infoset::ArenaElementState::Value(av)) =
                arena.node(id).map(|n| n.state)
            {
                return Ok(match av {
                    dfdl_core::infoset::ArenaValue::String(sp)
                    | dfdl_core::infoset::ArenaValue::HexBinary(sp) => sp.len == 0,
                    _ => false,
                });
            }
        } else if let Some(val_cow) = elem.value_cow()? {
            return Ok(match val_cow.as_ref() {
                DfdlValue::String(s) => s.is_empty(),
                DfdlValue::HexBinary(b) => b.is_empty(),
                _ => false,
            });
        }
        if elem.is_empty_state() {
            return Ok(match &term.kind {
                SemanticTermKind::SimpleElement { simple_type, .. } => match simple_type {
                    // Empty-state strings and hexBinary serialize as 0 bytes when unpadded.
                    dfdl_core::infoset::DfdlSimpleType::String
                    | dfdl_core::infoset::DfdlSimpleType::HexBinary => true,
                    // Other simple types are empty only if no schema default will be substituted.
                    _ => term.effective_default_value().is_none(),
                },
                SemanticTermKind::ComplexElement { .. } => true,
                _ => false,
            });
        }
        if elem.is_no_value() || elem.is_absent() {
            return Ok(match &term.kind {
                SemanticTermKind::SimpleElement { simple_type, .. } => match simple_type {
                    // Absent strings are empty unless a non-empty schema default exists.
                    dfdl_core::infoset::DfdlSimpleType::String => {
                        match term.effective_default_value() {
                            Some(DfdlValue::String(s)) => s.is_empty(),
                            Some(_) => false,
                            None => true,
                        }
                    }
                    // Absent hexBinary is empty unless a non-empty schema default exists.
                    dfdl_core::infoset::DfdlSimpleType::HexBinary => {
                        match term.effective_default_value() {
                            Some(DfdlValue::HexBinary(b)) => b.is_empty(),
                            Some(_) => false,
                            None => true,
                        }
                    }
                    // Numeric/boolean/calendar types are never empty when defaulted; only when undotted/no-default.
                    _ => term.effective_default_value().is_none(),
                },
                _ => false,
            });
        }
        Ok(false)
    }
}
