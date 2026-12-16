//! Compiler-internal element/type metadata previously smuggled as `"__dfdl_*"` sentinel keys
//! through [`super::PropertyStore`].
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

/// Typed compiler-internal metadata associated with a [`super::PropertyStore`].
///
/// Replaces all synthetic `"__dfdl_*"` string keys so untrusted user XSD attributes can never
/// collide with or forge internal compiler state, and avoids per-key string lookups and formatting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyMeta {
    /// Document origin key (`__doc:...`) stamped during schema loading.
    pub doc_key: Option<String>,
    /// Enclosing document `targetNamespace` (`""` for targetless schemas).
    pub target_ns: Option<String>,
    /// Raw `ref="..."` QName on `<xs:element ref=...>`.
    pub element_ref: Option<String>,
    /// 1-based XML source line where this element was declared.
    pub source_line: Option<usize>,
    /// 1-based XML source column where this element was declared.
    pub source_col: Option<usize>,
    /// Raw XSD local base/type name (e.g. `"decimal"`, `"integer"`, `"anyURI"`).
    pub xsd_raw_type: Option<String>,
    /// Whitespace-separated `xs:union/@memberTypes` raw attribute.
    pub union_member_types: Option<String>,
    /// Fallback union member base type name when forward/indirect resolution failed.
    pub union_member_base: Option<String>,
    /// `dfdlx:repType` name requiring explicit `dfdlx:repValues` / `dfdlx:repValueRanges`.
    pub needs_rep_values: Option<String>,
    /// Disallowed `minOccurs`/`maxOccurs` attribute name encountered on `<xs:choice>`.
    pub choice_bad_occurs: Option<String>,
    /// Offending `<xs:appinfo source="...">` URI triggering an `appinfoDFDLSourceWrong` warning.
    pub appinfo_source_warning: Option<String>,
    /// Deferred element validation error messages queued during schema parsing.
    pub validation_errors: Vec<String>,
    /// 1-based XML source line numbers aligned positionally with `PropertyStore::set_variables`.
    pub set_variable_lines: Vec<Option<usize>>,
    /// 1-based XML source line numbers aligned positionally with `PropertyStore::new_variable_instances`.
    pub new_variable_instance_lines: Vec<Option<usize>>,
    /// Interned lexical namespace environments referenced by [`super::keys::NsEnvId`] (1-based index = id - 1).
    pub ns_envs: Vec<Vec<(String, String)>>,
    /// Optional per-store binding capacity override (used primarily for deterministic resource-limit tests).
    pub max_bindings_limit: Option<usize>,
    /// True if type resolved to `xs:anyURI` requiring `dfdlx:objectKind="bytes"`.
    pub xsd_any_uri: bool,
    /// True if `<xs:restriction>` lacked a `base` attribute.
    pub restriction_missing_base: bool,
    /// True if `<xs:element>` specified both a `type` attribute and an inline type child.
    pub type_and_inline_conflict: bool,
    /// True if local element explicitly specified `form="qualified"`.
    pub form_qualified: bool,
    /// True if `dfdl:hiddenGroupRef` was supplied as a short-form attribute.
    pub hidden_group_ref_attr: bool,
    /// True if named `xs:group` body is a single `xs:choice`.
    pub group_is_choice: bool,
    /// True if a DFDL annotation appeared directly on an `xs:group` declaration.
    pub group_decl_annotation_warn: bool,
    /// True if a DFDL annotation appeared directly on an `xs:complexType` declaration.
    pub complex_type_annotation_warn: bool,
    /// True if deprecated `daf:parseUnparsePolicy` attribute/element was observed.
    pub daf_parse_unparse_policy_warn: bool,
    /// True if `<xs:appinfo>` was missing its `source` attribute.
    pub appinfo_missing_source_warning: bool,
}

/// Shared read-only empty [`PropertyMeta`] instance returned when a store has no allocated metadata.
pub(crate) static EMPTY_META: PropertyMeta = PropertyMeta::new();

impl PropertyMeta {
    /// Constructs an empty [`PropertyMeta`] in const context.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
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
            validation_errors: Vec::new(),
            set_variable_lines: Vec::new(),
            new_variable_instance_lines: Vec::new(),
            ns_envs: Vec::new(),
            max_bindings_limit: None,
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

    /// Returns `true` when every metadata field is unset/false/empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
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
            && self.validation_errors.is_empty()
            && self.set_variable_lines.is_empty()
            && self.new_variable_instance_lines.is_empty()
            && self.ns_envs.is_empty()
            && self.max_bindings_limit.is_none()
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

    /// Fills unset metadata fields and flags from `other` (`extend` semantics).
    pub(crate) fn extend_from(&mut self, other: &Self, exclude: Option<&Self>) {
        macro_rules! fill_opt {
            ($field:ident) => {
                if self.$field.is_none() && exclude.is_none_or(|ex| ex.$field.is_none()) {
                    if let Some(ref val) = other.$field {
                        self.$field = Some(val.clone());
                    }
                }
            };
        }
        macro_rules! or_flag {
            ($field:ident) => {
                if other.$field && exclude.is_none_or(|ex| !ex.$field) {
                    self.$field = true;
                }
            };
        }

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

        for err in &other.validation_errors {
            if !self.validation_errors.contains(err) {
                self.validation_errors.push(err.clone());
            }
        }
    }

    /// Overwrites metadata fields from `other` (`override_with` semantics).
    pub(crate) fn override_from(&mut self, other: &Self) {
        macro_rules! over_opt {
            ($field:ident) => {
                if let Some(ref val) = other.$field {
                    self.$field = Some(val.clone());
                }
            };
        }
        macro_rules! or_flag {
            ($field:ident) => {
                if other.$field {
                    self.$field = true;
                }
            };
        }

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

        for err in &other.validation_errors {
            if !self.validation_errors.contains(err) {
                self.validation_errors.push(err.clone());
            }
        }
    }
}
