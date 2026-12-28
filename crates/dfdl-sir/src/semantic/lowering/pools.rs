//! [`SemanticSchema`] interned pool, namespace, validation, path, and test accessors.

extern crate alloc;
use alloc::vec::Vec;

#[cfg(any(test, feature = "test-helpers"))]
use super::SemanticTermKind;
use super::{
    NamespaceEnvId, SchemaCapabilities, SemanticSchema, SemanticTerm, DEFAULT_UTF8_ENCODING,
};
use crate::common::CompiledEscapeScheme;
#[cfg(any(test, feature = "test-helpers"))]
use crate::semantic::expr_plan::{TermExprPlan, TermExprPlanId};
use crate::semantic::format::{
    BinaryFormatPlan, BinaryFormatPlanId, ExtendedFramingId, ExtendedFramingPlan,
    PropertyIntrospectionId, PropertyIntrospectionPlan, TextFormatPlan, TextFormatPlanId,
};
use crate::semantic::framing::{
    CompiledStaticDelimiter, DelimiterKind, EncodingId, EscapeSchemeId, NilPlan, NilPlanId,
    StaticDelimId,
};
use crate::types::NodeId;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::expr::PropertyKeyName;
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::DFDLError;

impl SemanticSchema {
    /// Checks whether term `id` carries a lazily deferred static SDE for the active direction (`P5`).
    ///
    /// Runs in O(1) when `cold_tables` or `term_deferred_sdes` is empty, and binary-searches
    /// the sorted `(NodeId, DeferredSdeScope, DeferredExprError)` table otherwise.
    #[inline]
    pub fn check_deferred_sde(
        &self,
        id: NodeId,
        is_parsing: bool,
    ) -> dfdl_types::error::DFDLResult<()> {
        let Some(cold) = self.cold_tables.as_deref() else {
            return Ok(());
        };
        if cold.term_deferred_sdes.is_empty() {
            return Ok(());
        }
        let mut idx = cold
            .term_deferred_sdes
            .partition_point(|(nid, _, _)| nid.0 < id.0);
        while let Some((nid, scope, err)) = cold.term_deferred_sdes.get(idx) {
            if nid.0 != id.0 {
                break;
            }
            if scope.matches(is_parsing) {
                return Err(err.to_dfdl_error());
            }
            idx = idx.saturating_add(1);
        }
        Ok(())
    }

    /// Returns `true` if any reachable non-hidden element under `term_id` matches `target` (`P2`).
    ///
    /// Checks `SimpleElement`/`ComplexElement` directly and uses the precomputed
    /// `term_reachable_qnames` cold table for `Sequence`, `Choice`, and `GroupRef` containers.
    #[inline]
    #[must_use]
    pub fn term_can_match_qname(&self, term_id: NodeId, target: &dfdl_types::types::QName) -> bool {
        let Some(term) = self.semantic_term(term_id) else {
            return false;
        };
        match &term.kind {
            super::SemanticTermKind::SimpleElement { .. }
            | super::SemanticTermKind::ComplexElement { .. } => {
                !term.framing.is_hidden
                    && term.name.local_name == target.local_name
                    && term.name.namespace == target.namespace
            }
            super::SemanticTermKind::Sequence(_)
            | super::SemanticTermKind::Choice(_)
            | super::SemanticTermKind::GroupRef(_) => self
                .cold_tables
                .as_deref()
                .and_then(|c| c.term_reachable_qnames.get(term_id.0 as usize))
                .and_then(|opt| opt.as_deref())
                .is_some_and(|list| {
                    list.iter().any(|qn| {
                        qn.local_name == target.local_name && qn.namespace == target.namespace
                    })
                }),
        }
    }

    /// Resolves a pooled [`TextFormatPlan`] referenced by [`TextFormatPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `TextFormatPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when `id` is in bounds of `self.text_formats`, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn text_format(&self, id: TextFormatPlanId) -> Option<&TextFormatPlan> {
        self.text_formats.get(id.as_usize())
    }

    /// Returns the lowered [`TextFormatPlan`] bound to term `id`, if non-default.
    ///
    /// Terms using default text justification, padding, and number formatting store `None`
    /// to avoid pool lookups.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TextFormatPlan)` when `id` has non-default text formatting properties interned.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Representation Properties)
    #[inline]
    #[must_use]
    pub fn term_text_format(&self, id: NodeId) -> Option<&TextFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.text_format_id)
            .and_then(|tf_id| self.text_format(tf_id))
    }

    /// Resolves a pooled [`BinaryFormatPlan`] referenced by [`BinaryFormatPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `BinaryFormatPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when `id` is in bounds of `self.binary_formats`, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn binary_format(&self, id: BinaryFormatPlanId) -> Option<&BinaryFormatPlan> {
        self.binary_formats.get(id.as_usize())
    }

    /// Returns the lowered [`BinaryFormatPlan`] bound to term `id`, if non-default.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&BinaryFormatPlan)` when `id` has non-default binary formatting properties interned.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Number Properties)
    #[inline]
    #[must_use]
    pub fn term_binary_format(&self, id: NodeId) -> Option<&BinaryFormatPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.binary_format_id)
            .and_then(|bf_id| self.binary_format(bf_id))
    }

    /// Returns schema-wide precomputed capability flags enabling fast-path runtime bypasses.
    ///
    /// # Returns
    ///
    /// `SchemaCapabilities` bitflags computed conservatively across all terms and expressions.
    #[inline]
    #[must_use]
    pub const fn capabilities(&self) -> SchemaCapabilities {
        self.capabilities
    }

    /// Resolves a precompiled [`CompiledStaticDelimiter`] by [`StaticDelimId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `StaticDelimId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledStaticDelimiter)` when `id` is in bounds of `self.static_delims`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters & Character Classes)
    #[inline]
    #[must_use]
    pub fn static_delim(&self, id: StaticDelimId) -> Option<&CompiledStaticDelimiter> {
        self.static_delims.get(id.as_usize())
    }

    /// Resolves the [`CompiledStaticDelimiter`] for a [`DelimiterKind::Static`], returning `None`
    /// for absent or dynamic delimiters.
    ///
    /// # Arguments
    ///
    /// - `kind`: Lowered `DelimiterKind` (`None`, `Static(id)`, or `Dynamic`).
    ///
    /// # Returns
    ///
    /// `Some(&CompiledStaticDelimiter)` for `DelimiterKind::Static(id)`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters & Character Classes)
    #[inline]
    #[must_use]
    pub fn delimiter_static(&self, kind: DelimiterKind) -> Option<&CompiledStaticDelimiter> {
        kind.static_id().and_then(|id| self.static_delim(id))
    }

    /// Returns the raw static delimiter literal string when `kind` is [`DelimiterKind::Static`].
    ///
    /// # Arguments
    ///
    /// - `kind`: Lowered `DelimiterKind` to inspect.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the unparsed DFDL delimiter specification literal when static.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn static_delim_raw(&self, kind: DelimiterKind) -> Option<&str> {
        self.delimiter_static(kind).map(|sd| sd.raw.as_ref())
    }

    /// Looks up a precompiled encoding-specialized static delimiter in `cold_tables.encoded_delims` (`P1`).
    #[inline]
    #[must_use]
    pub fn compiled_delim_for(
        &self,
        delim_id: StaticDelimId,
        enc_id: EncodingId,
    ) -> Option<&alloc::sync::Arc<crate::common::CompiledDelimiter>> {
        let cold = self.cold_tables.as_deref()?;
        let key = (delim_id, enc_id);
        let idx = cold
            .encoded_delims
            .binary_search_by_key(&key, |&(k, _)| k)
            .ok()?;
        cold.encoded_delims.get(idx).map(|(_, cd)| cd)
    }

    /// Looks up pre-encoded static unparse delimiter bytes in `cold_tables.encoded_unparse_delims` (`Lot S3`).
    #[inline]
    #[must_use]
    pub fn encoded_unparse_delim(
        &self,
        key: super::EncodedUnparseDelimKey,
    ) -> Option<&super::EncodedUnparseDelimResult> {
        let cold = self.cold_tables.as_deref()?;
        let idx = cold
            .encoded_unparse_delims
            .binary_search_by_key(&key, |&(k, _)| k)
            .ok()?;
        cold.encoded_unparse_delims.get(idx).map(|(_, res)| res)
    }

    /// Finds the interned `(StaticDelimId, &CompiledStaticDelimiter)` matching `raw`, if static (`P1`).
    #[inline]
    #[must_use]
    pub fn static_delim_by_raw(
        &self,
        raw: &str,
    ) -> Option<(StaticDelimId, &CompiledStaticDelimiter)> {
        self.static_delims
            .iter()
            .enumerate()
            .find(|(_, sd)| sd.raw.as_ref() == raw)
            .and_then(|(i, sd)| u16::try_from(i).ok().map(|idx| (StaticDelimId(idx), sd)))
    }

    /// Looks up a precompiled `Arc<CompiledDelimiter>` by raw delimiter text and runtime encoding (`P1`).
    #[inline]
    #[must_use]
    pub fn compiled_delim_by_raw(
        &self,
        raw: &str,
        enc: &EncodingKind,
    ) -> Option<&alloc::sync::Arc<crate::common::CompiledDelimiter>> {
        let (delim_id, _) = self.static_delim_by_raw(raw)?;
        let enc_idx = self.encodings.iter().position(|e| e == enc)?;
        let enc_id = EncodingId(u16::try_from(enc_idx).ok()?);
        self.compiled_delim_for(delim_id, enc_id)
    }

    /// Resolves a pooled [`ExtendedFramingPlan`] referenced by [`ExtendedFramingId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `ExtendedFramingId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when `id` is in bounds of `self.extended_framing`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn extended_framing(&self, id: ExtendedFramingId) -> Option<&ExtendedFramingPlan> {
        self.extended_framing.get(id.as_usize())
    }

    /// Returns the lowered [`ExtendedFramingPlan`] bound to term `id`, if non-default.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ExtendedFramingPlan)` when `id` carries extended framing metadata.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn term_extended_framing(&self, id: NodeId) -> Option<&ExtendedFramingPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.extended_framing_id)
            .and_then(|ef_id| self.extended_framing(ef_id))
    }

    /// Resolves a cold [`PropertyIntrospectionPlan`] referenced by [`PropertyIntrospectionId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `PropertyIntrospectionId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&PropertyIntrospectionPlan)` when `id` is in bounds of `self.property_introspection`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
    #[inline]
    #[must_use]
    pub fn property_introspection(
        &self,
        id: PropertyIntrospectionId,
    ) -> Option<&PropertyIntrospectionPlan> {
        self.property_introspection.get(id.as_usize())
    }

    /// Returns the cold [`PropertyIntrospectionPlan`] bound to term `id`, if non-default.
    ///
    /// Used when evaluating `dfdl:property($node, $propName)` at runtime without bloating the
    /// hot `SemanticTerm` struct.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&PropertyIntrospectionPlan)` when `term_introspection_ids` stores a handle for `id`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:property`)
    #[inline]
    #[must_use]
    pub fn term_property_introspection(&self, id: NodeId) -> Option<&PropertyIntrospectionPlan> {
        self.term_introspection_ids
            .get(id.0 as usize)
            .copied()
            .flatten()
            .and_then(|pi_id| self.property_introspection(pi_id))
    }

    /// Returns the static declared character [`EncodingKind`] for `id` (defaults to `UTF-8`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// Static `EncodingKind` resolved from `id`'s `encoding_id`, or `&DEFAULT_UTF8_ENCODING`.
    #[inline]
    #[must_use]
    pub fn term_encoding(&self, id: NodeId) -> &EncodingKind {
        self.semantic_term(id).map_or(&DEFAULT_UTF8_ENCODING, |t| {
            self.encoding(t.framing.encoding_id)
        })
    }

    /// Resolves an interned [`EscapeSchemeId`] from this schema's escape scheme pool.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `EscapeSchemeId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `id` is in bounds of `self.escape_schemes`.
    #[inline]
    #[must_use]
    pub fn escape_scheme(&self, id: EscapeSchemeId) -> Option<&CompiledEscapeScheme> {
        self.escape_schemes.get(id.0 as usize)
    }

    /// Returns the lowered [`CompiledEscapeScheme`] bound to term `id`, if any.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledEscapeScheme)` when `id` binds an escape scheme; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Define Escape Scheme)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text Escape Schemes)
    #[inline]
    #[must_use]
    pub fn term_escape_scheme(&self, id: NodeId) -> Option<&CompiledEscapeScheme> {
        self.semantic_term(id)
            .and_then(|t| t.framing.escape_scheme_id)
            .and_then(|es_id| self.escape_scheme(es_id))
    }

    /// Resolves an interned [`NilPlanId`] from this schema's nil plan pool.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `NilPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when `id` is in bounds of `self.nil_plans`.
    #[inline]
    #[must_use]
    pub fn nil_plan(&self, id: NilPlanId) -> Option<&NilPlan> {
        self.nil_plans.get(id.0 as usize)
    }

    /// Returns the lowered [`NilPlan`] bound to term `id`, if any.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&NilPlan)` when `id` is nillable or defines nil properties; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:nilValueDelimiterPolicy`)
    #[inline]
    #[must_use]
    pub fn term_nil_plan(&self, id: NodeId) -> Option<&NilPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.nil_plan_id)
            .and_then(|np_id| self.nil_plan(np_id))
    }

    /// Resolves an interned [`NamespaceEnvId`] into its `(prefix, uri)` slice.
    ///
    /// Falls back to `&[]` if `id` is out of bounds.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `NamespaceEnvId` handle.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` XML namespace bindings for `id` (or `&[]`).
    #[inline]
    #[must_use]
    pub fn namespaces(
        &self,
        id: NamespaceEnvId,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        self.namespace_envs
            .get(id.0 as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// Returns the in-scope XML namespace slice `(prefix, uri)` for `id`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings active on `id` (or `&[]` if `id` is missing).
    #[inline]
    #[must_use]
    pub fn term_namespaces(&self, id: NodeId) -> &[(alloc::string::String, alloc::string::String)] {
        self.semantic_term(id)
            .map_or(&[], |t| self.namespaces(t.ns_env_id))
    }

    /// Formats an arbitrary element [`QName`](dfdl_core::types::QName) using its explicit prefix or
    /// a matching prefix from `term`'s interned SIR namespace environment.
    ///
    /// # Arguments
    ///
    /// - `term`: Enclosing/context `SemanticTerm` providing fallback `ns_env_id` bindings.
    /// - `name`: Element `QName` to format (`prefix:local_name` or `local_name`).
    ///
    /// # Returns
    ///
    /// Qualified display name `prefix:local_name` when a non-empty prefix is explicitly present
    /// or resolved from `term`'s namespace bindings; otherwise `name.local_name`.
    #[must_use]
    pub fn format_element_qname(
        &self,
        term: &SemanticTerm,
        name: &dfdl_types::types::QName,
    ) -> alloc::string::String {
        // Prefer an explicit non-empty prefix on the QName itself.
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
        // Otherwise search `term`'s in-scope namespace table for a prefix bound to `name.namespace`.
        if let Some(ref ns) = name.namespace {
            if let Some((pfx, _)) = self
                .namespaces(term.ns_env_id)
                .iter()
                .find(|(p, u)| !p.is_empty() && u.as_str() == ns.as_str())
            {
                return alloc::format!("{}:{}", pfx, name.local_name);
            }
        }
        name.local_name.clone()
    }

    /// Formats the [`QName`](dfdl_core::types::QName) of term `id` using its explicit prefix or a
    /// matching prefix from its interned SIR namespace environment.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(formatted_qname)` when `id` exists in `self.terms`; `None` otherwise.
    #[must_use]
    pub fn format_term_qname(&self, id: NodeId) -> Option<alloc::string::String> {
        let term = self.semantic_term(id)?;
        Some(self.format_element_qname(term, &term.name))
    }

    /// Binary-searches `prop_ns_overrides` (sorted by `NodeId.0`) for a property-specific
    /// lexical namespace environment override on `(term_id, pk)`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term `NodeId`.
    /// - `pk`: Property key name whose binding scope may differ from `term_id`'s primary scope.
    ///
    /// # Returns
    ///
    /// `Some(&[(prefix, uri)])` if an override was recorded for `(term_id, pk)`; `None` otherwise.
    #[inline]
    fn lookup_prop_ns_override(
        &self,
        term_id: NodeId,
        pk: &PropertyKeyName,
    ) -> Option<&[(alloc::string::String, alloc::string::String)]> {
        if self.prop_ns_overrides.is_empty() {
            return None;
        }
        // Locate the contiguous subslice for `term_id` via binary search on sorted `NodeId.0`.
        let start = self
            .prop_ns_overrides
            .partition_point(|(nid, _, _)| nid.0 < term_id.0);
        // Scan only the matching `term_id` run for a matching `PropertyKeyName`.
        self.prop_ns_overrides
            .get(start..)
            .unwrap_or(&[])
            .iter()
            .take_while(|(nid, _, _)| *nid == term_id)
            .find(|(_, key, _)| key == pk)
            .map(|(_, _, env_id)| self.namespaces(*env_id))
    }

    /// Returns per-property lexical namespace bindings if the property originated in a different scope.
    ///
    /// Falls back to `self.term_namespaces(term_id)` when no property-level override exists.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term `NodeId`.
    /// - `key`: Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings applicable to `key` on `term_id`.
    #[inline]
    #[must_use]
    pub fn term_prop_namespaces(
        &self,
        term_id: NodeId,
        key: impl Into<PropertyKeyName>,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        let pk = key.into();
        self.lookup_prop_ns_override(term_id, &pk)
            .unwrap_or_else(|| self.term_namespaces(term_id))
    }

    /// Returns the effective in-scope namespace slice `(prefix, uri)` for expression `origin`
    /// declared on `term_id`, matching schema compilation binding scope.
    ///
    /// Checks in priority order: (1) `CompiledExprEntry::ns_env` recorded on the lowered
    /// expression itself, (2) per-property override in `prop_ns_overrides`, and (3) the term's
    /// primary `ns_env_id`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag (`ExprOrigin`).
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` bindings active where `origin` was authored.
    #[must_use]
    pub fn term_origin_namespaces(
        &self,
        term_id: NodeId,
        origin: crate::semantic::expr_plan::ExprOrigin,
    ) -> &[(alloc::string::String, alloc::string::String)] {
        // Priority 1: per-expression namespace environment captured on `CompiledExprEntry`.
        if let Some(entry) = self.term_expr_entry(term_id, origin) {
            return entry
                .ns_env
                .as_deref()
                .unwrap_or_else(|| self.term_namespaces(term_id));
        }
        // Priority 2: per-property lexical scope override (e.g. inherited format scope).
        if let Some(pk) = origin.property_key_name() {
            if let Some(over) = self.lookup_prop_ns_override(term_id, &pk) {
                return over;
            }
        }
        // Priority 3: term's primary in-scope namespace environment.
        self.term_namespaces(term_id)
    }

    /// Evaluates lowered facets (or `stringAsXml`) against `val` and pushes formatted validation
    /// errors into `out`. Returns the number of diagnostics dropped if `out` could not grow.
    ///
    /// Formats `elem_name` using `term`'s interned namespace environment so error diagnostics
    /// display prefixed schema names matching user authoring.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to validate against declared facets.
    /// - `elem_name`: Element `QName` used in formatted diagnostic messages.
    /// - `byte_pos`: Optional 0-based byte offset in the input/output stream for error context.
    /// - `out`: Destination diagnostic buffer receiving `DFDLErrorKind::Validation` entries.
    ///
    /// # Returns
    ///
    /// Count of validation errors dropped if `out` reached capacity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Facets)
    pub fn push_facet_validation_errors(
        &self,
        term: &SemanticTerm,
        val: &dfdl_infoset::DfdlValue,
        elem_name: &dfdl_types::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> dfdl_types::error::DFDLResult<usize> {
        // Resolve namespace-qualified element display name before running facet checks.
        let qname = self.format_element_qname(term, elem_name);
        // Propagate `stringAsXml` check when validating XML-in-string simple values.
        let string_as_xml = term.validation().is_some_and(|v| v.string_as_xml);
        crate::semantic::validation::push_facet_validation_errors_with(
            &qname,
            string_as_xml,
            term.facets(),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against lowered `xs:element/@fixed` and pushes a `Validation` error
    /// into `out` on mismatch. Returns `false` if the diagnostic could not be appended.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to compare against `@fixed`.
    /// - `st`: Element `DfdlSimpleType` governing equality semantics.
    /// - `elem_name`: Element `QName` used in diagnostic formatting.
    /// - `byte_pos`: Optional 0-based byte offset in the data stream.
    /// - `out`: Destination diagnostic buffer.
    ///
    /// # Returns
    ///
    /// `true` if validation succeeded or the error was appended; `false` if `out` could not grow.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Constraints)
    pub fn push_fixed_value_validation_error(
        &self,
        term: &SemanticTerm,
        val: &dfdl_infoset::DfdlValue,
        st: DfdlSimpleType,
        elem_name: &dfdl_types::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        // Format element QName for consistent validation error reporting across backends.
        let qname = self.format_element_qname(term, elem_name);
        crate::semantic::validation::push_fixed_value_validation_error_with(
            &qname,
            term.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }

    /// Finds a semantic element term by traversing an [`InfosetPath`](dfdl_core::types::InfosetPath)
    /// from schema root.
    ///
    /// Supports leading root-name stripping, `.` self-steps, `..` parent pops, and direct child
    /// matching through transparent model groups (`Sequence`, `Choice`, `GroupRef`).
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` to resolve against the schema tree.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` for the resolved target element, or `None` if any step fails to
    /// match or `..` walks past the root.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
    #[must_use]
    pub fn find_term_by_path(
        &self,
        path: &dfdl_core::expr::path::InfosetPath,
    ) -> Option<&SemanticTerm> {
        let steps = path.steps();
        // Empty path resolves directly to the schema root element.
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        // Skip an initial step if it explicitly names the schema root element.
        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        // Maintain an element ancestor stack so `..` can step back up cleanly.
        let mut stack: Vec<&SemanticTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            // Self step (`.` or `self::QName`) verifies node test when qualified.
            if step.is_self() {
                if step.target != dfdl_core::expr::path::StepTarget::SelfNode {
                    let curr_term = *stack.last()?;
                    if curr_term.name.local_name != step.local_name() {
                        return None;
                    }
                }
                idx = idx.saturating_add(1);
                continue;
            }
            // Parent step (`..` or `parent::QName`) pops one level; walking above `root` returns `None`.
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                if step.target != dfdl_core::expr::path::StepTarget::ParentNode {
                    let parent_term = *stack.last()?;
                    if parent_term.name.local_name != step.local_name() {
                        return None;
                    }
                }
                idx = idx.saturating_add(1);
                continue;
            }

            // Collect matching child elements through nested sequences, choices, and group refs.
            let curr_term = *stack.last()?;
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            let query = crate::semantic::path_match::SemanticChildMatchQuery {
                schema: self,
                step,
                in_scope_namespaces: &[],
                policy: self.unqualified_path_step_policy(),
            };
            crate::semantic::path_match::collect_direct_child_element_ids_semantic(
                &query,
                curr_term.id,
                true,
                &mut visited,
                &mut match_ids,
            );
            // Advance to the first matched child element.
            let found_id = match_ids.first().copied()?;
            let found = self.semantic_term(found_id)?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        stack.last().copied()
    }

    /// Counts total deduplicated entries stored across all SIR format and framing pools
    /// (`encodings`, `escape_schemes`, `nil_plans`, `calendars`, `text_formats`,
    /// `binary_formats`, `static_delims`, `extended_framing`, and `property_introspection`).
    ///
    /// Useful in unit tests and telemetry checks to assert deduplication efficiency across schemas
    /// sharing identical formatting or delimiter configurations.
    ///
    /// # Returns
    ///
    /// Saturating sum of entries across the 9 format/framing deduplication pools.
    #[must_use]
    pub fn unique_format_pool_entries(&self) -> usize {
        self.encodings
            .len()
            // Escape schemes interned via `EscapeSchemeId`.
            .saturating_add(self.escape_schemes.len())
            // Nil plans interned via `NilPlanId`.
            .saturating_add(self.nil_plans.len())
            // Calendar configurations interned via `CalendarPlanId`.
            .saturating_add(self.calendars.len())
            // Non-default text formatting plans interned via `TextFormatPlanId`.
            .saturating_add(self.text_formats.len())
            // Non-default binary formatting plans interned via `BinaryFormatPlanId`.
            .saturating_add(self.binary_formats.len())
            // Compiled static delimiter specifications interned via `StaticDelimId`.
            .saturating_add(self.static_delims.len())
            // Cold extended framing plans interned via `ExtendedFramingId`.
            .saturating_add(self.extended_framing.len())
            // Cold `dfdl:property()` introspection tables interned via `PropertyIntrospectionId`.
            .saturating_add(self.property_introspection.len())
    }

    /// Test-only helper stripping an entire [`SemanticTerm`] slot to verify fail-fast `InternalInvariant`.
    ///
    /// Mutates `self.terms[id.0]` to `None` when `id` is in bounds, simulating a missing lowered
    /// term slot so tests can verify `verify_invariants` and `verify_self_invariants` catch it.
    ///
    /// # Arguments
    ///
    /// - `id`: Target slot `NodeId` to set to `None`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn clear_term_for_test(&mut self, id: NodeId) {
        // Guard against out-of-bounds synthetic test IDs before clearing the slot.
        if let Some(slot) = self.terms.get_mut(id.0 as usize) {
            *slot = None;
        }
    }

    /// Test-only helper corrupting a simple element's codec slot to verify `verify_invariants` failure detection.
    ///
    /// Replaces a `SimpleElement` slot with a synthetic `ComplexElement` pointing at `NodeId(0)`
    /// while preserving nillable/default/occurrence/validation fields. Allows negative tests to
    /// exercise kind-mismatch detection without fabricating a full HIR mismatch.
    ///
    /// # Arguments
    ///
    /// - `id`: Target simple element `NodeId` to corrupt.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn clear_codec_plan_for_test(&mut self, id: NodeId) {
        // Replace `SimpleElement` with `ComplexElement` in place while retaining shared element fields.
        if let Some(Some(term)) = self.terms.get_mut(id.0 as usize) {
            if let SemanticTermKind::SimpleElement {
                is_nillable,
                default_value,
                occurrence,
                validation,
                ..
            } = &term.kind
            {
                term.kind = SemanticTermKind::ComplexElement {
                    child_id: NodeId(0),
                    is_nillable: *is_nillable,
                    default_value: default_value.clone(),
                    occurrence: *occurrence,
                    validation: validation.clone(),
                };
            }
        }
    }

    /// Test-only helper checking whether a `Choice` branch `branch_id` can start with `target`.
    ///
    /// # Arguments
    ///
    /// - `branch_id`: Choice branch term `NodeId`.
    /// - `target`: Element `QName` to test against branch start candidates.
    ///
    /// # Returns
    ///
    /// `true` if `target` can initiate `branch_id` during choice unparsing.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn branch_matches_qname_for_test(
        &self,
        branch_id: NodeId,
        target: &dfdl_types::types::QName,
    ) -> bool {
        crate::semantic::choice::branch_matches_qname_for_test(&self.terms, branch_id, target)
    }

    /// Test-only helper mutating a [`SemanticTerm`] slot in place for negative invariant verification.
    ///
    /// No-ops gracefully when `id` is out of bounds or unpopulated.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    /// - `f`: Closure mutating `&mut SemanticTerm` in place when slot `id` is populated.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_semantic_term_for_test<F: FnOnce(&mut SemanticTerm)>(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        // Apply arbitrary mutation only if `id` resolves to a populated `SemanticTerm`.
        if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
            f(sem);
        }
    }

    /// Test-only helper mutating a [`TermExprPlan`] slot (pushing a mutable entry if needed) for negative invariant verification.
    ///
    /// If `id` previously pointed to `None` (`EMPTY_TERM_EXPR_PLAN`), clones `EMPTY` into
    /// `self.expr_plans` and updates `sem.expr_plan_id` before invoking `f`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    /// - `f`: Closure mutating the term's `TermExprPlan` in place.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_expr_plan_for_test<F: FnOnce(&mut TermExprPlan)>(&mut self, id: NodeId, f: F) {
        let ep_id_opt = self.semantic_term(id).and_then(|t| t.expr_plan_id);
        // Allocate a dedicated mutable `TermExprPlan` slot if the term previously shared `EMPTY`.
        let target_id = match ep_id_opt {
            Some(pid) => pid,
            None => {
                // Reject silently if the test schema already saturated `u32` expression plan IDs.
                let Ok(idx) = u32::try_from(self.expr_plans.len()) else {
                    return;
                };
                self.expr_plans.push(TermExprPlan::EMPTY);
                let pid = TermExprPlanId(idx);
                if let Some(Some(sem)) = self.terms.get_mut(id.0 as usize) {
                    sem.expr_plan_id = Some(pid);
                }
                pid
            }
        };
        // Mutate the allocated or existing pooled `TermExprPlan` entry in place.
        if let Some(ep) = self.expr_plans.get_mut(target_id.as_usize()) {
            f(ep);
        }
    }

    /// Test-only helper mutating a term's pooled [`StatementPlan`] in place for negative
    /// invariant verification (e.g. injecting an out-of-bounds `VarInitValue::Expr(ExprId)`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    /// - `f`: Closure mutating the term's `StatementPlan` in place.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_statement_plan_for_test<
        F: FnOnce(&mut crate::semantic::validation::StatementPlan),
    >(
        &mut self,
        id: NodeId,
        f: F,
    ) {
        let Some(sp_id) = self.semantic_term(id).and_then(|t| t.statement_plan_id) else {
            return;
        };
        if let Some(sp) = self.statement_plans.get_mut(sp_id.as_usize()) {
            f(sp);
        }
    }

    /// Test-only helper mutating `expr_inventory` in place for negative invariant verification.
    ///
    /// Used to inject synthetic out-of-bounds IDs, unparsed `BoundExprOp`s, or lookahead overflows.
    ///
    /// # Arguments
    ///
    /// - `f`: Closure mutating `&mut Vec<CompiledExprEntry>` directly.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_expr_inventory_for_test<
        F: FnOnce(&mut Vec<crate::semantic::expr_plan::CompiledExprEntry>),
    >(
        &mut self,
        f: F,
    ) {
        // Expose raw vector to negative unit tests.
        f(&mut self.expr_inventory);
    }

    /// Test-only helper overriding `capabilities` for negative invariant verification.
    ///
    /// Used to verify `verify_capabilities` catches cleared capability bits when features exist.
    ///
    /// # Arguments
    ///
    /// - `caps`: Replacement `SchemaCapabilities` bitmask to install on `self`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn set_capabilities_for_test(&mut self, caps: SchemaCapabilities) {
        // Install synthetic capability flags cleanly.
        self.capabilities = caps;
    }

    /// Test-only helper mutating `nil_plans` for negative invariant verification (`SIR-GATE-06`).
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_nil_plans_for_test<F: FnOnce(&mut Vec<NilPlan>)>(&mut self, f: F) {
        f(&mut self.nil_plans);
    }

    /// Test-only helper mutating `calendars` for negative invariant verification (`SIR-GATE-06`).
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_calendars_for_test<
        F: FnOnce(&mut Vec<crate::semantic::calendar::CalendarPlan>),
    >(
        &mut self,
        f: F,
    ) {
        f(&mut self.calendars);
    }

    /// Test-only helper mutating `static_delims` for negative invariant verification (`SIR-GATE-06`).
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_static_delims_for_test<
        F: FnOnce(&mut Vec<crate::semantic::framing::CompiledStaticDelimiter>),
    >(
        &mut self,
        f: F,
    ) {
        f(&mut self.static_delims);
    }

    /// Test-only helper mutating `extended_framing` for negative invariant verification (`SIR-GATE-06`).
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_extended_framing_for_test<
        F: FnOnce(&mut Vec<crate::semantic::format::ExtendedFramingPlan>),
    >(
        &mut self,
        f: F,
    ) {
        f(&mut self.extended_framing);
    }

    /// Test-only helper mutating `terms` for negative invariant verification (`SIR-GATE-06`).
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mutate_terms_for_test<F: FnOnce(&mut Vec<Option<SemanticTerm>>)>(&mut self, f: F) {
        f(&mut self.terms);
    }
}
