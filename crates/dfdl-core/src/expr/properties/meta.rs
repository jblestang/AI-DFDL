//! Compiler-internal element/type metadata previously smuggled as `"__dfdl_*"` sentinel keys
//! through `super::PropertyStore`.
//!
//! # Architecture Role
//!
//! Each `PropertyStore` lazily allocates an `Option<Box<PropertyMeta>>` only when at least one
//! compiler metadata field is populated, and returns a shared static `EMPTY_META` sentinel for
//! read-only queries (`PropertyStore::meta`) when `None`. This keeps empty or pure-property stores
//! free of extra heap allocations.
//!
//! # Key Invariants
//!
//! - **Sentinel Isolation**: Storing compiler flags, source locations, and deferred diagnostics in
//!   strongly typed fields prevents untrusted user XSD attributes from colliding with or forging
//!   internal compiler state via `"__dfdl_*"` string keys.
//! - **Empty Equivalence**: `PropertyStore::is_empty` and `PartialEq` treat `meta: None` and
//!   `meta: Some(empty)` identically by delegating to `PropertyMeta::is_empty`.
//! - **Merge Separation**: `extend_from` and `override_from` merge element/type metadata fields
//!   and deduplicate `validation_errors`, whereas store-local positional/capacity tables
//!   (`set_variable_lines`, `new_variable_instance_lines`, `ns_envs`, `max_bindings_limit`) are
//!   managed exclusively by `PropertyStore` so indices remain aligned with local vectors.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types and Restrictions/Unions)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotations and Schema Components)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution Rules)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (XSD Element, Type, Group, and Appinfo Structure)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (XML Namespaces and Source Coordinates)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

/// Typed compiler-internal metadata associated with a `super::PropertyStore`.
///
/// Replaces all synthetic `"__dfdl_*"` string keys so untrusted user XSD attributes can never
/// collide with or forge internal compiler state, and avoids per-key string lookups and formatting.
///
/// Fields fall into two categories:
/// - **Mergeable schema/diagnostic metadata**: document provenance, type names, validation errors,
///   and warning flags propagated across schema layers via `extend_from` and `override_from`.
/// - **Store-local tables**: `set_variable_lines`, `new_variable_instance_lines`, `ns_envs`, and
///   `max_bindings_limit`, which stay tied to a single `PropertyStore` instance and are merged or
///   configured directly by `PropertyStore` methods.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotations)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution Rules)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyMeta {
    /// Document origin key (`__doc:...`) stamped during schema loading to identify which XSD file
    /// declared this component; inherited across lexical parent boundaries when unset locally.
    pub doc_key: Option<String>,
    /// Enclosing schema document `targetNamespace` URI (`""` for no-namespace targetless schemas),
    /// used for QName resolution and lexical parent inheritance.
    pub target_ns: Option<String>,
    /// Raw `ref="..."` QName string preserved on `<xs:element ref="...">` declarations before
    /// cross-document element reference resolution.
    pub element_ref: Option<String>,
    /// 1-based XML source line number in the originating schema document where this element or
    /// component was declared (`None` for synthetic/programmatic stores).
    pub source_line: Option<usize>,
    /// 1-based XML source column number in the originating schema document where this element or
    /// component was declared (`None` when unavailable).
    pub source_col: Option<usize>,
    /// Raw XSD local base or simple type name (e.g. `"decimal"`, `"integer"`, `"anyURI"`) kept for
    /// type-specific diagnostics and fallback checks prior to full IR lowering.
    pub xsd_raw_type: Option<String>,
    /// Whitespace-separated `xs:union/@memberTypes` raw attribute value recorded on union
    /// simple types so member resolution can report or resolve listed type QNames.
    pub union_member_types: Option<String>,
    /// Fallback union member base type name preserved when forward or indirect simple-type
    /// resolution could not resolve every `xs:union` member eagerly.
    pub union_member_base: Option<String>,
    /// `dfdlx:repType` QName/local name that requires explicit `dfdlx:repValues` or
    /// `dfdlx:repValueRanges` facets on enumerations during schema validation.
    pub needs_rep_values: Option<String>,
    /// Disallowed `minOccurs` or `maxOccurs` attribute name encountered on an `<xs:choice>`
    /// component, stored for deferred schema definition error reporting.
    pub choice_bad_occurs: Option<String>,
    /// Offending `<xs:appinfo source="...">` URI that triggers an `appinfoDFDLSourceWrong`
    /// schema warning when the `source` attribute does not match the DFDL namespace URI.
    pub appinfo_source_warning: Option<String>,
    /// Deferred element validation error messages queued during schema parsing, deduplicated when
    /// merged across stores via `extend_from` or `override_from`.
    pub validation_errors: Vec<String>,
    /// 1-based XML source line numbers aligned positionally (`1:1` by index) with
    /// `PropertyStore::set_variables`; entries may be `None` when a binding lacks line info.
    pub set_variable_lines: Vec<Option<usize>>,
    /// 1-based XML source line numbers aligned positionally (`1:1` by index) with
    /// `PropertyStore::new_variable_instances`; entries may be `None` when line info is absent.
    pub new_variable_instance_lines: Vec<Option<usize>>,
    /// Interned lexical `(prefix, uri)` namespace environments referenced by `super::keys::NsEnvId`
    /// where a non-zero handle maps to 0-based index `id - 1` (`NsEnvId::INHERITED` uses store scope).
    pub ns_envs: Vec<Vec<(String, String)>>,
    /// Optional per-store binding capacity override (used primarily for deterministic
    /// resource-limit tests) superseding `MAX_COMPILE_PROPERTY_BINDINGS`.
    pub max_bindings_limit: Option<usize>,
    /// `true` if the XSD type resolved to `xs:anyURI`, which Daffodil/DFDL extensions require to
    /// pair with `dfdlx:objectKind="bytes"` for binary BLOB/URI handling.
    pub xsd_any_uri: bool,
    /// `true` if an `<xs:restriction>` simple-type derivation omitted its required `base` attribute.
    pub restriction_missing_base: bool,
    /// `true` if an `<xs:element>` illegally specified both a `type` attribute and an inline
    /// `<xs:simpleType>` or `<xs:complexType>` child element.
    pub type_and_inline_conflict: bool,
    /// `true` if a local `<xs:element>` explicitly specified `form="qualified"`, overriding default
    /// `elementFormDefault="unqualified"` qualification rules.
    pub form_qualified: bool,
    /// `true` if `dfdl:hiddenGroupRef` was supplied in short-form attribute syntax rather than as
    /// a `dfdl:sequence` element annotation.
    pub hidden_group_ref_attr: bool,
    /// `true` if a named `<xs:group>` model group body is a single `<xs:choice>` rather than an
    /// `<xs:sequence>` (used to detect choice group references).
    pub group_is_choice: bool,
    /// `true` if a DFDL annotation appeared directly on an `<xs:group>` declaration instead of on
    /// its inner sequence/choice or referencing `<xs:group ref="...">` site.
    pub group_decl_annotation_warn: bool,
    /// `true` if a DFDL annotation appeared directly on an `<xs:complexType>` declaration rather
    /// than on its model group or enclosing element.
    pub complex_type_annotation_warn: bool,
    /// `true` if the deprecated `daf:parseUnparsePolicy` attribute or element was observed in place
    /// of `dfdlx:parseUnparsePolicy`.
    pub daf_parse_unparse_policy_warn: bool,
    /// `true` if an `<xs:appinfo>` element lacked a `source` attribute during schema annotation
    /// extraction, triggering a schema warning.
    pub appinfo_missing_source_warning: bool,
}

/// Shared read-only empty `PropertyMeta` sentinel returned by `PropertyStore::meta` when a store
/// has `meta: None`.
///
/// Guarantees `EMPTY_META.is_empty() == true` and avoids allocating a `Box<PropertyMeta>` on
/// read-only metadata queries.
pub(crate) static EMPTY_META: PropertyMeta = PropertyMeta::new();

impl PropertyMeta {
    /// Constructs an empty `PropertyMeta` in `const` context with all fields unset, empty, or
    /// `false`.
    ///
    /// Used both to initialize the static `EMPTY_META` sentinel and as the initial value allocated
    /// lazily by `PropertyStore::meta_mut`.
    ///
    /// # Returns
    ///
    /// A `PropertyMeta` whose `is_empty()` returns `true`.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            // Optional document origin, XSD type names, and deferred diagnostic strings.
            doc_key: None,
            target_ns: None,
            element_ref: None,
            source_line: None,
            source_col: None,
            xsd_raw_type: None,
            union_member_types: None,
            union_member_base: None,
            needs_rep_values: None,
            choice_bad_occurs: None,
            appinfo_source_warning: None,
            // Empty diagnostic/line/namespace vectors and no custom binding cap.
            validation_errors: Vec::new(),
            set_variable_lines: Vec::new(),
            new_variable_instance_lines: Vec::new(),
            ns_envs: Vec::new(),
            max_bindings_limit: None,
            // All boolean schema-validation and warning flags cleared by default.
            xsd_any_uri: false,
            restriction_missing_base: false,
            type_and_inline_conflict: false,
            form_qualified: false,
            hidden_group_ref_attr: false,
            group_is_choice: false,
            group_decl_annotation_warn: false,
            complex_type_annotation_warn: false,
            daf_parse_unparse_policy_warn: false,
            appinfo_missing_source_warning: false,
        }
    }

    /// Returns `true` when every metadata field is `None`, `false`, or empty.
    ///
    /// Used by `PropertyStore::is_empty` and `PropertyStore::eq` so an allocated-but-untouched
    /// `Some(Box::new(PropertyMeta::new()))` compares equal to `None`.
    ///
    /// # Returns
    ///
    /// `true` if no optional field, vector, capacity limit, or boolean flag is populated; `false`
    /// otherwise.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        // Check all optional string and 1-based source coordinate fields.
        self.doc_key.is_none()
            && self.target_ns.is_none()
            && self.element_ref.is_none()
            && self.source_line.is_none()
            && self.source_col.is_none()
            && self.xsd_raw_type.is_none()
            && self.union_member_types.is_none()
            && self.union_member_base.is_none()
            && self.needs_rep_values.is_none()
            && self.choice_bad_occurs.is_none()
            && self.appinfo_source_warning.is_none()
            // Check store-local collections, diagnostics, and optional test binding limit.
            && self.validation_errors.is_empty()
            && self.set_variable_lines.is_empty()
            && self.new_variable_instance_lines.is_empty()
            && self.ns_envs.is_empty()
            && self.max_bindings_limit.is_none()
            // Check all boolean XSD validation and compiler warning flags.
            && !self.xsd_any_uri
            && !self.restriction_missing_base
            && !self.type_and_inline_conflict
            && !self.form_qualified
            && !self.hidden_group_ref_attr
            && !self.group_is_choice
            && !self.group_decl_annotation_warn
            && !self.complex_type_annotation_warn
            && !self.daf_parse_unparse_policy_warn
            && !self.appinfo_missing_source_warning
    }

    /// Fills unset metadata fields and flags from `other` (`FillMissing` / `FillMissingExcluding`
    /// extend semantics).
    ///
    /// For each optional scalar field, copies `other`'s value only if `self` is `None` and
    /// `exclude` (when provided) does not also have that field set. Boolean flags are ORed from
    /// `other` unless suppressed by `exclude`. `validation_errors` are appended with deduplication.
    /// Store-local tables (`set_variable_lines`, `new_variable_instance_lines`, `ns_envs`,
    /// `max_bindings_limit`) are intentionally excluded because `PropertyStore` aligns them per
    /// store.
    ///
    /// # Arguments
    ///
    /// * `other` - Source `PropertyMeta` whose populated fields fill gaps in `self`.
    /// * `exclude` - Optional exclusion `PropertyMeta` (from `FillMissingExcluding`); fields
    ///   present or `true` in `exclude` are skipped so already-overridden layers are not refilled.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Precedence)
    pub(crate) fn extend_from(&mut self, other: &Self, exclude: Option<&Self>) {
        // Fill an `Option<T>` field only when locally unset and not blocked by `exclude`.
        macro_rules! fill_opt {
            ($field:ident) => {
                if self.$field.is_none() && exclude.is_none_or(|ex| ex.$field.is_none()) {
                    if let Some(ref val) = other.$field {
                        self.$field = Some(val.clone());
                    }
                }
            };
        }
        // Propagate a boolean flag from `other` unless `exclude` already asserted the flag.
        macro_rules! or_flag {
            ($field:ident) => {
                if other.$field && exclude.is_none_or(|ex| !ex.$field) {
                    self.$field = true;
                }
            };
        }

        // Fill scalar provenance, source coordinates, XSD type names, and deferred warning strings.
        fill_opt!(doc_key);
        fill_opt!(target_ns);
        fill_opt!(element_ref);
        fill_opt!(source_line);
        fill_opt!(source_col);
        fill_opt!(xsd_raw_type);
        fill_opt!(union_member_types);
        fill_opt!(union_member_base);
        fill_opt!(needs_rep_values);
        fill_opt!(choice_bad_occurs);
        fill_opt!(appinfo_source_warning);

        // Merge boolean schema-validation and warning flags monotonically.
        or_flag!(xsd_any_uri);
        or_flag!(restriction_missing_base);
        or_flag!(type_and_inline_conflict);
        or_flag!(form_qualified);
        or_flag!(hidden_group_ref_attr);
        or_flag!(group_is_choice);
        or_flag!(group_decl_annotation_warn);
        or_flag!(complex_type_annotation_warn);
        or_flag!(daf_parse_unparse_policy_warn);
        or_flag!(appinfo_missing_source_warning);

        // Append unseen validation errors in order while preserving deduplication.
        for err in &other.validation_errors {
            if !self.validation_errors.contains(err) {
                self.validation_errors.push(err.clone());
            }
        }
    }

    /// Overwrites metadata fields from `other` (`LocalOverride` semantics).
    ///
    /// Every `Some` optional field in `other` replaces `self`'s value (even if `self` already had
    /// a value), boolean flags are ORed monotonically (`true` sticks), and `validation_errors` are
    /// unioned without duplicates. Store-local tables (`set_variable_lines`,
    /// `new_variable_instance_lines`, `ns_envs`, `max_bindings_limit`) are left untouched.
    ///
    /// # Arguments
    ///
    /// * `other` - Higher-precedence `PropertyMeta` whose populated values override `self`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Precedence)
    pub(crate) fn override_from(&mut self, other: &Self) {
        // Overwrite an `Option<T>` field whenever `other` specifies `Some(...)`.
        macro_rules! over_opt {
            ($field:ident) => {
                if let Some(ref val) = other.$field {
                    self.$field = Some(val.clone());
                }
            };
        }
        // Set a boolean flag if `other` has it enabled; flags never revert from `true` to `false`.
        macro_rules! or_flag {
            ($field:ident) => {
                if other.$field {
                    self.$field = true;
                }
            };
        }

        // Override scalar provenance, source coordinates, XSD type names, and warning messages.
        over_opt!(doc_key);
        over_opt!(target_ns);
        over_opt!(element_ref);
        over_opt!(source_line);
        over_opt!(source_col);
        over_opt!(xsd_raw_type);
        over_opt!(union_member_types);
        over_opt!(union_member_base);
        over_opt!(needs_rep_values);
        over_opt!(choice_bad_occurs);
        over_opt!(appinfo_source_warning);

        // Merge boolean schema-validation and warning flags monotonically.
        or_flag!(xsd_any_uri);
        or_flag!(restriction_missing_base);
        or_flag!(type_and_inline_conflict);
        or_flag!(form_qualified);
        or_flag!(hidden_group_ref_attr);
        or_flag!(group_is_choice);
        or_flag!(group_decl_annotation_warn);
        or_flag!(complex_type_annotation_warn);
        or_flag!(daf_parse_unparse_policy_warn);
        or_flag!(appinfo_missing_source_warning);

        // Union deferred validation errors in order without introducing duplicates.
        for err in &other.validation_errors {
            if !self.validation_errors.contains(err) {
                self.validation_errors.push(err.clone());
            }
        }
    }
}
