//! Main schema compiler transforming DFDL-annotated XSD XML into HIR and `SemanticSchema`.
//!
//! This module defines [`SchemaCompiler`], the configurable frontend entry point for
//! `dfdl-schema`. It coordinates streaming XML Schema parsing, DFDL annotation extraction,
//! `dfdl:defineFormat` reference resolution, High-level Intermediate Representation (HIR)
//! lowering into `CompiledSchema`, and semantic lowering with XPath path validation into
//! `SemanticSchema`.
//!
//! # Architecture & Pipeline
//!
//! ```text
//! schema_xml (&str)
//!   │
//!   ├─► XmlReader::with_limits + parse_schema_document_internal
//!   │     └─► XsdSchema AST (top-level elements, types, groups, formats, warnings)
//!   │
//!   ├─► resolve_ref_formats (doc_formats & global_format)
//!   │     └─► Resolves dfdl:ref chains and detects circular defineFormat cycles
//!   │
//!   ├─► lower_schema_to_ir_with_root_and_warnings
//!   │     └─► CompiledSchema (HIR terms, property resolution, static checks)
//!   │
//!   └─► SemanticLowerer::lower_ref_with_path_validation + validate_unordered_sequence_ivc
//!         └─► SemanticSchema (validated expressions, filtered/escalated warnings)
//! ```
//!
//! # Key Invariants
//!
//! - **Panic-free compilation**: Malformed XML, invalid facets, unresolved references, and
//!   exceeded reader bounds return `DFDLError` values instead of panicking.
//! - **Bounded resource consumption**: `XmlReaderLimits`, `max_skip_length_in_bytes`,
//!   `max_occurs_bounds`, and `max_hex_binary_length_in_bytes` constrain memory and input sizes.
//! - **Deterministic diagnostics**: Suppressed warning IDs are stripped consistently on both
//!   success and error paths, and `escalate_warnings` promotes the first surviving warning to a
//!   `DFDLErrorKind::SchemaDefinition` error.
//! - **Isolated layer validation**: When a `LayerRegistry` is attached via
//!   `SchemaCompiler::with_layer_registry`, static layer checks never consult global state.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema and XSD subset)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL properties and scoping)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Format annotations)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Property scoping rules)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (XSD structures)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::types::UnqualifiedPathStepPolicy;
use dfdl_hir::ir::CompiledSchema;
use dfdl_sir::SemanticSchema;
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::XmlReader;

/// Parsers for `<xs:annotation>` / `<xs:appinfo>` DFDL declarations and property bindings.
pub mod annotations;
/// Parsers and facet validators for `<xs:element>`, `<xs:simpleType>`, and `<xs:complexType>`.
pub mod elements;
/// Parsers for `<xs:sequence>`, `<xs:choice>`, and named `<xs:group>` definitions/references.
pub mod groups;
/// HIR lowering pass converting `XsdSchema` AST nodes into `CompiledSchema` IR terms.
pub mod lower;
/// Streaming `<xs:schema>` document parser handling `xs:include` and `xs:import` resolution.
pub mod schema_doc;

/// Unit tests exercising schema compilation, tunables, format scoping, and error diagnostics.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

// Re-export element facet validation and repetition helpers for sibling compiler submodules.
pub(crate) use self::elements::{validate_simple_type_facets, RepRangeOrVal};

/// Returns `true` if `name` refers to an XML Schema element in the XSD namespace or via a
/// declared XSD prefix.
///
/// # Arguments
///
/// - `name`: Qualified XML element name produced by `XmlReader`.
/// - `xsd_prefixes`: Namespace prefixes currently bound to `http://www.w3.org/2001/XMLSchema`
///   in the enclosing schema document.
///
/// # Returns
///
/// `true` when `name.namespace` equals `"http://www.w3.org/2001/XMLSchema"`, or when
/// `name.namespace` is `None` (unresolved prefix) and `name.prefix` matches an entry in
/// `xsd_prefixes`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
pub(crate) fn is_xsd_element_name(
    name: &dfdl_xml::XmlQName,
    xsd_prefixes: &[alloc::string::String],
) -> bool {
    // Primary check: the XML reader resolved the element directly to the canonical XSD URI.
    name.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema")
        // Fallback check: when namespace URI is absent, match the raw prefix against known XSD bindings.
        || (name.namespace.is_none()
            && name
                .prefix
                .as_deref()
                .is_some_and(|p| xsd_prefixes.iter().any(|xp| xp == p)))
}

/// Shared XML Schema context threaded across recursive node parsers in `SchemaCompiler`.
///
/// Captures the enclosing `<xs:schema>` document's namespace bindings and qualification
/// defaults so nested element and type parsers resolve QNames consistently.
#[derive(Clone, Copy)]
pub(crate) struct ParseNodeContext<'a> {
    /// Prefixes declared on the enclosing `<xs:schema>` for the W3C XML Schema namespace.
    pub(crate) xsd_prefixes: &'a [alloc::string::String],
    /// Effective `targetNamespace` URI of the current schema document, or `None` for no-namespace schemas.
    pub(crate) target_namespace: Option<&'a str>,
    /// Value of `elementFormDefault` (`true` for `"qualified"`, `false` for `"unqualified"`).
    pub(crate) element_form_default: bool,
}

/// Mutable output tables updated while parsing `<xs:annotation>` / `<xs:appinfo>` blocks.
///
/// Passed into annotation parsers so DFDL format properties, variable definitions, named
/// formats, escape schemes, and static validation diagnostics accumulate in one pass.
pub(crate) struct AnnotationParseTargets<'a> {
    /// Property store for the host schema component (element, sequence, choice, or simple type).
    pub(crate) store: &'a mut dfdl_hir::properties::PropertyStore,
    /// Accumulated `dfdl:defineVariable` declarations encountered in `<xs:appinfo>`.
    pub(crate) defined_vars: &'a mut Vec<crate::xsd_ast::DfdlVariableDef>,
    /// Accumulated `dfdl:defineFormat` entries keyed by resolved `QName`.
    pub(crate) defined_formats:
        &'a mut Vec<(dfdl_core::types::QName, dfdl_hir::properties::PropertyStore)>,
    /// Accumulated `dfdl:defineEscapeScheme` entries keyed by resolved `QName`.
    pub(crate) defined_escape_schemes:
        &'a mut Vec<(dfdl_core::types::QName, dfdl_hir::properties::PropertyStore)>,
    /// Non-fatal or deferred schema annotation validation messages collected during parsing.
    pub(crate) validation_errors: &'a mut Vec<alloc::string::String>,
    /// Output flag set to `true` when at least one `dfdl:format` annotation is parsed.
    pub(crate) has_format_annotation: &'a mut bool,
    /// Optional local name of the enclosing schema component, used to enrich diagnostics.
    pub(crate) owner_name: Option<&'a str>,
}

/// Policy for handling invalid XSD facet restrictions during schema compilation.
///
/// Mirrors Apache Daffodil's `invalidRestrictionPolicy` tunable for controlling how
/// malformed or non-applicable `<xs:restriction>` facets on simple types are handled.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3 constraining facets)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum InvalidRestrictionPolicy {
    /// Allow invalid restrictions during compilation and evaluate them during infoset validation.
    #[default]
    Validate,
    /// Reject invalid facet restrictions immediately as `DFDLErrorKind::SchemaDefinition` errors.
    Error,
    /// Ignore invalid facet restrictions without recording errors or enforcing them at runtime.
    Ignore,
}

/// Controls enforcement of missing DFDL representation properties (DFDL 1.0 §10).
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) — Schema Definition Errors
/// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) — No built-in defaults for representation properties
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum MissingPropertyPolicy {
    /// **Non-conformant with OGF GFD.240 §7.1** (prohibited processor defaults).
    /// Opt-in legacy Daffodil compatibility mode: relies on built-in fallback defaults except
    /// for properties enforced by existing checks or individual `require_*` tunables.
    /// Production DFDL 1.0 conformance checks must use [`Self::StrictDfdl10`].
    Compat,
    /// Strict DFDL 1.0 §10 conformance mode (default): raises a Schema Definition Error whenever
    /// any applicable representation property is not defined in scope.
    #[default]
    StrictDfdl10,
}

/// Configurable DFDL 1.0 schema compiler transforming XSD XML into `SemanticSchema` or HIR.
///
/// `SchemaCompiler` holds parser resource limits (`XmlReaderLimits`), Apache Daffodil-compatible
/// compilation tunables, warning suppression/escalation settings, and an optional isolated
/// `LayerRegistry`. Instances are lightweight to configure via builder-style `with_*` methods
/// and are reusable across multiple `compile_str*` invocations.
///
/// # Lifetimes
///
/// - `'a`: Optional borrow lifetime for an external `LayerRegistry` passed to
///   `SchemaCompiler::with_layer_registry`. Use `'static` (or omit the registry) when
///   consulting the global built-in layer registry.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
#[derive(Debug)]
pub struct SchemaCompiler<'a> {
    /// Streaming XML reader bounds (maximum depth, attributes, input bytes, and entity limits).
    limits: XmlReaderLimits,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable (default `false` = 1-bit signed ints allowed).
    disallow_signed_integer_length_1bit: bool,
    /// Optional upper bound (`maxOccursBounds`) on parsed array occurrences (`None` = unlimited).
    max_occurs_bounds: Option<usize>,
    /// `requireEncodingErrorPolicyProperty` tunable: text elements must define `dfdl:encodingErrorPolicy`.
    require_encoding_error_policy: bool,
    /// `requireTextBidiProperty` tunable: text elements must define `dfdl:textBidi`.
    require_text_bidi: bool,
    /// `requireFloatingProperty` tunable: text elements must define `dfdl:floating`.
    require_floating: bool,
    /// Emit a warning when `requireEncodingErrorPolicyProperty` is `false` and the property is missing.
    pub warn_encoding_error_policy: bool,
    /// Emit a warning when `requireTextBidiProperty` is `false` and the property is missing.
    pub warn_text_bidi: bool,
    /// Emit a warning when `requireFloatingProperty` is `false` and the property is missing.
    pub warn_floating: bool,
    /// Suppressed warning IDs or substrings configured via `suppressSchemaDefinitionWarnings`.
    pub suppressed_warnings: Vec<alloc::string::String>,
    /// Whether to escalate surviving schema definition warnings to errors (`daf:escalateWarningsToErrors`).
    pub escalate_warnings: bool,
    /// Policy for resolving unqualified path steps in DFDL XPath expressions.
    pub unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    /// Tracks whether `unqualified_path_step_policy` was explicitly overridden by the caller.
    pub(crate) unqualified_path_step_policy_explicit: bool,
    /// Optional maximum allowed byte length for `xs:hexBinary` values (`None` = unlimited).
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Policy for handling invalid facet restrictions (`daf:invalidRestrictionPolicy`).
    pub invalid_restriction_policy: InvalidRestrictionPolicy,
    /// Policy controlling enforcement of missing DFDL representation properties (§10).
    pub missing_property_policy: MissingPropertyPolicy,
    /// Inverse of the `allowExpressionResultCoercion` tunable (default `false` = coercion allowed).
    pub disallow_expression_result_coercion: bool,
    /// Truncates parsed `xs:dateTime` fractional seconds to milliseconds (default `false`).
    pub truncate_datetime_to_millis: bool,
    /// Inverse of the `check_delimiter_encoding` flag (default `false` = encoding compatibility checked).
    pub disallow_delimiter_encoding_check: bool,
    /// `maxSkipLengthInBytes` tunable (Daffodil standard tunable, in bytes; defaults to `1024`).
    pub max_skip_length_in_bytes: usize,
    /// Maximum raw schema XML input size in bytes (`ResourceLimits::max_schema_bytes`) (`AUD-F09`).
    pub max_schema_bytes: usize,
    /// Rejects proprietary `dfdlx:*` / `daf:*` attributes and elements when `true` (`AUD-F16`).
    pub disallow_extensions: bool,
    /// Optional source file path or model identifier appended to compilation error messages.
    pub source_name: Option<alloc::string::String>,
    /// Optional explicit layer registry used for static layer validation; overrides global fallback when set.
    layer_registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
}

impl Default for SchemaCompiler<'_> {
    /// Delegates to [`SchemaCompiler::new`] so `Default::default() == Self::new()` (`AUD-F20`).
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> SchemaCompiler<'a> {
    /// Constructs a new `SchemaCompiler` with default XML reader limits and DFDL tunables.
    ///
    /// Note that `max_skip_length_in_bytes` initializes to `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`
    /// matching Daffodil's default skip bound (`SchemaCompiler::default()` delegates to `new()`).
    ///
    /// # Returns
    ///
    /// A `SchemaCompiler<'a>` configured with default limits, `InvalidRestrictionPolicy::Validate`,
    /// `UnqualifiedPathStepPolicy::default()`, and no explicit `LayerRegistry`.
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
            missing_property_policy: MissingPropertyPolicy::StrictDfdl10,
            disallow_expression_result_coercion: false,
            truncate_datetime_to_millis: false,
            disallow_delimiter_encoding_check: false,
            max_skip_length_in_bytes: dfdl_core::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            max_schema_bytes: dfdl_core::limits::ResourceLimits::default().max_schema_bytes,
            disallow_extensions: false,
            source_name: None,
            layer_registry: None,
        }
    }

    /// Constructs a `SchemaCompiler` configured in legacy Daffodil compatibility mode
    /// (`MissingPropertyPolicy::Compat`), permitting omitted DFDL 1.0 §10 representation
    /// properties to fall back to built-in compatibility defaults.
    #[inline]
    #[must_use]
    pub fn compat() -> Self {
        Self::new().with_missing_property_policy(MissingPropertyPolicy::Compat)
    }

    /// Constructs a `SchemaCompiler` with custom XML reader resource limits.
    ///
    /// Defaults to [`MissingPropertyPolicy::StrictDfdl10`]; use
    /// [`Self::compat_with_limits`] for legacy compatibility fixtures.
    ///
    /// # Arguments
    ///
    /// - `limits`: `XmlReaderLimits` enforcing maximum XML nesting depth, attribute counts, and
    ///   input sizes during streaming schema parsing.
    ///
    /// # Returns
    ///
    /// A `const`-constructible `SchemaCompiler<'a>` with `limits` applied and all other
    /// tunables set to their standard defaults.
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
            missing_property_policy: MissingPropertyPolicy::StrictDfdl10,
            disallow_expression_result_coercion: false,
            truncate_datetime_to_millis: false,
            disallow_delimiter_encoding_check: false,
            max_skip_length_in_bytes: dfdl_core::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            max_schema_bytes: 10_485_760,
            disallow_extensions: false,
            source_name: None,
            layer_registry: None,
        }
    }

    /// Const-constructible `SchemaCompiler` with custom XML limits in legacy
    /// [`MissingPropertyPolicy::Compat`] mode.
    #[inline]
    #[must_use]
    pub const fn compat_with_limits(limits: XmlReaderLimits) -> Self {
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
            missing_property_policy: MissingPropertyPolicy::Compat,
            disallow_expression_result_coercion: false,
            truncate_datetime_to_millis: false,
            disallow_delimiter_encoding_check: false,
            max_skip_length_in_bytes: dfdl_core::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            max_schema_bytes: 10_485_760,
            disallow_extensions: false,
            source_name: None,
            layer_registry: None,
        }
    }

    /// Rejects proprietary `dfdlx:*` / `daf:*` attributes and elements when `disallow` is `true` (`AUD-F16`).
    #[inline]
    #[must_use]
    pub const fn with_disallow_extensions(mut self, disallow: bool) -> Self {
        self.disallow_extensions = disallow;
        self
    }

    /// Sets the maximum schema XML input size in bytes enforced by `compile_str*` (`AUD-F09`).
    #[inline]
    #[must_use]
    pub const fn with_max_schema_bytes(mut self, max_bytes: usize) -> Self {
        self.max_schema_bytes = max_bytes;
        self
    }

    /// Attaches an isolated `LayerRegistry` for static `dfdlx:layerTransform` validation.
    ///
    /// When set, layer name validation consults only this registry and never accesses the global
    /// fallback registry.
    ///
    /// # Arguments
    ///
    /// - `registry`: Borrowed `LayerRegistry` containing valid layer transform definitions.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    #[must_use]
    pub fn with_layer_registry(
        mut self,
        registry: &'a dfdl_core::kernel::layer::LayerRegistry,
    ) -> Self {
        self.layer_registry = Some(registry);
        self
    }

    /// Returns whether `layer_name` is recognized by the compiler's explicit `LayerRegistry`
    /// (when configured) or the global fallback registry.
    ///
    /// # Arguments
    ///
    /// - `layer_name`: Raw `dfdlx:layerTransform` value (possibly namespace-prefixed, e.g.,
    ///   `"tns:boundaryMark"`). Only the parsed local name is matched against registered layers.
    ///
    /// # Returns
    ///
    /// `true` if the resolved local layer name exists in the active registry.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    pub(crate) fn is_known_layer(&self, layer_name: &str) -> bool {
        // Strip any namespace prefix so registry lookup compares the canonical local layer name.
        let parsed = dfdl_core::types::QName::parse(layer_name);
        let clean = parsed.local_name.as_str();
        // Prefer the injected isolated registry over the process-global registry when present.
        match self.layer_registry {
            Some(reg) => reg.is_known_layer(clean),
            None => dfdl_core::kernel::layer::is_known_layer(clean),
        }
    }

    /// Attaches a source filename or schema identifier for diagnostic reporting.
    ///
    /// # Arguments
    ///
    /// - `name`: Human-readable path or schema identifier appended to top-level parse errors when
    ///   not already present in the message.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub fn with_source_name(mut self, name: impl Into<alloc::string::String>) -> Self {
        self.source_name = Some(name.into());
        self
    }

    /// Sets the maximum allowed skip length in bytes (`maxSkipLengthInBytes`).
    ///
    /// # Arguments
    ///
    /// - `limit`: Maximum byte count permitted for alignment and leading/trailing skip regions.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_max_skip_length_in_bytes(mut self, limit: usize) -> Self {
        self.max_skip_length_in_bytes = limit;
        self
    }

    /// Returns the configured `ResourceLimits` derived from this compiler's tunables.
    ///
    /// # Returns
    ///
    /// A `dfdl_core::limits::ResourceLimits` struct with `max_skip_length_in_bytes` and
    /// `max_schema_bytes` populated from `self` and remaining fields set to their defaults.
    #[inline]
    #[must_use]
    pub fn resource_limits(&self) -> dfdl_core::limits::ResourceLimits {
        dfdl_core::limits::ResourceLimits {
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            max_schema_bytes: self.max_schema_bytes,
            ..Default::default()
        }
    }

    /// Sets whether to escalate schema definition warnings to errors (`daf:escalateWarningsToErrors`).
    ///
    /// # Arguments
    ///
    /// - `escalate`: When `true`, the first non-suppressed warning produced during compilation is
    ///   promoted to `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_escalate_warnings(mut self, escalate: bool) -> Self {
        self.escalate_warnings = escalate;
        self
    }

    /// Sets the policy for resolving unqualified path steps in DFDL expressions.
    ///
    /// Marks `unqualified_path_step_policy_explicit` so downstream lowering respects caller intent
    /// rather than applying implicit schema-level defaults.
    ///
    /// # Arguments
    ///
    /// - `policy`: `UnqualifiedPathStepPolicy` governing how unprefixed XPath steps match namespaced
    ///   elements (`NoNamespace` vs `DefaultNamespace`).
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[inline]
    #[must_use]
    pub const fn with_unqualified_path_step_policy(
        mut self,
        policy: UnqualifiedPathStepPolicy,
    ) -> Self {
        self.unqualified_path_step_policy = policy;
        self.unqualified_path_step_policy_explicit = true;
        self
    }

    /// Sets the `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for `xs:hexBinary` values.
    ///
    /// # Arguments
    ///
    /// - `limit`: Maximum permitted byte count (`None` disables the cap).
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    #[inline]
    #[must_use]
    pub const fn with_max_hex_binary_length_in_bytes(mut self, limit: Option<usize>) -> Self {
        self.max_hex_binary_length_in_bytes = limit;
        self
    }

    /// Sets the `invalidRestrictionPolicy` tunable controlling invalid XSD facet handling.
    ///
    /// # Arguments
    ///
    /// - `policy`: `InvalidRestrictionPolicy` (`Validate`, `Error`, or `Ignore`).
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[inline]
    #[must_use]
    pub const fn with_invalid_restriction_policy(
        mut self,
        policy: InvalidRestrictionPolicy,
    ) -> Self {
        self.invalid_restriction_policy = policy;
        self
    }

    /// Configures how missing DFDL representation properties are handled (DFDL 1.0 §10).
    ///
    /// # Arguments
    ///
    /// - `policy`: [`MissingPropertyPolicy::StrictDfdl10`] (default) or
    ///   [`MissingPropertyPolicy::Compat`].
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132)
    #[inline]
    #[must_use]
    pub const fn with_missing_property_policy(mut self, policy: MissingPropertyPolicy) -> Self {
        self.missing_property_policy = policy;
        self
    }

    /// Sets the `allowSignedIntegerLength1Bit` tunable.
    ///
    /// When `allow` is `false`, signed binary integers with an explicit bit length of `1` are
    /// rejected with a schema definition error because a 1-bit two's-complement integer cannot
    /// represent positive values cleanly.
    ///
    /// # Arguments
    ///
    /// - `allow`: `true` to permit 1-bit signed integers; `false` to reject them.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    #[inline]
    #[must_use]
    pub const fn with_allow_signed_integer_length_1bit(mut self, allow: bool) -> Self {
        self.disallow_signed_integer_length_1bit = !allow;
        self
    }

    /// Sets the `allowExpressionResultCoercion` tunable.
    ///
    /// When `allow` is `false`, implicit type coercion of DFDL XPath expression results to the
    /// target property or element type is disallowed.
    ///
    /// # Arguments
    ///
    /// - `allow`: `true` to permit automatic expression coercion; `false` to enforce strict types.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    #[inline]
    #[must_use]
    pub const fn with_allow_expression_result_coercion(mut self, allow: bool) -> Self {
        self.disallow_expression_result_coercion = !allow;
        self
    }

    /// Returns whether expression result coercion is allowed (`daf:allowExpressionResultCoercion`).
    ///
    /// # Returns
    ///
    /// `true` when implicit coercion is permitted, or `false` when strict type matching is enforced.
    #[inline]
    #[must_use]
    pub const fn allow_expression_result_coercion(&self) -> bool {
        !self.disallow_expression_result_coercion
    }

    /// Configures whether parsed `xs:dateTime` values truncate fractional seconds to milliseconds.
    #[inline]
    #[must_use]
    pub const fn with_truncate_datetime_to_millis(mut self, truncate: bool) -> Self {
        self.truncate_datetime_to_millis = truncate;
        self
    }

    /// Returns whether parsed `xs:dateTime` values truncate fractional seconds to milliseconds.
    #[inline]
    #[must_use]
    pub const fn truncate_datetime_to_millis(&self) -> bool {
        self.truncate_datetime_to_millis
    }

    /// Sets whether to validate delimiter encoding compatibility against element content encoding.
    ///
    /// DFDL §11.1 requires delimiter and element content encodings to match for parser delimiter
    /// scanning. During unparsing, elements format their own content directly and delimiters
    /// are emitted independently, so this check may be bypassed when compiling schemas strictly
    /// for unparsing.
    ///
    /// # Arguments
    ///
    /// - `check`: `true` to enforce delimiter/content encoding compatibility; `false` to skip.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    #[inline]
    #[must_use]
    pub const fn with_check_delimiter_encoding(mut self, check: bool) -> Self {
        self.disallow_delimiter_encoding_check = !check;
        self
    }

    /// Sets the `maxOccursBounds` tunable: parsing more array occurrences than `bound` is an error.
    ///
    /// # Arguments
    ///
    /// - `bound`: Optional maximum element occurrence count (`None` permits unbounded arrays).
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    #[inline]
    #[must_use]
    pub const fn with_max_occurs_bounds(mut self, bound: Option<usize>) -> Self {
        self.max_occurs_bounds = bound;
        self
    }

    /// Sets the `requireEncodingErrorPolicyProperty` tunable.
    ///
    /// When enabled, a text simple element lacking `dfdl:encodingErrorPolicy` triggers a schema
    /// definition error.
    ///
    /// # Arguments
    ///
    /// - `require`: `true` to require explicit `dfdl:encodingErrorPolicy` on text elements.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    #[inline]
    #[must_use]
    pub const fn with_require_encoding_error_policy(mut self, require: bool) -> Self {
        self.require_encoding_error_policy = require;
        self
    }

    /// Sets the `requireTextBidiProperty` tunable.
    ///
    /// When enabled, a text simple element lacking `dfdl:textBidi` triggers a schema definition
    /// error.
    ///
    /// # Arguments
    ///
    /// - `require`: `true` to require explicit `dfdl:textBidi` on text elements.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
    #[inline]
    #[must_use]
    pub const fn with_require_text_bidi(mut self, require: bool) -> Self {
        self.require_text_bidi = require;
        self
    }

    /// Sets the `requireFloatingProperty` tunable.
    ///
    /// When enabled, a text simple element lacking `dfdl:floating` triggers a schema definition
    /// error.
    ///
    /// # Arguments
    ///
    /// - `require`: `true` to require explicit `dfdl:floating` on text elements.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_require_floating(mut self, require: bool) -> Self {
        self.require_floating = require;
        self
    }

    /// Configures warning emission when `requireEncodingErrorPolicyProperty="false"`.
    ///
    /// # Arguments
    ///
    /// - `warn`: `true` to emit a warning when `dfdl:encodingErrorPolicy` is omitted.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_warn_encoding_error_policy(mut self, warn: bool) -> Self {
        self.warn_encoding_error_policy = warn;
        self
    }

    /// Configures warning emission when `requireTextBidiProperty="false"`.
    ///
    /// # Arguments
    ///
    /// - `warn`: `true` to emit a warning when `dfdl:textBidi` is omitted.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_warn_text_bidi(mut self, warn: bool) -> Self {
        self.warn_text_bidi = warn;
        self
    }

    /// Configures warning emission when `requireFloatingProperty="false"`.
    ///
    /// # Arguments
    ///
    /// - `warn`: `true` to emit a warning when `dfdl:floating` is omitted.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub const fn with_warn_floating(mut self, warn: bool) -> Self {
        self.warn_floating = warn;
        self
    }

    /// Configures `suppressSchemaDefinitionWarnings` warning IDs (`"all"` suppresses all warnings).
    ///
    /// # Arguments
    ///
    /// - `warnings`: List of warning identifier substrings (or `"all"`) to filter from compiler
    ///   diagnostics.
    ///
    /// # Returns
    ///
    /// The updated `SchemaCompiler<'a>` builder.
    #[inline]
    #[must_use]
    pub fn with_suppressed_warnings(mut self, warnings: Vec<alloc::string::String>) -> Self {
        self.suppressed_warnings = warnings;
        self
    }

    /// Returns `true` if `warning` matches any configured suppression ID (or `"all"`).
    ///
    /// Matching trims surrounding whitespace from each suppression entry, ignores empty entries,
    /// treats `"all"` (ASCII case-insensitive) as a wildcard, and otherwise performs both exact
    /// and ASCII case-insensitive substring matching against `warning`.
    ///
    /// # Arguments
    ///
    /// - `warning`: Diagnostic warning text emitted during schema parsing or lowering.
    ///
    /// # Returns
    ///
    /// `true` if the warning should be suppressed; `false` otherwise.
    pub(crate) fn is_warning_suppressed(&self, warning: &str) -> bool {
        let warn_lower = warning.to_ascii_lowercase();
        self.suppressed_warnings.iter().any(|id| {
            let id_trim = id.trim();
            // Skip blank suppression tokens so empty config items never suppress all warnings.
            if id_trim.is_empty() {
                return false;
            }
            // `"all"` acts as a global suppression wildcard regardless of casing.
            if id_trim.eq_ignore_ascii_case("all") {
                return true;
            }
            // Match either exact substring or ASCII case-insensitive substring.
            warning.contains(id_trim) || warn_lower.contains(&id_trim.to_ascii_lowercase())
        })
    }

    /// Compiles an XSD schema document XML string into a `SemanticSchema`.
    ///
    /// Uses `NullResolver`, meaning any `xs:include` or `xs:import` with a `schemaLocation`
    /// cannot load external files, and selects the schema's default root element.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    ///
    /// # Returns
    ///
    /// A compiled, semantically validated `SemanticSchema` ready for parser/unparser execution.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`DFDLErrorKind::SchemaDefinition`) if XML parsing fails, required DFDL
    /// properties or references are invalid, XPath path validation fails, or `escalate_warnings`
    /// promotes a warning to an error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    pub fn compile_str(&self, schema_xml: &str) -> DFDLResult<SemanticSchema> {
        self.compile_str_with_resolver(schema_xml, crate::resolver::NullResolver)
    }

    /// Compiles an XSD schema document XML string with a specific target root element name.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    /// - `target_root`: Optional local or qualified root element name to select as the entry
    ///   point when multiple top-level `<xs:element>` declarations exist (`None` selects the
    ///   first top-level element).
    ///
    /// # Returns
    ///
    /// A compiled `SemanticSchema` rooted at `target_root` (or the default root element).
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if schema parsing, lowering, or `target_root` resolution fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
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

    /// Compiles an XSD schema document with a custom `xs:include`/`xs:import` schema resolver.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation used to fetch included or imported schemas.
    ///
    /// # Returns
    ///
    /// A compiled `SemanticSchema` combining all resolved schema documents.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if XML parsing, schema resolution, lowering, or validation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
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
    ///
    /// Discards non-fatal warnings unless `escalate_warnings` is enabled.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation for `xs:include` and `xs:import`.
    /// - `target_root`: Optional root `<xs:element>` name to compile as the entry point.
    ///
    /// # Returns
    ///
    /// A compiled `SemanticSchema` ready for execution.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if compilation fails or a warning is escalated to an error.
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

    /// Compiles an XSD schema document, returning the lowered `SemanticSchema` alongside any
    /// non-fatal warnings accumulated prior to an error or after successful compilation.
    ///
    /// Pipeline stages executed in order:
    /// 1. Parse XML and lower to raw HIR `CompiledSchema` via
    ///    `compile_hir_raw_with_resolver_root_and_warnings`.
    /// 2. Lower HIR to `SemanticSchema` with static XPath path validation via
    ///    `SemanticLowerer::lower_ref_with_path_validation`.
    /// 3. Validate `dfdl:inputValueCalc` restrictions on direct members of unordered sequences
    ///    via `validate_unordered_sequence_ivc` (run after path validation so invalid-path
    ///    errors keep precedence).
    /// 4. Filter warnings against `suppressed_warnings` and, if `escalate_warnings` is `true`,
    ///    promote the first surviving warning to a `DFDLErrorKind::SchemaDefinition` error.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation for `xs:include` and `xs:import`.
    /// - `target_root`: Optional root `<xs:element>` name to compile as the entry point.
    ///
    /// # Returns
    ///
    /// A tuple `(result, warnings)` where `result` is `DFDLResult<SemanticSchema>` and `warnings`
    /// contains non-suppressed diagnostic strings (excluding duplicates of `Err` messages).
    ///
    /// # Errors
    ///
    /// `result` is `Err(DFDLError)` when XML parsing, format resolution, HIR lowering, semantic
    /// path validation, unordered-sequence IVC validation, or warning escalation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    pub fn compile_str_with_resolver_root_and_warnings<R>(
        &self,
        schema_xml: &str,
        resolver: R,
        target_root: Option<&str>,
    ) -> (DFDLResult<SemanticSchema>, Vec<alloc::string::String>)
    where
        R: crate::resolver::SchemaResolver,
    {
        // Stage 1: Parse XSD XML, resolve format references, and lower to raw HIR.
        let (res, pre_warnings) =
            self.compile_hir_raw_with_resolver_root_and_warnings(schema_xml, resolver, target_root);
        let hir = match res {
            Ok(h) => h,
            Err(e) => return (Err(e), pre_warnings),
        };
        // Stage 2: Lower HIR into SemanticSchema while validating static XPath step paths.
        let mut semantic = match dfdl_hir::SemanticLowerer::lower_ref_with_path_validation(&hir) {
            Ok(s) => s,
            Err((e, warns)) => {
                // On semantic lowering failure, suppress configured IDs and drop warnings already included in `e`.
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
        // Stage 3: Validate unordered-sequence IVC rules after path validation so path errors take precedence.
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
        // Release HIR memory eagerly before returning or filtering warnings on SemanticSchema.
        drop(hir);
        // Stage 4: Apply configured warning suppression rules to the compiled SemanticSchema.
        if !self.suppressed_warnings.is_empty() {
            semantic = semantic.with_filtered_warnings(|w| !self.is_warning_suppressed(w));
        }
        // Stage 5: Optionally escalate the first remaining warning into a hard SchemaDefinition error.
        if self.escalate_warnings {
            if let Some((first_warn, rest)) = semantic.warnings().split_first() {
                return (
                    Err(DFDLError::sde(dfdl_core::SdeKind::General, first_warn)),
                    rest.to_vec(),
                );
            }
        }
        let warnings = semantic.warnings().to_vec();
        (Ok(semantic), warnings)
    }

    /// Compiles an XSD schema document into raw HIR `CompiledSchema` for internal frontend tests.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the `<xs:schema>` document.
    ///
    /// # Returns
    ///
    /// Raw HIR `CompiledSchema` prior to `SemanticLowerer` lowering.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if parsing, format resolution, or HIR lowering fails.
    #[cfg(test)]
    pub(crate) fn compile_hir_str(&self, schema_xml: &str) -> DFDLResult<CompiledSchema> {
        self.compile_hir_str_with_resolver_and_root(schema_xml, crate::resolver::NullResolver, None)
    }

    /// Compiles an XSD schema document with a specific target root into raw HIR `CompiledSchema`.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the `<xs:schema>` document.
    /// - `target_root`: Optional root `<xs:element>` name to compile.
    ///
    /// # Returns
    ///
    /// Raw HIR `CompiledSchema` rooted at `target_root`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if compilation or root selection fails.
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

    /// Compiles an XSD schema document with resolver and optional root into raw HIR `CompiledSchema`.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation for `xs:include` and `xs:import`.
    /// - `target_root`: Optional root `<xs:element>` name to compile.
    ///
    /// # Returns
    ///
    /// Raw HIR `CompiledSchema` with warning suppression/escalation applied.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if HIR compilation fails or a warning is escalated.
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

    /// Test-only helper that compiles to raw HIR `CompiledSchema` and applies warning
    /// suppression and escalation, returning `(result, warnings)`.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation for `xs:include` and `xs:import`.
    /// - `target_root`: Optional root `<xs:element>` name to compile.
    ///
    /// # Returns
    ///
    /// A tuple `(DFDLResult<CompiledSchema>, Vec<String>)` with post-filtered warnings.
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
        // Compile raw HIR before applying post-compilation warning policy.
        let (res, pre_warnings) =
            self.compile_hir_raw_with_resolver_root_and_warnings(schema_xml, resolver, target_root);
        let mut compiled = match res {
            Ok(c) => c,
            Err(e) => return (Err(e), pre_warnings),
        };
        // Strip warnings matching configured suppression IDs.
        if !self.suppressed_warnings.is_empty() {
            compiled = compiled.with_filtered_warnings(|w| !self.is_warning_suppressed(w));
        }
        // Promote the first remaining warning to an error if escalation is requested.
        if self.escalate_warnings {
            if let Some((first_warn, rest)) = compiled.warnings().split_first() {
                return (
                    Err(DFDLError::sde(dfdl_core::SdeKind::General, first_warn)),
                    rest.to_vec(),
                );
            }
        }
        let warnings = compiled.warnings().to_vec();
        (Ok(compiled), warnings)
    }

    /// Rejects proprietary `dfdlx:*` / `daf:*` extension elements, attributes, `<dfdl:property
    /// name="dfdlx:...">`, and unprefixed Daffodil extension attributes when `disallow_extensions`
    /// is enabled (`AUD-04`). Shared across root compilation and `<xs:include>` / `<xs:import>`.
    pub(crate) fn check_disallowed_extensions_xml(&self, schema_xml: &str) -> DFDLResult<()> {
        if !self.disallow_extensions {
            return Ok(());
        }
        let is_ext_ns = |ns: Option<&str>, pfx: Option<&str>| -> bool {
            matches!(pfx, Some("dfdlx" | "daf"))
                || matches!(
                    ns,
                    Some(
                        "http://www.ogf.org/dfdl/dfdl-1.0/extensions"
                            | "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
                            | "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int"
                    )
                )
        };
        let is_unprefixed_ext_attr = |elem_local: &str, attr_local: &str| -> bool {
            if elem_local == "defineVariable" && attr_local == "direction" {
                return true;
            }
            if matches!(
                dfdl_hir::properties::PropertyKey::parse(attr_local).map(|k| k.namespace()),
                Some(dfdl_hir::properties::PropertyNamespace::Extension)
            ) {
                return true;
            }
            matches!(
                attr_local,
                "repType"
                    | "repValues"
                    | "repValueRanges"
                    | "parseUnparsePolicy"
                    | "runtimeProperties"
                    | "choiceBranchKeyRanges"
                    | "inputTypeCalc"
                    | "outputTypeCalc"
                    | "objectKind"
                    | "alignmentKind"
                    | "choiceDispatchKeyKind"
                    | "choiceBranchKeyKind"
                    | "layerTransform"
                    | "layerLength"
                    | "layerLengthKind"
                    | "layerLengthUnits"
                    | "layerBoundaryMark"
                    | "layerEncoding"
            )
        };
        let mut ext_reader = XmlReader::with_limits(schema_xml, self.limits);
        while let Ok(Some(ev)) = ext_reader.next_event() {
            if let dfdl_xml::XmlEvent::StartElement {
                name, attributes, ..
            } = ev
            {
                if is_ext_ns(name.namespace.as_deref(), name.prefix.as_deref()) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Extension element '{}' is disallowed when disallow_extensions is enabled",
                        name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::DisallowedExtension,
                        &msg,
                    ));
                }
                // Reject built-in extension/layer `<xs:import>` when `disallow_extensions` is enabled (`AUD-H05`).
                if name.local_name == "import" {
                    let imp_ns = attributes
                        .iter()
                        .find(|a| a.name.prefix.is_none() && a.name.local_name == "namespace")
                        .map(|a| a.value.as_ref());
                    let imp_loc = attributes
                        .iter()
                        .find(|a| a.name.prefix.is_none() && a.name.local_name == "schemaLocation")
                        .map(|a| a.value.as_ref())
                        .unwrap_or("");
                    if imp_ns.is_some_and(|n| {
                        n.starts_with("urn:org.apache.daffodil.layers.") || is_ext_ns(Some(n), None)
                    }) || imp_loc.starts_with("/org/apache/daffodil/layers/xsd/")
                    {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::DisallowedExtension,
                            "Schema Definition Error: Extension/layer xs:import is disallowed when disallow_extensions is enabled",
                        ));
                    }
                }
                for attr in &attributes {
                    if is_ext_ns(attr.name.namespace.as_deref(), attr.name.prefix) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Extension attribute '{}' is disallowed when disallow_extensions is enabled",
                            attr.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::DisallowedExtension,
                            &msg,
                        ));
                    }
                    // Reject `<dfdl:property name="dfdlx:...">` / custom-prefixed extension URIs (`AUD-H05`).
                    if name.local_name == "property"
                        && attr.name.prefix.is_none()
                        && attr.name.local_name == "name"
                    {
                        if let Some((pfx, _)) = attr.value.split_once(':') {
                            let resolved = ext_reader.resolve_prefix(pfx);
                            if is_ext_ns(resolved, Some(pfx)) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Extension property '{}' is disallowed when disallow_extensions is enabled",
                                    attr.value
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::DisallowedExtension,
                                    &msg,
                                ));
                            }
                        }
                    }
                    // Reject unprefixed Daffodil extension attributes (e.g. `direction="parseOnly"`).
                    if attr.name.prefix.is_none()
                        && is_unprefixed_ext_attr(name.local_name.as_str(), attr.name.local_name)
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: Extension attribute '{}' on '{}' is disallowed when disallow_extensions is enabled",
                            attr.name.local_name, name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::DisallowedExtension,
                            &msg,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Parses an XSD schema document, resolves `dfdl:defineFormat` references, and lowers the
    /// resulting `XsdSchema` AST into an unfiltered raw HIR `CompiledSchema`.
    ///
    /// Unlike `compile_str_with_resolver_root_and_warnings`, this internal entry point does not
    /// run `SemanticLowerer` or apply `escalate_warnings`; it returns raw HIR and any warnings
    /// collected up to the point of failure or HIR completion.
    ///
    /// # Arguments
    ///
    /// - `schema_xml`: Full XML source text of the root `<xs:schema>` document.
    /// - `resolver`: `SchemaResolver` implementation used for `xs:include` and `xs:import`.
    /// - `target_root`: Optional root `<xs:element>` name to select during HIR lowering.
    ///
    /// # Returns
    ///
    /// A tuple `(result, warnings)` containing either `Ok(CompiledSchema)` and its accumulated
    /// warnings, or `Err(DFDLError)` and any non-suppressed pre-error warnings.
    ///
    /// # Errors
    ///
    /// - Wraps low-level `DFDLErrorKind::Parse` errors from `XmlReader` into
    ///   `DFDLErrorKind::SchemaDefinition` (preserving source `location` and appending
    ///   `self.source_name` when configured).
    /// - Fails on `CircularDefineFormat` cycles in any document's `dfdl:format` chain, or on
    ///   unresolved `dfdl:ref` targets in the root or component-contributing documents.
    /// - Propagates any error from `resolve_ref_formats` on `global_format` or from
    ///   `lower_schema_to_ir_with_root_and_warnings`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (`dfdl:defineFormat` / `dfdl:ref`)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    fn compile_hir_raw_with_resolver_root_and_warnings<R>(
        &self,
        schema_xml: &str,
        mut resolver: R,
        target_root: Option<&str>,
    ) -> (DFDLResult<CompiledSchema>, Vec<alloc::string::String>)
    where
        R: crate::resolver::SchemaResolver,
    {
        // Enforce `ResourceLimits::max_schema_bytes` before XML parsing (`AUD-F09`).
        if schema_xml.len() > self.max_schema_bytes {
            let msg = alloc::format!(
                "Implementation Limit: Schema input size ({} bytes) exceeds max_schema_bytes ({} bytes)",
                schema_xml.len(),
                self.max_schema_bytes
            );
            return (
                Err(DFDLError::limit(dfdl_core::LimitKind::SchemaBytes, &msg)),
                Vec::new(),
            );
        }
        // Optionally reject proprietary `dfdlx:*` / `daf:*` extensions for pure GFD.240 audits (`AUD-04`).
        if self.disallow_extensions {
            if let Err(err) = self.check_disallowed_extensions_xml(schema_xml) {
                return (Err(err), Vec::new());
            }
        }
        // Initialize streaming XML reader bounded by `self.limits` and track visited schema URIs to prevent include/import cycles.
        let mut reader = XmlReader::with_limits(schema_xml, self.limits);
        let mut visited = Vec::new();
        let mut total_schema_bytes = schema_xml.len();
        let mut doc_state = schema_doc::SchemaDocState {
            visited: &mut visited,
            total_schema_bytes: &mut total_schema_bytes,
        };
        let mut xsd_schema = match self.parse_schema_document_internal(
            &mut reader,
            &mut resolver,
            &mut doc_state,
            Some(schema_xml),
            None,
            None,
        ) {
            Ok(s) => s,
            Err(e) => {
                // Reclassify raw XML reader parse errors as SchemaDefinition errors while preserving byte/line location.
                let with_kind = if e.kind == DFDLErrorKind::Parse {
                    let msg =
                        alloc::format!("Schema Definition Error: XML parsing error: {}", e.message);
                    let mut wrapped = DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml, &msg);
                    if let Some(loc) = e.location {
                        wrapped = wrapped.with_location(loc);
                    }
                    wrapped
                } else {
                    e
                };
                // Attach `source_name` context once if configured and not already embedded in the diagnostic.
                let final_err = if let Some(ref src) = self.source_name {
                    if !with_kind.message.as_str().contains(src.as_str()) {
                        let msg = alloc::format!("{} in '{}'", with_kind.message.as_str(), src);
                        with_kind.wrap_message(msg)
                    } else {
                        with_kind
                    }
                } else {
                    with_kind
                };
                return (Err(final_err), Vec::new());
            }
        };
        // Helper to remove suppressed warnings and warnings already reflected inside the returned error message.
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
        // Predicate checking whether an included/imported document key owns any named or top-level XSD component.
        let doc_has_components = |key: &str| -> bool {
            xsd_schema
                .top_level_elements
                .iter()
                .any(|e| e.properties.meta().doc_key.as_deref() == Some(key))
                || xsd_schema
                    .named_groups
                    .iter()
                    .any(|(_, s)| s.properties.meta().doc_key.as_deref() == Some(key))
                || xsd_schema
                    .named_complex_types
                    .iter()
                    .any(|(_, ct)| match ct {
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
        // Resolve `dfdl:ref` chains on each document's local `dfdl:format` defaults before HIR lowering.
        for (doc_key, doc_fmt) in &mut xsd_schema.doc_formats {
            if let Err(e) = self.resolve_ref_formats(doc_fmt, &xsd_schema.defined_formats) {
                // Always report circular format definitions; otherwise fail only if the document is the root or defines components.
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
        // Resolve `dfdl:ref` chains on the root schema's global `dfdl:format` defaults.
        if let Err(e) =
            self.resolve_ref_formats(&mut xsd_schema.global_format, &xsd_schema.defined_formats)
        {
            let warns = filter_err_warnings(xsd_schema.warnings, &e);
            return (Err(e), warns);
        }
        // Lower the validated XsdSchema AST to raw HIR CompiledSchema starting from `target_root`.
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

/// Reads the next XML event during schema compilation, classifying any XML syntax error
/// as `DFDLErrorKind::SchemaDefinition` immediately at the boundary (`AUD-L01`).
#[inline]
pub(crate) fn next_schema_event<'a>(
    reader: &mut XmlReader<'a>,
) -> DFDLResult<Option<dfdl_xml::XmlEvent<'a>>> {
    reader
        .next_event()
        .map_err(crate::xml_bridge::xml_schema_error_to_dfdl)
}
