//! Main Schema Compiler implementation transforming XSD XML into [`SemanticSchema`].
//!
//! Conforms strictly to DFDL 1.0 Specification §4, §5, §6, §7. Panic-free  + .
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::schema::ir::CompiledSchema;
use dfdl_core::schema::SemanticSchema;
use dfdl_core::types::UnqualifiedPathStepPolicy;
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::XmlReader;


pub mod annotations;
pub mod elements;
pub mod groups;
pub mod lower;
pub mod schema_doc;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub(crate) use self::elements::{validate_simple_type_facets, RepRangeOrVal};

/// Returns `true` if `name` refers to an XML Schema element in the XSD namespace or via a declared XSD prefix.
pub(crate) fn is_xsd_element_name(
    name: &dfdl_xml::XmlQName,
    xsd_prefixes: &[alloc::string::String],
) -> bool {
    name.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema")
        || (name.namespace.is_none()
            && name
                .prefix
                .as_deref()
                .is_some_and(|p| xsd_prefixes.iter().any(|xp| xp == p)))
}

/// Shared XML Schema context threaded across recursive node parsers in `SchemaCompiler`.
#[derive(Clone, Copy)]
pub(crate) struct ParseNodeContext<'a> {
    pub(crate) xsd_prefixes: &'a [alloc::string::String],
    pub(crate) target_namespace: Option<&'a str>,
    pub(crate) element_form_default: bool,
}

/// Mutable output tables updated while parsing `<xs:annotation>` / `<xs:appinfo>` blocks.
pub(crate) struct AnnotationParseTargets<'a> {
    pub(crate) store: &'a mut dfdl_core::expr::PropertyStore,
    pub(crate) defined_vars: &'a mut Vec<crate::xsd_ast::DfdlVariableDef>,
    pub(crate) defined_formats: &'a mut Vec<(dfdl_core::types::QName, dfdl_core::expr::PropertyStore)>,
    pub(crate) defined_escape_schemes: &'a mut Vec<(dfdl_core::types::QName, dfdl_core::expr::PropertyStore)>,
    pub(crate) validation_errors: &'a mut Vec<alloc::string::String>,
    pub(crate) has_format_annotation: &'a mut bool,
    pub(crate) owner_name: Option<&'a str>,
}

/// Policy for handling invalid facet restrictions during schema compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum InvalidRestrictionPolicy {
    /// Allow invalid restrictions and validate them against the infoset.
    #[default]
    Validate,
    /// Treat invalid facet restrictions as schema definition errors.
    Error,
    /// Ignore invalid facet restrictions without applying them during validation.
    Ignore,
}

/// Validates facet applicability and values against an XSD simple type (DFDL 1.0 & XSD Part 2 §4.3).

#[derive(Debug, Default)]
pub struct SchemaCompiler<'a> {
    limits: XmlReaderLimits,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable (default `false` = allowed).
    disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable (`None` = unlimited).
    max_occurs_bounds: Option<usize>,
    /// `requireEncodingErrorPolicyProperty` tunable: text elements must define the property.
    require_encoding_error_policy: bool,
    /// `requireTextBidiProperty` tunable: text elements must define `dfdl:textBidi`.
    require_text_bidi: bool,
    /// `requireFloatingProperty` tunable: text elements must define `dfdl:floating`.
    require_floating: bool,
    /// Warn when `requireEncodingErrorPolicyProperty="false"` and property is missing.
    pub warn_encoding_error_policy: bool,
    /// Warn when `requireTextBidiProperty="false"` and property is missing.
    pub warn_text_bidi: bool,
    /// Warn when `requireFloatingProperty="false"` and property is missing.
    pub warn_floating: bool,
    /// Suppressed warning IDs from `suppressSchemaDefinitionWarnings`.
    pub suppressed_warnings: Vec<alloc::string::String>,
    /// Whether to escalate schema definition warnings to errors (`daf:escalateWarningsToErrors`).
    pub escalate_warnings: bool,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    pub unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    /// Tracks whether `unqualified_path_step_policy` was explicitly configured by the caller.
    pub(crate) unqualified_path_step_policy_explicit: bool,
    /// Maximum allowed byte length for xs:hexBinary values.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Policy for handling invalid facet restrictions (`daf:invalidRestrictionPolicy`).
    pub invalid_restriction_policy: InvalidRestrictionPolicy,
    /// Inverse of the `allowExpressionResultCoercion` tunable (default `false` = allowed).
    pub disallow_expression_result_coercion: bool,
    /// Inverse of the `check_delimiter_encoding` flag (default `false` = checked).
    pub disallow_delimiter_encoding_check: bool,
    /// `maxSkipLengthInBytes` tunable (Daffodil standard tunable, default 1024).
    pub max_skip_length_in_bytes: usize,
    /// Optional source file or model identifier associated with this compilation.
    pub source_name: Option<alloc::string::String>,
    /// Optional explicit layer registry used for static layer validation; overrides global fallback when set.
    layer_registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
}

impl<'a> SchemaCompiler<'a> {
    /// Constructs a new [`SchemaCompiler`] with default limits.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            limits: XmlReaderLimits::default(),
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            require_encoding_error_policy: false,
            require_text_bidi: false,
            require_floating: false,
            warn_encoding_error_policy: false,
            warn_text_bidi: false,
            warn_floating: false,
            suppressed_warnings: Vec::new(),
            escalate_warnings: false,
            unqualified_path_step_policy: Default::default(),
            unqualified_path_step_policy_explicit: false,
            max_hex_binary_length_in_bytes: None,
            invalid_restriction_policy: InvalidRestrictionPolicy::Validate,
            disallow_expression_result_coercion: false,
            disallow_delimiter_encoding_check: false,
            max_skip_length_in_bytes: dfdl_core::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            source_name: None,
            layer_registry: None,
        }
    }

    /// Constructs a [`SchemaCompiler`] with custom XML reader limits.
    #[inline]
    #[must_use]
    pub const fn with_limits(limits: XmlReaderLimits) -> Self {
        Self {
            limits,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            require_encoding_error_policy: false,
            require_text_bidi: false,
            require_floating: false,
            warn_encoding_error_policy: false,
            warn_text_bidi: false,
            warn_floating: false,
            suppressed_warnings: Vec::new(),
            escalate_warnings: false,
            unqualified_path_step_policy: UnqualifiedPathStepPolicy::NoNamespace,
            unqualified_path_step_policy_explicit: false,
            max_hex_binary_length_in_bytes: None,
            invalid_restriction_policy: InvalidRestrictionPolicy::Validate,
            disallow_expression_result_coercion: false,
            disallow_delimiter_encoding_check: false,
            max_skip_length_in_bytes: dfdl_core::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            source_name: None,
            layer_registry: None,
        }
    }

    /// Attaches an isolated [`LayerRegistry`](dfdl_core::kernel::layer::LayerRegistry) for static layer validation.
    ///
    /// When set, layer name validation consults only this registry and never accesses the global fallback.
    #[inline]
    #[must_use]
    pub fn with_layer_registry(
        mut self,
        registry: &'a dfdl_core::kernel::layer::LayerRegistry,
    ) -> Self {
        self.layer_registry = Some(registry);
        self
    }

    /// Returns whether `layer_name` is recognized by the compiler's explicit layer registry
    /// (when configured) or the global fallback registry.
    #[inline]
    pub(crate) fn is_known_layer(&self, layer_name: &str) -> bool {
        let parsed = dfdl_core::types::QName::parse(layer_name);
        let clean = parsed.local_name.as_str();
        match self.layer_registry {
            Some(reg) => reg.is_known_layer(clean),
            None => dfdl_core::kernel::layer::is_known_layer(clean),
        }
    }

    /// Attaches a source filename or schema identifier for diagnostic reporting.
    #[inline]
    #[must_use]
    pub fn with_source_name(mut self, name: impl Into<alloc::string::String>) -> Self {
        self.source_name = Some(name.into());
        self
    }

    /// Sets the maximum allowed skip length in bytes (`maxSkipLengthInBytes`).
    #[inline]
    #[must_use]
    pub const fn with_max_skip_length_in_bytes(mut self, limit: usize) -> Self {
        self.max_skip_length_in_bytes = limit;
        self
    }

    /// Returns the configured [`dfdl_core::limits::ResourceLimits`] for this compiler instance.
    #[inline]
    #[must_use]
    pub fn resource_limits(&self) -> dfdl_core::limits::ResourceLimits {
        dfdl_core::limits::ResourceLimits {
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            ..Default::default()
        }
    }

    /// Sets whether to escalate warnings to errors (`daf:escalateWarningsToErrors`).
    #[inline]
    #[must_use]
    pub const fn with_escalate_warnings(mut self, escalate: bool) -> Self {
        self.escalate_warnings = escalate;
        self
    }

    /// Sets the policy for resolving unqualified path steps in DFDL expressions (§18.4).
    #[inline]
    #[must_use]
    pub const fn with_unqualified_path_step_policy(mut self, policy: UnqualifiedPathStepPolicy) -> Self {
        self.unqualified_path_step_policy = policy;
        self.unqualified_path_step_policy_explicit = true;
        self
    }

    /// Sets the `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for xs:hexBinary values.
    #[inline]
    #[must_use]
    pub const fn with_max_hex_binary_length_in_bytes(mut self, limit: Option<usize>) -> Self {
        self.max_hex_binary_length_in_bytes = limit;
        self
    }

    /// Sets the `invalidRestrictionPolicy` tunable.
    #[inline]
    #[must_use]
    pub const fn with_invalid_restriction_policy(mut self, policy: InvalidRestrictionPolicy) -> Self {
        self.invalid_restriction_policy = policy;
        self
    }

    /// Sets the `allowSignedIntegerLength1Bit` tunable. When `allow` is `false`, signed binary
    /// integers of length 1 bit are rejected with a schema definition error.
    #[inline]
    #[must_use]
    pub const fn with_allow_signed_integer_length_1bit(mut self, allow: bool) -> Self {
        self.disallow_signed_integer_length_1bit = !allow;
        self
    }

    /// Sets the `allowExpressionResultCoercion` tunable. When `false`, automatic type
    /// coercion in DFDL expression results is disallowed.
    #[inline]
    #[must_use]
    pub const fn with_allow_expression_result_coercion(mut self, allow: bool) -> Self {
        self.disallow_expression_result_coercion = !allow;
        self
    }

    /// Returns whether expression result coercion is allowed (`daf:allowExpressionResultCoercion`).
    #[inline]
    #[must_use]
    pub const fn allow_expression_result_coercion(&self) -> bool {
        !self.disallow_expression_result_coercion
    }

    /// Sets whether to validate delimiter encoding compatibility (§11.1).
    ///
    /// DFDL §11.1 requires delimiter and element content encodings to match for parser delimiter
    /// scanning. During unparsing, elements format their own content directly and delimiters
    /// are emitted independently, so this check may be bypassed when compiling schemas strictly
    /// for unparsing.
    #[inline]
    #[must_use]
    pub const fn with_check_delimiter_encoding(mut self, check: bool) -> Self {
        self.disallow_delimiter_encoding_check = !check;
        self
    }

    /// Sets the `maxOccursBounds` tunable: parsing more array occurrences than `bound` is an error.
    #[inline]
    #[must_use]
    pub const fn with_max_occurs_bounds(mut self, bound: Option<usize>) -> Self {
        self.max_occurs_bounds = bound;
        self
    }

    /// Sets the `requireEncodingErrorPolicyProperty` tunable: a text simple element whose
    /// `dfdl:encodingErrorPolicy` is not defined is a schema definition error.
    #[inline]
    #[must_use]
    pub const fn with_require_encoding_error_policy(mut self, require: bool) -> Self {
        self.require_encoding_error_policy = require;
        self
    }

    /// Sets the `requireTextBidiProperty` tunable: a text simple element whose
    /// `dfdl:textBidi` is not defined is a schema definition error.
    #[inline]
    #[must_use]
    pub const fn with_require_text_bidi(mut self, require: bool) -> Self {
        self.require_text_bidi = require;
        self
    }

    /// Sets the `requireFloatingProperty` tunable: a text simple element whose
    /// `dfdl:floating` is not defined is a schema definition error.
    #[inline]
    #[must_use]
    pub const fn with_require_floating(mut self, require: bool) -> Self {
        self.require_floating = require;
        self
    }

    /// Configures warning emission when `requireEncodingErrorPolicyProperty="false"`.
    #[inline]
    #[must_use]
    pub const fn with_warn_encoding_error_policy(mut self, warn: bool) -> Self {
        self.warn_encoding_error_policy = warn;
        self
    }

    /// Configures warning emission when `requireTextBidiProperty="false"`.
    #[inline]
    #[must_use]
    pub const fn with_warn_text_bidi(mut self, warn: bool) -> Self {
        self.warn_text_bidi = warn;
        self
    }

    /// Configures warning emission when `requireFloatingProperty="false"`.
    #[inline]
    #[must_use]
    pub const fn with_warn_floating(mut self, warn: bool) -> Self {
        self.warn_floating = warn;
        self
    }

    /// Configures `suppressSchemaDefinitionWarnings` warning IDs (`"all"` suppresses all warnings).
    #[inline]
    #[must_use]
    pub fn with_suppressed_warnings(mut self, warnings: Vec<alloc::string::String>) -> Self {
        self.suppressed_warnings = warnings;
        self
    }

    /// Returns `true` if `warning` matches any configured suppression ID (or `"all"`).
    pub(crate) fn is_warning_suppressed(&self, warning: &str) -> bool {
        let warn_lower = warning.to_ascii_lowercase();
        self.suppressed_warnings.iter().any(|id| {
            let id_trim = id.trim();
            if id_trim.is_empty() {
                return false;
            }
            if id_trim.eq_ignore_ascii_case("all") {
                return true;
            }
            warning.contains(id_trim) || warn_lower.contains(&id_trim.to_ascii_lowercase())
        })
    }

    /// Compiles an XSD schema document XML string into a [`SemanticSchema`].
    pub fn compile_str(&self, schema_xml: &str) -> DFDLResult<SemanticSchema> {
        self.compile_str_with_resolver(schema_xml, crate::resolver::NullResolver)
    }

    /// Compiles an XSD schema document XML string with a specific target root element name.
    pub fn compile_str_with_root(
        &self,
        schema_xml: &str,
        target_root: Option<&str>,
    ) -> DFDLResult<SemanticSchema> {
        self.compile_str_with_resolver_and_root(
            schema_xml,
            crate::resolver::NullResolver,
            target_root,
        )
    }

    /// Compiles an XSD schema document with a custom import/include schema resolver.
    pub fn compile_str_with_resolver<R>(
        &self,
        schema_xml: &str,
        resolver: R,
    ) -> DFDLResult<SemanticSchema>
    where
        R: crate::resolver::SchemaResolver,
    {
        self.compile_str_with_resolver_and_root(schema_xml, resolver, None)
    }

    /// Compiles an XSD schema document with a custom resolver and specific target root element name.
    pub fn compile_str_with_resolver_and_root<R>(
        &self,
        schema_xml: &str,
        resolver: R,
        target_root: Option<&str>,
    ) -> DFDLResult<SemanticSchema>
    where
        R: crate::resolver::SchemaResolver,
    {
        self.compile_str_with_resolver_root_and_warnings(schema_xml, resolver, target_root)
            .0
    }

    /// Compiles an XSD schema document, returning the lowered [`SemanticSchema`] alongside any
    /// non-fatal warnings accumulated prior to an error or after successful compilation.
    pub fn compile_str_with_resolver_root_and_warnings<R>(
        &self,
        schema_xml: &str,
        resolver: R,
        target_root: Option<&str>,
    ) -> (DFDLResult<SemanticSchema>, Vec<alloc::string::String>)
    where
        R: crate::resolver::SchemaResolver,
    {
        let (res, pre_warnings) =
            self.compile_hir_raw_with_resolver_root_and_warnings(schema_xml, resolver, target_root);
        let hir = match res {
            Ok(h) => h,
            Err(e) => return (Err(e), pre_warnings),
        };
        let mut semantic = match dfdl_core::schema::semantic::SemanticLowerer::lower_ref_with_path_validation(&hir) {
            Ok(s) => s,
            Err((e, warns)) => {
                let err_str = alloc::format!("{}", e);
                let filtered = warns
                    .into_iter()
                    .filter(|w| {
                        !self.is_warning_suppressed(w)
                            && w.as_str() != err_str
                            && !err_str.contains(w.as_str())
                    })
                    .collect();
                return (Err(e), filtered);
            }
        };
        if let Err(e) = Self::validate_unordered_sequence_ivc(&hir) {
            let err_str = alloc::format!("{}", e);
            let filtered = semantic
                .warnings()
                .iter()
                .filter(|w| {
                    !self.is_warning_suppressed(w)
                        && w.as_str() != err_str
                        && !err_str.contains(w.as_str())
                })
                .cloned()
                .collect();
            return (Err(e), filtered);
        }
        drop(hir);
        if !self.suppressed_warnings.is_empty() {
            semantic = semantic.with_filtered_warnings(|w| !self.is_warning_suppressed(w));
        }
        if self.escalate_warnings {
            if let Some((first_warn, rest)) = semantic.warnings().split_first() {
                return (
                    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, first_warn)),
                    rest.to_vec(),
                );
            }
        }
        let warnings = semantic.warnings().to_vec();
        (Ok(semantic), warnings)
    }

    /// Compiles an XSD schema document into raw HIR [`CompiledSchema`] for internal frontend tests.
    #[cfg(test)]
    pub(crate) fn compile_hir_str(&self, schema_xml: &str) -> DFDLResult<CompiledSchema> {
        self.compile_hir_str_with_resolver_and_root(
            schema_xml,
            crate::resolver::NullResolver,
            None,
        )
    }

    /// Compiles an XSD schema document with a specific target root into raw HIR [`CompiledSchema`].
    #[cfg(test)]
    pub(crate) fn compile_hir_str_with_root(
        &self,
        schema_xml: &str,
        target_root: Option<&str>,
    ) -> DFDLResult<CompiledSchema> {
        self.compile_hir_str_with_resolver_and_root(
            schema_xml,
            crate::resolver::NullResolver,
            target_root,
        )
    }

    /// Compiles an XSD schema document with resolver and optional root into raw HIR [`CompiledSchema`].
    #[cfg(test)]
    pub(crate) fn compile_hir_str_with_resolver_and_root<R>(
        &self,
        schema_xml: &str,
        resolver: R,
        target_root: Option<&str>,
    ) -> DFDLResult<CompiledSchema>
    where
        R: crate::resolver::SchemaResolver,
    {
        self.compile_hir_with_resolver_root_and_warnings(schema_xml, resolver, target_root)
            .0
    }

    #[cfg(test)]
    fn compile_hir_with_resolver_root_and_warnings<R>(
        &self,
        schema_xml: &str,
        resolver: R,
        target_root: Option<&str>,
    ) -> (DFDLResult<CompiledSchema>, Vec<alloc::string::String>)
    where
        R: crate::resolver::SchemaResolver,
    {
        let (res, pre_warnings) =
            self.compile_hir_raw_with_resolver_root_and_warnings(schema_xml, resolver, target_root);
        let mut compiled = match res {
            Ok(c) => c,
            Err(e) => return (Err(e), pre_warnings),
        };
        if !self.suppressed_warnings.is_empty() {
            compiled = compiled.with_filtered_warnings(|w| !self.is_warning_suppressed(w));
        }
        if self.escalate_warnings {
            if let Some((first_warn, rest)) = compiled.warnings().split_first() {
                return (
                    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, first_warn)),
                    rest.to_vec(),
                );
            }
        }
        let warnings = compiled.warnings().to_vec();
        (Ok(compiled), warnings)
    }

    fn compile_hir_raw_with_resolver_root_and_warnings<R>(
        &self,
        schema_xml: &str,
        mut resolver: R,
        target_root: Option<&str>,
    ) -> (DFDLResult<CompiledSchema>, Vec<alloc::string::String>)
    where
        R: crate::resolver::SchemaResolver,
    {
        let mut reader = XmlReader::with_limits(schema_xml, self.limits);
        let mut visited = Vec::new();
        let mut xsd_schema = match self.parse_schema_document_internal(
            &mut reader,
            &mut resolver,
            &mut visited,
            Some(schema_xml),
            None,
            None,
        ) {
            Ok(s) => s,
            Err(e) => {
                let with_kind = if e.kind == DFDLErrorKind::Parse {
                    let msg = alloc::format!("Schema Definition Error: XML parsing error: {}", e.message);
                    let mut wrapped = DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg);
                    if let Some(loc) = e.location {
                        wrapped = wrapped.with_location(loc);
                    }
                    wrapped
                } else {
                    e
                };
                let final_err = if let Some(ref src) = self.source_name {
                    if !with_kind.message.as_str().contains(src.as_str()) {
                        let msg = alloc::format!("{} in '{}'", with_kind.message.as_str(), src);
                        let mut wrapped = DFDLError::new(with_kind.kind, &msg);
                        if let Some(loc) = with_kind.location {
                            wrapped = wrapped.with_location(loc);
                        }
                        wrapped
                    } else {
                        with_kind
                    }
                } else {
                    with_kind
                };
                return (Err(final_err), Vec::new());
            }
        };
        let filter_err_warnings = |warnings: Vec<alloc::string::String>, err: &DFDLError| {
            let err_str = alloc::format!("{}", err);
            warnings
                .into_iter()
                .filter(|w| {
                    !self.is_warning_suppressed(w)
                        && w.as_str() != err_str
                        && !err_str.contains(w.as_str())
                })
                .collect()
        };
        let doc_has_components = |key: &str| -> bool {
            xsd_schema
                .top_level_elements
                .iter()
                .any(|e| e.properties.meta().doc_key.as_deref() == Some(key))
                || xsd_schema
                    .named_groups
                    .iter()
                    .any(|(_, s)| s.properties.meta().doc_key.as_deref() == Some(key))
                || xsd_schema.named_complex_types.iter().any(|(_, ct)| match ct {
                    crate::xsd_ast::XsdType::InlineSequence(s) => {
                        s.properties.meta().doc_key.as_deref() == Some(key)
                    }
                    crate::xsd_ast::XsdType::InlineChoice(c) => {
                        c.properties.meta().doc_key.as_deref() == Some(key)
                    }
                    _ => false,
                })
                || xsd_schema
                    .named_simple_types
                    .iter()
                    .any(|st| st.local_props.meta().doc_key.as_deref() == Some(key))
        };
        for (doc_key, doc_fmt) in &mut xsd_schema.doc_formats {
            if let Err(e) = self.resolve_ref_formats(doc_fmt, &xsd_schema.defined_formats) {
                let is_cycle = e.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat);
                let is_active_doc = match doc_key.as_deref() {
                    Some(k) => {
                        xsd_schema.root_doc_key.as_deref() == Some(k) || doc_has_components(k)
                    }
                    None => xsd_schema.root_doc_key.is_none(),
                };
                if is_cycle || is_active_doc {
                    let warns = filter_err_warnings(xsd_schema.warnings, &e);
                    return (Err(e), warns);
                }
            }
        }
        if let Err(e) = self.resolve_ref_formats(&mut xsd_schema.global_format, &xsd_schema.defined_formats) {
            let warns = filter_err_warnings(xsd_schema.warnings, &e);
            return (Err(e), warns);
        }
        let mut early_warnings = Vec::new();
        let compiled = match self.lower_schema_to_ir_with_root_and_warnings(
            &xsd_schema,
            target_root,
            &mut early_warnings,
        ) {
            Ok(c) => c,
            Err(e) => return (Err(e), early_warnings),
        };
        let warnings = compiled.warnings().to_vec();
        (Ok(compiled), warnings)
    }


}
