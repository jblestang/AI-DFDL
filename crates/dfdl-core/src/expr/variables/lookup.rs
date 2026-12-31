//! Symbol resolution, slot lookup, and read-direction checks for `VariableMap`.

extern crate alloc;
use alloc::format;
use alloc::string::String;

use super::definitions::{DfdlVariable, VarSlot, VariableDirection, VariableState};
use super::runtime::VariableMap;
use crate::error::{DFDLError, DFDLResult};
use dfdl_infoset::value::DfdlValue;
use dfdl_types::types::QName;

impl VariableMap {
    /// Resolves a `QName` to its zero-based index in `self.variables`, respecting DFDL namespace
    /// isolation rules.
    ///
    /// Lookup precedence:
    /// 1. If `name.namespace` is `Some`, matches entries with identical `namespace` and local name.
    /// 2. Else if a prefix is present (`name.prefix` or `pfx:local` in `local_name`):
    ///    - `dfdl` prefix matches entries in `http://www.ogf.org/dfdl/dfdl-1.0/`.
    ///    - Any other prefix matches entries with matching `prefix` and local name.
    /// 3. Else (unprefixed, no namespace) matches only unnamespaced entries (`namespace.is_none()`),
    ///    preventing unprefixed user names from accidentally matching `dfdl:*` variables.
    ///
    /// Leading `$` characters on `name.local_name` are stripped before matching.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable `QName` to locate.
    ///
    /// # Returns
    ///
    /// `Some(index)` in `self.variables` if found, or `None` if no matching variable exists.
    pub fn find_var_index_by_qname(&self, name: &QName) -> Option<usize> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        // Strip optional XPath `$` sigil and split any embedded `prefix:local` form.
        let clean = name.local_name.trim_start_matches('$');
        let (raw_prefix, local) = if let Some(idx) = clean.find(':') {
            (
                clean.get(..idx),
                clean.get(idx.saturating_add(1)..).unwrap_or(clean),
            )
        } else {
            (None, clean)
        };
        // Branch 1: Explicit namespace URI takes precedence and isolates same-local-name vars.
        if name.namespace.is_some() {
            return self.variables.iter().position(|v| {
                // Normalize stored local_name by stripping any legacy prefix before comparing.
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v.name.namespace == name.namespace && v_local == local
            });
        }
        // Branch 2: Prefix-qualified lookup without an explicit namespace URI.
        if let Some(pfx) = name.prefix.as_deref().or(raw_prefix) {
            // The `dfdl` prefix is reserved for the standard DFDL 1.0 namespace URI.
            if pfx == "dfdl" {
                return self.variables.iter().position(|v| {
                    let is_dfdl_ns = v.name.namespace.as_deref() == Some(DFDL_NS);
                    let v_local = v
                        .name
                        .local_name
                        .split(':')
                        .next_back()
                        .unwrap_or(&v.name.local_name);
                    is_dfdl_ns && v_local == local
                });
            }
            // Non-`dfdl` prefixes match by declared prefix string and normalized local name.
            return self.variables.iter().position(|v| {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v.name.prefix.as_deref() == Some(pfx) && v_local == local
            });
        }
        // Branch 3: Unprefixed lookup only matches variables without a namespace URI.
        self.variables.iter().position(|v| {
            // Reject namespaced entries so bare `encoding` cannot shadow `dfdl:encoding`.
            v.name.namespace.is_none() && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == local
                    || v.name.local_name == clean
                    || v.name.local_name == name.local_name
            }
        })
    }

    /// Parses a variable reference string (`$pfx:local`, `pfx:local`, or `local`) into a `QName`,
    /// binding the predefined `dfdl:` prefix to `http://www.ogf.org/dfdl/dfdl-1.0/` so
    /// `find_var_index_by_qname` resolves predefined DFDL variables accurately.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name string with optional leading `$` and optional namespace prefix.
    ///
    /// # Returns
    ///
    /// Normalized `QName` ready for symbol-table lookup.
    pub(super) fn qname_from_var_str(name: &str) -> QName {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        // Parse optional `prefix:local` after stripping a leading `$` variable sigil.
        let qref = dfdl_types::types::QNameRef::parse(name.trim_start_matches('$'));
        match qref.prefix {
            // Bind `dfdl:` directly to the normative DFDL 1.0 namespace URI.
            Some("dfdl") => QName::with_namespace(DFDL_NS, qref.local, Some("dfdl")),
            // Preserve custom prefixes without inventing a namespace URI.
            Some(pfx) => QName::new(qref.local, Some(String::from(pfx)), None),
            // Unprefixed reference creates a purely local QName.
            None => QName::local(qref.local),
        }
    }


    /// Resolves `name` to an O(1) `VarSlot` index in this variable table.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable `QName` to resolve.
    ///
    /// # Returns
    ///
    /// `Some(VarSlot)` if the variable exists and its index fits in `u32`, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn resolve_slot(&self, name: &QName) -> Option<VarSlot> {
        self.find_var_index_by_qname(name)
            .and_then(|idx| u32::try_from(idx).ok())
            .map(VarSlot)
    }

    /// Returns an immutable reference to the variable metadata and state entry at `slot`,
    /// or `None` if `slot` is out of bounds.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlVariable)` if `slot.0` is within `self.variables.len()`, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn get_var_by_slot(&self, slot: VarSlot) -> Option<&DfdlVariable> {
        self.variables.get(slot.0 as usize)
    }

    /// Returns whether a variable matching `name` is declared in this map without reading
    /// its value, falling back to defaults, or mutating [`VariableState`].
    #[inline]
    #[must_use]
    pub fn has_variable_qname(&self, name: &QName) -> bool {
        self.find_var_index_by_qname(name).is_some()
    }

    /// Resolves a variable index by QName string or, for unprefixed names, by scanning
    /// non-`dfdl` variables by local name.
    pub(super) fn find_var_index_by_str(&self, name: &str) -> Option<usize> {
        let qname = Self::qname_from_var_str(name);
        if let Some(idx) = self.find_var_index_by_qname(&qname) {
            return Some(idx);
        }
        // Only allow namespace-agnostic fallback for unprefixed local names.
        let clean = name.trim_start_matches('$');
        if clean.contains(':') {
            return None;
        }
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        self.variables.iter().position(|v| {
            // Never match predefined `dfdl:*` variables on an unprefixed lookup.
            if v.name.namespace.as_deref() == Some(DFDL_NS) {
                return false;
            }
            let v_local = v
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&v.name.local_name);
            v_local == clean
        })
    }

    /// Non-mutating lookup returning a declared variable's active or schema-default value
    /// **only** when its state is not [`VariableState::Undefined`].
    ///
    /// Unlike [`Self::get_variable`], this never falls back to `primitive_default`, making it
    /// safe for lookahead sizing hints (such as `Layer::max_input_bytes`) that must not leak
    /// synthetic zero defaults for undefined variables or mutate read tracking state.
    #[must_use]
    pub fn peek_variable_defined(&self, name: &str) -> Option<&DfdlValue> {
        let var_idx = self.find_var_index_by_str(name)?;
        let var = self.variables.get(var_idx)?;
        if var.state.get() == VariableState::Undefined {
            return None;
        }
        var.current_value.as_ref().or(var.default_value.as_ref())
    }

    /// Reads an optional variable with full DFDL lifecycle and direction validation.
    ///
    /// Returns `Ok(None)` when the variable is **not declared** in this map. If the variable
    /// **is declared**, delegates to `validate_var_at` so `Undefined` variables, direction
    /// violations, and circular definitions surface as `DFDLErrorKind::SchemaDefinition` and
    /// valid reads transition state to [`VariableState::Read`] with undo tracking.
    pub fn read_variable_opt(&self, name: &str, is_parsing: bool) -> DFDLResult<Option<DfdlValue>> {
        let Some(var_idx) = self.find_var_index_by_str(name) else {
            return Ok(None);
        };
        let clean = name.trim_start_matches('$');
        self.validate_var_at(var_idx, clean, is_parsing).map(Some)
    }

    /// Unvalidated lookup returning the active, schema-default, or primitive-default value of
    /// the variable matching `name`.
    ///
    /// Unlike `get_variable_validated_qname`, this method does **not** enforce direction rules,
    /// transition `VariableState` to `Read`, or record an undo entry; it is intended for
    /// property resolution and read-only inspection.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to inspect.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` following the fallback chain `current_value -> default_value ->
    /// primitive_default`, or `None` if the variable is not defined or has no value.
    #[must_use]
    pub fn get_variable_qname(&self, name: &QName) -> Option<&DfdlValue> {
        let var_idx = self.find_var_index_by_qname(name)?;
        self.variables.get(var_idx).and_then(|v| {
            v.current_value
                .as_ref()
                .or(v.default_value.as_ref())
                .or(v.primitive_default.as_ref())
        })
    }

    /// Unvalidated lookup returning the active, schema-default, or primitive-default value of
    /// a variable identified by a local or prefixed name string (`$pfx:local`, `pfx:local`, or
    /// `local`).
    ///
    /// First attempts strict QName resolution via `qname_from_var_str` and
    /// `get_variable_qname`. For unprefixed names (`!clean.contains(':')`), falls back to
    /// scanning non-`dfdl` variables by local name so user variables declared with an arbitrary
    /// target namespace can still be inspected without accidentally matching predefined `dfdl:*`
    /// variables.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name string with optional leading `$` and optional prefix.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` from `current_value -> default_value -> primitive_default`, or `None`
    /// if no matching variable has a value.
    #[must_use]
    pub fn get_variable(&self, name: &str) -> Option<&DfdlValue> {
        let qname = Self::qname_from_var_str(name);
        if let Some(val) = self.get_variable_qname(&qname) {
            return Some(val);
        }
        // Only allow namespace-agnostic fallback for unprefixed local names.
        let clean = name.trim_start_matches('$');
        if clean.contains(':') {
            return None;
        }
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        self.variables
            .iter()
            .find(|v| {
                // Never match predefined `dfdl:*` variables on an unprefixed lookup.
                if v.name.namespace.as_deref() == Some(DFDL_NS) {
                    return false;
                }
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == clean
            })
            .and_then(|v| {
                v.current_value
                    .as_ref()
                    .or(v.default_value.as_ref())
                    .or(v.primitive_default.as_ref())
            })
    }

    /// Core indexed read validator enforcing DFDL direction rules, circular-definition checks,
    /// undefined-variable suspension errors, and `Defined`/`ReadDefault`/`Set -> Read`
    /// lifecycle transitions.
    ///
    /// Records `VariableUndo::StateChange` in `self.undo_log` whenever reading mutates `state`
    /// to `VariableState::Read`, enabling backtracking on failed speculative branches.
    ///
    /// # Arguments
    ///
    /// * `var_idx` - Zero-based index into `self.variables`.
    /// * `local` - Display local name used in diagnostic error messages.
    /// * `is_parsing` - `true` when parsing, `false` when unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` from `current_value` or `default_value`.
    ///
    /// # Errors
    ///
    /// - `SchemaDefinition` (`UndefinedVariable`) if `var_idx` is out of bounds.
    /// - `SchemaDefinition` if `direction` forbids access in the current mode (`UnparseOnly`
    ///   during parse, `ParseOnly` during unparse).
    /// - `SchemaDefinition` (suspension-retryable) if the variable is `Undefined` or lacks a
    ///   runtime/default value (allowing unparse suspended expressions to retry once set).
    /// - `SchemaDefinition` if the variable is currently `Evaluating` (circular definition).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — Direction checks on variable read
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read state transitions
    /// - [DFDL 1.0 Appendix B](https://daffodil.apache.org/docs/dfdl/#_Toc62570247) — Variable state machine
    pub fn check_read_direction_at(&self, var_idx: usize, is_parsing: bool) -> DFDLResult<()> {
        let Some(var) = self.variables.get(var_idx) else {
            return Ok(());
        };
        let local = var.name.local_name.as_str();
        if is_parsing && var.direction == VariableDirection::UnparseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as unparseOnly during parsing",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
        if !is_parsing && var.direction == VariableDirection::ParseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as parseOnly during unparsing",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
        Ok(())
    }

    /// Resolves the active non-`dfdl` variable index by bare local name (without mutating state).
    #[doc(hidden)]
    #[must_use]
    pub fn find_var_index_by_non_dfdl_local(&self, local: &str) -> Option<usize> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        let clean_local = local
            .trim_start_matches('$')
            .split(':')
            .next_back()
            .unwrap_or(local);
        self.variables.iter().position(|v| {
            v.name.namespace.as_deref() != Some(DFDL_NS) && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == clean_local
            }
        })
    }

}
