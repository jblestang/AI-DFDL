//! XSD Intermediate AST representations for schema compilation.
//!
//! Stores parsed XSD element nodes, type definitions, sequences, choices, and annotation blocks
//! before lower-level DFDL IR graph compilation.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070), [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;

/// Kind of XSD element type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XsdType {
    /// Primitive simple type (e.g., `xs:int`, `xs:string`).
    Simple(DfdlSimpleType),
    /// Inline complex type containing a sequence model group.
    InlineSequence(XsdSequence),
    /// Inline complex type containing a choice model group.
    InlineChoice(XsdChoice),
    /// Named complex type reference.
    Complex(QName),
    /// Complex type with no model group child (invalid per DFDL-14-007R).
    EmptyComplex,
}

/// Parsed XSD Element definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdElement {
    /// Qualified name of the element.
    pub name: QName,
    /// Data type of the element.
    pub elem_type: XsdType,
    /// Declared type name string if specified as an attribute.
    pub type_name: Option<String>,
    /// Minimum occurrences count.
    pub min_occurs: usize,
    /// Maximum occurrences count (`None` means unbounded).
    pub max_occurs: Option<usize>,
    /// Nillable flag.
    pub is_nillable: bool,
    /// Default string value if present.
    pub default_value: Option<String>,
    /// Fixed string value if present.
    pub fixed_value: Option<String>,
    /// Local DFDL property annotation store.
    pub properties: PropertyStore,
}

/// Parsed XSD Sequence model group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdSequence {
    /// Child terms in sequence order.
    pub members: Vec<XsdTerm>,
    /// Local DFDL property annotation store.
    pub properties: PropertyStore,
}

/// Parsed XSD Choice model group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdChoice {
    /// Alternative terms in choice group.
    pub options: Vec<XsdTerm>,
    /// Local DFDL property annotation store.
    pub properties: PropertyStore,
}

/// Individual term inside an XSD model group.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum XsdTerm {
    /// Element declaration item.
    Element(XsdElement),
    /// Sequence group container.
    Sequence(XsdSequence),
    /// Choice group container.
    Choice(XsdChoice),
    /// Named model group reference (`<xs:group ref="...">`).
    GroupRef(QName, PropertyStore),
}

/// Strongly-typed 32-bit identifier referencing an [`XsdTerm`] stored in an [`XsdArena`].
///
/// Using a compact 32-bit index reduces memory footprint on 64-bit architectures
/// compared to direct pointers or `Box` allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TermId(pub u32);

impl core::fmt::Display for TermId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Term#{}", self.0)
    }
}

/// Linear contiguous arena storage for XSD terms (§RUST-SCH-03).
///
/// Stores [`XsdTerm`] instances in a flat contiguous vector indexed by [`TermId`],
/// mitigating heap fragmentation and cache-miss overhead during schema lowering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XsdArena {
    /// Contiguous storage buffer for all allocated terms.
    terms: Vec<XsdTerm>,
}

impl XsdArena {
    /// Creates an empty arena with default initial capacity.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self { terms: Vec::new() }
    }

    /// Creates an empty arena with the specified pre-allocated capacity.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            terms: Vec::with_capacity(capacity),
        }
    }

    /// Allocates an [`XsdTerm`] into the arena and returns its unique [`TermId`].
    pub fn alloc(&mut self, term: XsdTerm) -> TermId {
        let idx = self.terms.len() as u32;
        self.terms.push(term);
        TermId(idx)
    }

    /// Returns a shared reference to the term associated with the given [`TermId`],
    /// or `None` if the id is out of bounds.
    #[inline]
    #[must_use]
    pub fn get(&self, id: TermId) -> Option<&XsdTerm> {
        self.terms.get(id.0 as usize)
    }

    /// Returns a mutable reference to the term associated with the given [`TermId`],
    /// or `None` if the id is out of bounds.
    #[inline]
    #[must_use]
    pub fn get_mut(&mut self, id: TermId) -> Option<&mut XsdTerm> {
        self.terms.get_mut(id.0 as usize)
    }

    /// Returns the total number of terms currently allocated in the arena.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// Returns `true` if no terms are allocated in the arena.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Returns an iterator over all allocated terms alongside their [`TermId`].
    pub fn iter(&self) -> impl Iterator<Item = (TermId, &XsdTerm)> {
        self.terms
            .iter()
            .enumerate()
            .map(|(idx, term)| (TermId(idx as u32), term))
    }
}


/// Parsed DFDL Variable Definition declaration (§7.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfdlVariableDef {
    /// Qualified name of the variable.
    pub name: QName,
    /// Simple type of the variable.
    pub var_type: DfdlSimpleType,
    /// Optional default value string.
    pub default_value: Option<String>,
    /// Variable direction (§7.6).
    pub direction: dfdl_core::expr::variables::VariableDirection,
    /// Whether external invocation bindings are permitted (`dfdl:defineVariable/@external`, default `false`).
    pub external: bool,
}

/// Parsed DFDL SetVariable statement (§7.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfdlSetVariable {
    /// Qualified name of target variable to set.
    pub var_name: QName,
    /// Expression or literal value string.
    pub value_expr: String,
}

/// Named simple type declaration in an XSD schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdNamedSimpleType {
    /// Qualified name of the simple type.
    pub name: QName,
    /// Base XSD type.
    pub xsd_type: XsdType,
    /// Direct properties explicitly specified on `<xs:simpleType>`.
    pub local_props: PropertyStore,
    /// Effective properties including inherited `dfdl:format` defaults from its defining schema.
    pub effective_props: PropertyStore,
}

#[derive(Debug, Clone)]
enum IndexSlot {
    One(usize),
    Many(Vec<usize>),
}

/// Secondary local-name index over a `Vec` in [`XsdSchema`].
/// Falls back to linear scan when callers push directly to the public `Vec`
/// without calling `push_*` / `rebuild_indices`.
#[derive(Debug, Clone, Default)]
struct NameIndex {
    indexed_len: usize,
    by_local: BTreeMap<String, IndexSlot>,
}

impl PartialEq for NameIndex {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for NameIndex {}

impl NameIndex {
    fn push(&mut self, local_name: &str, idx: usize) {
        self.indexed_len = self.indexed_len.max(idx.saturating_add(1));
        if let Some(slot) = self.by_local.get_mut(local_name) {
            match slot {
                IndexSlot::One(prev) => {
                    let prev_idx = *prev;
                    *slot = IndexSlot::Many(alloc::vec![prev_idx, idx]);
                }
                IndexSlot::Many(vec) => vec.push(idx),
            }
        } else {
            self.by_local.insert(String::from(local_name), IndexSlot::One(idx));
        }
    }

    fn rebuild<'a, I>(&mut self, names: I)
    where
        I: Iterator<Item = &'a str>,
    {
        self.by_local.clear();
        self.indexed_len = 0;
        for (idx, name) in names.enumerate() {
            self.push(name, idx);
        }
    }

    fn find_with_idx<'a, T, F>(
        &self,
        slice: &'a [T],
        local_name: &str,
        pred: F,
    ) -> Option<(usize, &'a T)>
    where
        F: Fn(&T) -> bool,
    {
        if self.indexed_len == slice.len() {
            let slot = self.by_local.get(local_name)?;
            return match slot {
                IndexSlot::One(idx) => slice.get(*idx).filter(|item| pred(item)).map(|item| (*idx, item)),
                IndexSlot::Many(indices) => indices
                    .iter()
                    .find_map(|&idx| slice.get(idx).filter(|item| pred(item)).map(|item| (idx, item))),
            };
        }
        slice.iter().enumerate().find(|(_, item)| pred(item))
    }
}

/// Root parsed XSD Schema container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XsdSchema {
    /// Target namespace URI if declared.
    pub target_namespace: Option<String>,
    /// Global DFDL format annotation property store.
    pub global_format: PropertyStore,
    /// Global element declarations.
    pub top_level_elements: Vec<XsdElement>,
    /// Named model groups (`<xs:group name="...">`).
    pub named_groups: Vec<(QName, XsdSequence)>,
    /// Table of named complex type declarations (`<xs:complexType name="...">`).
    pub named_complex_types: Vec<(QName, XsdType)>,
    /// Table of named simple type declarations (`<xs:simpleType name="...">`).
    pub named_simple_types: Vec<XsdNamedSimpleType>,
    /// Table of global format definitions (`<dfdl:defineFormat>`).
    pub defined_formats: Vec<(QName, PropertyStore)>,
    /// Table of declared DFDL escape schemes (`<dfdl:defineEscapeScheme>`).
    pub defined_escape_schemes: Vec<(QName, PropertyStore)>,
    /// Table of declared DFDL variables (`<dfdl:defineVariable>`).
    pub defined_variables: Vec<DfdlVariableDef>,
    /// Namespace prefixes mapped to <http://www.w3.org/2001/XMLSchema>.
    pub xsd_prefixes: Vec<String>,
    /// Whether local elements are qualified by default (elementFormDefault="qualified").
    pub element_form_default: bool,
    /// Resolved document-level default formats keyed by target namespace.
    pub doc_formats: Vec<(Option<String>, PropertyStore)>,
    /// Document key (`__doc:...`) of the root XSD document, isolating root `<dfdl:format>` from imports/includes.
    pub root_doc_key: Option<String>,
    /// Deferred XSD schema-document validation errors collected during parsing.
    pub validation_errors: Vec<String>,
    /// Schema definition warnings collected during document parsing.
    pub warnings: Vec<String>,
    /// Duplicate definitions collected across merged schemas: `(local_name, error_message, is_format)`.
    pub duplicate_defs: Vec<(String, String, bool)>,
    /// Whether a top-level `<dfdl:format>` annotation has been seen in this schema document.
    pub has_schema_format: bool,
    named_groups_index: NameIndex,
    named_complex_types_index: NameIndex,
    named_simple_types_index: NameIndex,
    defined_formats_index: NameIndex,
    defined_variables_index: NameIndex,
}

impl Default for XsdSchema {
    fn default() -> Self {
        Self {
            target_namespace: None,
            global_format: PropertyStore::new(),
            top_level_elements: Vec::new(),
            named_groups: Vec::new(),
            named_complex_types: Vec::new(),
            named_simple_types: Vec::new(),
            defined_formats: Vec::new(),
            defined_escape_schemes: Vec::new(),
            defined_variables: Vec::new(),
            xsd_prefixes: alloc::vec![String::from("xs"), String::from("xsd")],
            element_form_default: false,
            doc_formats: Vec::new(),
            root_doc_key: None,
            validation_errors: Vec::new(),
            warnings: Vec::new(),
            duplicate_defs: Vec::new(),
            has_schema_format: false,
            named_groups_index: NameIndex::default(),
            named_complex_types_index: NameIndex::default(),
            named_simple_types_index: NameIndex::default(),
            defined_formats_index: NameIndex::default(),
            defined_variables_index: NameIndex::default(),
        }
    }
}

impl XsdSchema {
    /// Looks up the file-local default `<dfdl:format>` for a schema node, strictly scoped
    /// by per-file `PropertyMeta::doc_key` when present (so files without `<dfdl:format>` never
    /// inherit another document's format), falling back to `PropertyMeta::target_ns` or
    /// `parent_props` metadata only for synthetic untagged AST nodes.
    pub fn doc_format_for(
        &self,
        local_props: &PropertyStore,
        parent_props: &PropertyStore,
    ) -> Option<&PropertyStore> {
        if let Some(doc_key) = local_props.meta().doc_key.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref() == Some(doc_key))
                .map(|(_, f)| f);
        }
        if let Some(tns) = local_props.meta().target_ns.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref().unwrap_or("") == tns)
                .map(|(_, f)| f);
        }
        let fallback_key = parent_props
            .meta()
            .doc_key
            .as_deref()
            .or(parent_props.meta().target_ns.as_deref())?;
        self.doc_formats
            .iter()
            .find(|(n, _)| n.as_deref().unwrap_or("") == fallback_key)
            .map(|(_, f)| f)
    }

    /// Rebuilds all secondary lookup indices from the current schema vectors.
    pub fn rebuild_indices(&mut self) {
        self.named_groups_index
            .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        self.named_complex_types_index
            .rebuild(self.named_complex_types.iter().map(|(q, _)| q.local_name.as_str()));
        self.named_simple_types_index
            .rebuild(self.named_simple_types.iter().map(|st| st.name.local_name.as_str()));
        self.defined_formats_index
            .rebuild(self.defined_formats.iter().map(|(q, _)| q.local_name.as_str()));
        self.defined_variables_index
            .rebuild(self.defined_variables.iter().map(|v| v.name.local_name.as_str()));
    }

    fn ensure_groups_synced(&mut self) {
        if self.named_groups_index.indexed_len != self.named_groups.len() {
            self.named_groups_index
                .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        }
    }

    fn ensure_complex_types_synced(&mut self) {
        if self.named_complex_types_index.indexed_len != self.named_complex_types.len() {
            self.named_complex_types_index
                .rebuild(self.named_complex_types.iter().map(|(q, _)| q.local_name.as_str()));
        }
    }

    fn ensure_simple_types_synced(&mut self) {
        if self.named_simple_types_index.indexed_len != self.named_simple_types.len() {
            self.named_simple_types_index
                .rebuild(self.named_simple_types.iter().map(|st| st.name.local_name.as_str()));
        }
    }

    fn ensure_formats_synced(&mut self) {
        if self.defined_formats_index.indexed_len != self.defined_formats.len() {
            self.defined_formats_index
                .rebuild(self.defined_formats.iter().map(|(q, _)| q.local_name.as_str()));
        }
    }

    fn ensure_variables_synced(&mut self) {
        if self.defined_variables_index.indexed_len != self.defined_variables.len() {
            self.defined_variables_index
                .rebuild(self.defined_variables.iter().map(|v| v.name.local_name.as_str()));
        }
    }

    /// Appends a named group and updates the secondary lookup index.
    pub fn push_named_group(&mut self, name: QName, seq: XsdSequence) {
        self.ensure_groups_synced();
        let idx = self.named_groups.len();
        self.named_groups_index.push(&name.local_name, idx);
        self.named_groups.push((name, seq));
    }

    /// Appends a named complex type and updates the secondary lookup index.
    pub fn push_named_complex_type(&mut self, name: QName, ty: XsdType) {
        self.ensure_complex_types_synced();
        let idx = self.named_complex_types.len();
        self.named_complex_types_index.push(&name.local_name, idx);
        self.named_complex_types.push((name, ty));
    }

    /// Appends a named simple type and updates the secondary lookup index.
    pub fn push_named_simple_type(&mut self, st: XsdNamedSimpleType) {
        self.ensure_simple_types_synced();
        let idx = self.named_simple_types.len();
        self.named_simple_types_index.push(&st.name.local_name, idx);
        self.named_simple_types.push(st);
    }

    /// Appends a defined format and updates the secondary lookup index.
    pub fn push_defined_format(&mut self, name: QName, store: PropertyStore) {
        self.ensure_formats_synced();
        let idx = self.defined_formats.len();
        self.defined_formats_index.push(&name.local_name, idx);
        self.defined_formats.push((name, store));
    }

    /// Appends a defined variable and updates the secondary lookup index.
    pub fn push_defined_variable(&mut self, var: DfdlVariableDef) {
        self.ensure_variables_synced();
        let idx = self.defined_variables.len();
        self.defined_variables_index.push(&var.name.local_name, idx);
        self.defined_variables.push(var);
    }

    /// Indexed lookup for a named group by local name.
    pub fn find_named_group_by_local(&self, local: &str) -> Option<&(QName, XsdSequence)> {
        self.named_groups_index
            .find_with_idx(&self.named_groups, local, |(q, _)| q.local_name == local)
            .map(|(_, item)| item)
    }

    /// Indexed lookup for a named complex type by local name.
    pub fn find_named_complex_type_by_local(&self, local: &str) -> Option<&(QName, XsdType)> {
        self.named_complex_types_index
            .find_with_idx(&self.named_complex_types, local, |(q, _)| q.local_name == local)
            .map(|(_, item)| item)
    }

    /// Indexed lookup for a named complex type matching optional namespace and local name.
    ///
    /// When `ns` is `Some(target_ns)`, falls back only to no-namespace (`None`) chameleon
    /// definitions — never to a type declared in a different explicit namespace.
    pub fn find_named_complex_type(&self, ns: Option<&str>, local: &str) -> Option<&(QName, XsdType)> {
        if let Some(target_ns) = ns {
            if let Some((_, found)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                local,
                |(q, _)| q.namespace.as_deref() == Some(target_ns) && q.local_name == local,
            ) {
                return Some(found);
            }
            return self
                .named_complex_types_index
                .find_with_idx(&self.named_complex_types, local, |(q, _)| {
                    q.namespace.is_none() && q.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_complex_type_by_local(local)
    }

    /// Indexed lookup for a named simple type by local name.
    pub fn find_named_simple_type_by_local(&self, local: &str) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, local, |st| st.name.local_name == local)
            .map(|(_, item)| item)
    }

    /// Indexed lookup for a named simple type matching optional namespace and local name.
    ///
    /// When `ns` is `Some(target_ns)`, falls back only to no-namespace (`None`) chameleon
    /// definitions — never to a type declared in a different explicit namespace.
    pub fn find_named_simple_type(&self, ns: Option<&str>, local: &str) -> Option<&XsdNamedSimpleType> {
        if let Some(target_ns) = ns {
            if let Some((_, found)) = self.named_simple_types_index.find_with_idx(
                &self.named_simple_types,
                local,
                |st| st.name.namespace.as_deref() == Some(target_ns) && st.name.local_name == local,
            ) {
                return Some(found);
            }
            return self
                .named_simple_types_index
                .find_with_idx(&self.named_simple_types, local, |st| {
                    st.name.namespace.is_none() && st.name.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_simple_type_by_local(local)
    }

    /// Indexed lookup for a named simple type matching a parsed `QName`.
    pub fn find_named_simple_type_qname(&self, qname: &QName) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, &qname.local_name, |st| {
                st.name.matches(qname)
            })
            .map(|(_, item)| item)
    }

    /// Merges another parsed schema into this schema (for includes and imports),
    /// returning the first duplicate definition error if any conflicts were detected.
    pub fn merge(&mut self, other: Self) -> DFDLResult<()> {
        self.merge_collecting_conflicts(other);
        if let Some((_, msg, _)) = self.duplicate_defs.first() {
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
        }
        Ok(())
    }

    /// Merges another parsed schema into this schema while collecting all duplicate
    /// definition conflicts in `self.duplicate_defs` instead of stopping on the first conflict.
    pub fn merge_collecting_conflicts(&mut self, other: Self) {
        self.validation_errors.extend(other.validation_errors);
        self.warnings.extend(other.warnings);
        self.duplicate_defs.extend(other.duplicate_defs);

        for (ns, fmt) in other.doc_formats {
            if !self.doc_formats.iter().any(|(n, _)| n == &ns) {
                self.doc_formats.push((ns, fmt));
            }
        }

        self.rebuild_indices();
        for (fmt_name, fmt_store) in other.defined_formats {
            if self
                .defined_formats_index
                .find_with_idx(&self.defined_formats, &fmt_name.local_name, |(n, _)| {
                    n == &fmt_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for {}",
                    fmt_name.local_name
                );
                self.duplicate_defs
                    .push((fmt_name.local_name.clone(), msg, true));
            } else {
                self.push_defined_format(fmt_name, fmt_store);
            }
        }

        for (es_name, es_store) in other.defined_escape_schemes {
            if self
                .defined_escape_schemes
                .iter()
                .any(|(n, _)| n == &es_name)
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for escapeScheme {}",
                    es_name.local_name
                );
                self.duplicate_defs
                    .push((es_name.local_name.clone(), msg, true));
            } else {
                self.defined_escape_schemes.push((es_name, es_store));
            }
        }

        let same_doc = |a: &PropertyStore, b: &PropertyStore| -> bool {
            match (a.meta().doc_key.as_deref(), b.meta().doc_key.as_deref()) {
                (Some(ka), Some(kb)) => ka == kb,
                _ => false,
            }
        };

        for elem in other.top_level_elements {
            let is_ref = elem.properties.meta().element_ref.is_some()
                || elem.properties.get_property("ref").is_some();
            if let Some(existing_idx) = self
                .top_level_elements
                .iter()
                .position(|e| e.name == elem.name)
            {
                let existing_elem = self.top_level_elements.get(existing_idx);
                let existing_is_ref = existing_elem
                    .map(|e| {
                        e.properties.meta().element_ref.is_some()
                            || e.properties.get_property("ref").is_some()
                    })
                    .unwrap_or(false);
                let is_same_doc_identical = existing_elem.is_some_and(|e| {
                    e == &elem && same_doc(&e.properties, &elem.properties)
                });
                if !is_ref && !existing_is_ref && !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        elem.name.local_name
                    );
                    self.duplicate_defs
                        .push((elem.name.local_name.clone(), msg, false));
                }
                if existing_is_ref && !is_ref {
                    if let Some(slot) = self.top_level_elements.get_mut(existing_idx) {
                        *slot = elem;
                    }
                }
            } else {
                self.top_level_elements.push(elem);
            }
        }
        for (gname, seq) in other.named_groups {
            if let Some((_, existing)) = self.named_groups_index.find_with_idx(
                &self.named_groups,
                &gname.local_name,
                |(n, _)| n == &gname,
            ) {
                if !(existing.1 == seq && same_doc(&existing.1.properties, &seq.properties)) {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        gname.local_name
                    );
                    self.duplicate_defs
                        .push((gname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_group(gname, seq);
            }
        }
        for (ctname, ct) in other.named_complex_types {
            if let Some((_, existing)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                &ctname.local_name,
                |(n, _)| n == &ctname,
            ) {
                fn props_of(t: &XsdType) -> Option<&PropertyStore> {
                    match t {
                        XsdType::InlineSequence(s) => Some(&s.properties),
                        XsdType::InlineChoice(c) => Some(&c.properties),
                        _ => None,
                    }
                }
                let is_same_doc_identical = existing.1 == ct
                    && matches!(
                        (props_of(&existing.1), props_of(&ct)),
                        (Some(pa), Some(pb)) if same_doc(pa, pb)
                    );
                if !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        ctname.local_name
                    );
                    self.duplicate_defs
                        .push((ctname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_complex_type(ctname, ct);
            }
        }
        for other_st in other.named_simple_types {
            let mut eff_props = other_st.effective_props;
            for binding in other.global_format.bindings() {
                if eff_props.get_property(&binding.key).is_none() {
                    let _ = eff_props.set_property(&binding.key, &binding.value);
                }
            }
            if let Some((_, existing)) = self.named_simple_types_index.find_with_idx(
                &self.named_simple_types,
                &other_st.name.local_name,
                |st| st.name == other_st.name,
            ) {
                if !(existing.xsd_type == other_st.xsd_type
                    && existing.local_props == other_st.local_props
                    && same_doc(&existing.local_props, &other_st.local_props))
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        other_st.name.local_name
                    );
                    self.duplicate_defs
                        .push((other_st.name.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_simple_type(XsdNamedSimpleType {
                    name: other_st.name,
                    xsd_type: other_st.xsd_type,
                    local_props: other_st.local_props,
                    effective_props: eff_props,
                });
            }
        }
        for var in other.defined_variables {
            if self
                .defined_variables_index
                .find_with_idx(&self.defined_variables, &var.name.local_name, |v| {
                    v.name.namespace == var.name.namespace && v.name.local_name == var.name.local_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for variable {}",
                    var.name.local_name
                );
                self.duplicate_defs
                    .push((var.name.local_name.clone(), msg, false));
            } else {
                self.push_defined_variable(var);
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    /// Verifies XsdSchema default properties and merge operations without conflicts.
    #[test]
    fn test_xsd_schema_merge_success() {
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();

        let mut fmt1 = PropertyStore::new();
        fmt1.set_property("initiator", "[").unwrap();
        s1.defined_formats.push((QName::local("fmt1"), fmt1));

        let mut fmt2 = PropertyStore::new();
        fmt2.set_property("terminator", "]").unwrap();
        s2.defined_formats.push((QName::local("fmt2"), fmt2));

        let mut es = PropertyStore::new();
        es.set_property("escapeCharacter", "/").unwrap();
        s2.defined_escape_schemes.push((QName::local("es1"), es));

        s1.defined_variables.push(DfdlVariableDef {
            name: QName::local("v1"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
        });

        s2.defined_variables.push(DfdlVariableDef {
            name: QName::local("v2"),
            var_type: DfdlSimpleType::Int,
            default_value: Some("42".into()),
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
        });

        // Test ref element replacement by concrete element definition
        let mut ref_props = PropertyStore::new();
        ref_props.meta_mut().element_ref = Some(String::from("true"));
        s1.top_level_elements.push(XsdElement {
            name: QName::local("refElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: ref_props,
        });

        s2.top_level_elements.push(XsdElement {
            name: QName::local("refElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });

        assert!(s1.merge(s2).is_ok());
        assert_eq!(s1.defined_formats.len(), 2);
        assert_eq!(s1.defined_escape_schemes.len(), 1);
        let v2 = s1.defined_variables.iter().find(|v| v.name.local_name == "v2").unwrap();
        assert_eq!(v2.var_type, DfdlSimpleType::Int);
        assert_eq!(v2.default_value.as_deref(), Some("42"));
        let elem = s1.top_level_elements.iter().find(|e| e.name.local_name == "refElem").unwrap();
        assert_eq!(elem.elem_type, XsdType::Simple(DfdlSimpleType::Int));
    }

    /// Verifies XsdSchema::merge conflict detections for duplicate groups, types, and elements.
    #[test]
    fn test_xsd_schema_merge_conflicts() {
        // Duplicate conflicting named group
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();
        let qn_grp = QName::local("grp");
        s1.named_groups.push((
            qn_grp.clone(),
            XsdSequence {
                members: alloc::vec![XsdTerm::GroupRef(QName::local("m1"), PropertyStore::new())],
                properties: PropertyStore::new(),
            },
        ));
        s2.named_groups.push((
            qn_grp,
            XsdSequence {
                members: alloc::vec![XsdTerm::GroupRef(QName::local("m2"), PropertyStore::new())],
                properties: PropertyStore::new(),
            },
        ));
        assert!(s1.merge(s2).is_err());

        // Duplicate conflicting named complex type
        let mut s3 = XsdSchema::default();
        let mut s4 = XsdSchema::default();
        let qn_ct = QName::local("ct");
        s3.named_complex_types.push((qn_ct.clone(), XsdType::Simple(DfdlSimpleType::Int)));
        s4.named_complex_types.push((qn_ct, XsdType::Simple(DfdlSimpleType::String)));
        assert!(s3.merge(s4).is_err());

        // Duplicate conflicting named simple type
        let mut s5 = XsdSchema::default();
        let mut s6 = XsdSchema::default();
        let qn_st = QName::local("st");
        s5.named_simple_types.push(XsdNamedSimpleType {
            name: qn_st.clone(),
            xsd_type: XsdType::Simple(DfdlSimpleType::Int),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        s6.named_simple_types.push(XsdNamedSimpleType {
            name: qn_st,
            xsd_type: XsdType::Simple(DfdlSimpleType::String),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        assert!(s5.merge(s6).is_err());

        // Duplicate conflicting top-level element
        let mut s7 = XsdSchema::default();
        let mut s8 = XsdSchema::default();
        let qn_el = QName::local("elem");
        s7.top_level_elements.push(XsdElement {
            name: qn_el.clone(),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        s8.top_level_elements.push(XsdElement {
            name: qn_el,
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        assert!(s7.merge(s8).is_err());

        // Successful merge of new complex type, simple type with global format propagation, and variable
        let mut s_base = XsdSchema::default();
        let mut s_new = XsdSchema::default();
        s_new.global_format.set_property("byteOrder", "bigEndian").unwrap();
        s_new.named_complex_types.push((QName::local("newCt"), XsdType::Simple(DfdlSimpleType::Int)));
        s_new.named_simple_types.push(XsdNamedSimpleType {
            name: QName::local("newSt"),
            xsd_type: XsdType::Simple(DfdlSimpleType::String),
            local_props: PropertyStore::new(),
            effective_props: PropertyStore::new(),
        });
        s_new.defined_variables.push(DfdlVariableDef {
            name: QName::local("newVar"),
            var_type: DfdlSimpleType::Int,
            default_value: Some("42".into()),
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
        });

        assert!(s_base.merge(s_new).is_ok());
        assert_eq!(s_base.named_complex_types.len(), 1);
        assert_eq!(s_base.named_simple_types.len(), 1);
        assert_eq!(s_base.named_simple_types[0].effective_props.get_property("byteOrder"), Some("bigEndian"));
        assert_eq!(s_base.defined_variables.len(), 1);
    }

    /// Verifies XsdArena linear allocation, index lookup, and iteration behavior (§RUST-SCH-03).
    #[test]
    fn test_xsd_arena_allocation_and_indexing() {
        let mut arena = XsdArena::with_capacity(4);
        assert!(arena.is_empty());
        assert_eq!(arena.len(), 0);

        let elem_term = XsdTerm::Element(XsdElement {
            name: QName::local("root"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        let seq_term = XsdTerm::Sequence(XsdSequence {
            members: Vec::new(),
            properties: PropertyStore::new(),
        });

        let id0 = arena.alloc(elem_term);
        let id1 = arena.alloc(seq_term);

        assert_eq!(id0, TermId(0));
        assert_eq!(id1, TermId(1));
        assert_eq!(arena.len(), 2);
        assert!(!arena.is_empty());

        assert!(matches!(arena.get(id0), Some(XsdTerm::Element(_))));
        assert!(matches!(arena.get(id1), Some(XsdTerm::Sequence(_))));
        assert!(arena.get(TermId(99)).is_none());

        assert_eq!(alloc::format!("{}", id0), "Term#0");

        // Safe mutable lookup check
        assert!(arena.get_mut(id0).is_some());

        // Iterator check
        let terms: Vec<(TermId, &XsdTerm)> = arena.iter().collect();
        assert_eq!(terms.len(), 2);
        assert_eq!(terms[0].0, TermId(0));
        assert_eq!(terms[1].0, TermId(1));
    }

    #[test]
    fn test_xsd_schema_merge_collecting_conflicts() {
        let mut s1 = XsdSchema::default();
        let mut s2 = XsdSchema::default();

        let mut fmt1 = PropertyStore::new();
        fmt1.set_property("separator", "|").unwrap();
        s1.defined_formats.push((QName::local("pipes"), fmt1.clone()));
        s2.defined_formats.push((QName::local("pipes"), fmt1));

        s1.top_level_elements.push(XsdElement {
            name: QName::local("vagueElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::Int),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });
        s2.top_level_elements.push(XsdElement {
            name: QName::local("vagueElem"),
            elem_type: XsdType::Simple(DfdlSimpleType::String),
            type_name: None,
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
            fixed_value: None,
            properties: PropertyStore::new(),
        });

        s1.merge_collecting_conflicts(s2);
        assert_eq!(s1.duplicate_defs.len(), 2);
        assert!(s1.duplicate_defs.iter().any(|(n, _, is_fmt)| n == "pipes" && *is_fmt));
        assert!(s1.duplicate_defs.iter().any(|(n, _, is_fmt)| n == "vagueElem" && !*is_fmt));

        // Duplicate variable and escapeScheme across merged schemas must record conflicts.
        let mut d1 = XsdSchema::default();
        let mut d2 = XsdSchema::default();
        d1.defined_escape_schemes.push((QName::local("esDup"), PropertyStore::new()));
        d2.defined_escape_schemes.push((QName::local("esDup"), PropertyStore::new()));
        d1.defined_variables.push(DfdlVariableDef {
            name: QName::local("varDup"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
        });
        d2.defined_variables.push(DfdlVariableDef {
            name: QName::local("varDup"),
            var_type: DfdlSimpleType::String,
            default_value: None,
            direction: dfdl_core::expr::variables::VariableDirection::Both,
            external: false,
        });
        d1.merge_collecting_conflicts(d2);
        assert!(d1.duplicate_defs.iter().any(|(n, _, is_fmt)| n == "esDup" && *is_fmt));
        assert!(d1.duplicate_defs.iter().any(|(n, _, is_fmt)| n == "varDup" && !*is_fmt));
    }
}


