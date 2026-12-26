//! `dfdl-schema`: XSD and DFDL 1.0 Schema Compiler crate.
//!
//! Transforms XML Schema 1.0 documents enriched with DFDL 1.0 annotations into executable
//! `dfdl_hir::ir::CompiledSchema` HIR and `dfdl_sir::SemanticSchema` IR.
//! Operates strictly under `#![no_std]` + `alloc` and is panic-free by design, returning
//! structured `DFDLError` diagnostics for malformed XML, schema definition errors, and
//! resource-limit violations.
//!
//! # Architecture Role
//!
//! The compiler splits schema ingestion into four cooperating modules:
//! - `annotation`: extracts `dfdl:*`, `dfdlx:*`, and `daf:*` attributes and `<dfdl:property>`
//!   elements while enforcing DFDL subset rules and early facet checks.
//! - `xsd_ast`: stores parsed `<xs:schema>` components (`XsdElement`, `XsdSequence`,
//!   `XsdChoice`, `XsdType`, named formats, and variables) in arena-friendly structures.
//! - `resolver`: abstracts external schema retrieval for `<xs:include>` and `<xs:import>`,
//!   providing `NullResolver`, `MapResolver`, `CachingResolver`, and built-in Daffodil formats.
//! - `compiler`: orchestrates streaming XML parsing, multi-file resolution, `dfdl:ref` format
//!   inheritance, HIR lowering (`CompiledSchema`), and semantic XPath validation (`SemanticSchema`).
//!
//! # Compilation Pipeline
//!
//! ```text
//! schema_xml (&str) + SchemaResolver
//!   │
//!   ├─► parse_schema_document ──► XsdSchema AST (elements, types, groups, formats, variables)
//!   │
//!   ├─► compile_hir_str*      ──► CompiledSchema (resolved property stores & term graph)
//!   │
//!   └─► compile_str*          ──► SemanticSchema (validated XPath expressions & diagnostics)
//! ```
//!
//! Callers typically enter via `SchemaCompiler::new()` and invoke `compile_str` for single-file
//! schemas, `compile_str_with_resolver` when `<xs:include>` / `<xs:import>` documents must be
//! loaded dynamically, or `compile_hir_str` when inspecting raw HIR term properties directly.
//!
//! # Key Invariants
//!
//! - **Panic-free & `no_std`**: All parsing, resolution, and lowering paths use `alloc`
//!   containers and return `DFDLResult` instead of panicking or requiring `std::fs`.
//! - **Strict documentation lint**: `#![warn(missing_docs)]` is enabled at the crate root to
//!   keep all public compiler and AST interfaces documented.
//! - **Cycle-safe schema graph**: Multi-file `<xs:include>` and `<xs:import>` resolution tracks
//!   visited `(kind, namespace, location)` keys so circular or diamond includes terminate cleanly.
//! - **Scoping & precedence**: Document-level `<dfdl:format>` defaults, `dfdl:defineFormat`
//!   chains, and local component annotations are resolved according to DFDL property scoping.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema and XSD subset)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL annotation elements and properties)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property scoping and format references)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (XSD structures)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (XSD built-in datatypes)

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// DFDL annotation attribute and `<dfdl:property>` element extraction.
pub(crate) mod annotation;
/// Multi-stage XSD + DFDL compiler lowering schemas into `CompiledSchema` and `SemanticSchema`.
pub mod compiler;
/// External schema resolution traits, in-memory/caching adapters, and built-in Daffodil formats.
pub mod resolver;
/// Boundary conversion helpers between `dfdl-xml` and `dfdl-types`.
pub mod xml_bridge;
/// Intermediate XSD Abstract Syntax Tree types and contiguous `XsdArena` term storage.
pub(crate) mod xsd_ast;

/// Re-exports of the primary compiler entry point and validation policies.
pub use compiler::{InvalidRestrictionPolicy, MissingPropertyPolicy, SchemaCompiler};
/// Re-exports of the schema-resolution trait and built-in resolver implementations.
pub use resolver::{CachingResolver, MapResolver, NullResolver, SchemaResolver};
/// Re-exports of `dfdl-xml` boundary conversion helpers.
pub use xml_bridge::{xml_error_to_dfdl, xml_location_to_dfdl, xml_schema_error_to_dfdl};
/// Re-exports of core XSD AST nodes and arena handle types used by downstream callers.
pub use xsd_ast::{TermId, XsdArena, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

/// Integration smoke tests covering `SchemaCompiler` HIR/semantic lowering, includes, and annotations.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use dfdl_core::io::traits::ByteOrder;

    /// Verifies HIR compilation of a basic global `<xs:element>` with document-level and local DFDL properties.
    ///
    /// Confirms that local short-form attributes on `<xs:element>` (`dfdl:byteOrder="littleEndian"`,
    /// `dfdl:length="4"`) override the document-level `<dfdl:format>` default (`byteOrder="bigEndian"`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Short-form property syntax)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Property scoping and override precedence)
    #[test]
    fn test_schema_compiler_basic_xsd() {
        // Arrange: build a minimal schema with a big-endian document format overridden on `Header`.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="Header" type="xs:int" dfdl:byteOrder="littleEndian" dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;

        // Act: compile directly to HIR (`CompiledSchema`) so raw resolved properties can be inspected.
        let schema = compiler.compile_hir_str(xml).unwrap();
        let root = schema.root_term().unwrap();
        // Assert: local element attributes override the document format's byte order and bind length=4.
        assert_eq!(root.name.local_name, "Header");
        assert_eq!(root.properties.byte_order, ByteOrder::LittleEndian);
        assert_eq!(root.properties.length, Some(4));
    }

    /// Verifies HIR compilation of an inline `<xs:complexType>` containing an `<xs:sequence>`.
    ///
    /// Ensures that the compiler lowers `Packet` into a `CompiledType::Complex` referencing a
    /// `TermKind::Sequence` whose first member `Magic` retains its parsed `default="1234"` as
    /// `DfdlValue::Int(1234)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Complex types and model groups)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
    #[test]
    fn test_schema_compiler_complex_sequence() {
        // Arrange: define `Packet` with an inline binary/text sequence and an integer `default` value.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:element name="Packet">
        <xs:complexType>
            <xs:sequence dfdl:byteOrder="bigEndian">
                <xs:element name="Magic" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit" dfdl:representation="binary" dfdl:byteOrder="bigEndian" default="1234"/>
                <xs:element name="Payload" type="xs:string" dfdl:length="16" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Act: lower the schema into HIR and fetch the root term.
        let schema = compiler.compile_hir_str(xml).unwrap();
        let root = schema.root_term().unwrap();
        // Assert: walk `Packet` -> `Complex(seq_id)` -> `Sequence` -> `Magic` and verify default coercion.
        assert_eq!(root.name.local_name, "Packet");
        if let dfdl_hir::ir::TermKind::Element(elem) = &root.kind {
            // Inspect the sequence term referenced by the inline complex type.
            if let dfdl_hir::ir::CompiledType::Complex(seq_id) = elem.type_ir {
                let seq_term = schema.get_term(seq_id).unwrap();
                assert_eq!(seq_term.name.local_name, "sequence");
                // Inspect the first child element of the sequence (`Magic`).
                if let dfdl_hir::ir::TermKind::Sequence(seq) = &seq_term.kind {
                    let m0_id = *seq.members.first().unwrap();
                    let m0 = schema.get_term(m0_id).unwrap();
                    assert_eq!(m0.name.local_name, "Magic");
                    // Confirm XSD `default="1234"` was coerced to `DfdlValue::Int(1234)`.
                    if let dfdl_hir::ir::TermKind::Element(el) = &m0.kind {
                        assert_eq!(
                            el.default_value,
                            Some(dfdl_core::infoset::value::DfdlValue::Int(1234))
                        );
                    }
                }
            }
        }
    }

    /// Verifies full semantic compilation of a named `<xs:group>` referenced via `<xs:group ref="...">`.
    ///
    /// Confirms that top-level `<xs:group name="HeaderGroup">` declarations are indexed and expanded
    /// when referenced inside another complex sequence.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Model groups and group references)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Named model group definitions)
    #[test]
    fn test_schema_compiler_named_group_resolution() {
        // Arrange: declare a top-level `HeaderGroup` and reference it inside `Record`.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:group name="HeaderGroup">
        <xs:sequence dfdl:byteOrder="bigEndian">
            <xs:element name="Tag" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:representation="binary" dfdl:byteOrder="bigEndian"/>
        </xs:sequence>
    </xs:group>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence>
                <xs:group ref="HeaderGroup"/>
                <xs:element name="Val" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:representation="binary" dfdl:byteOrder="bigEndian"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Act: run full compilation (HIR + semantic lowering) via `compile_str`.
        let schema = compiler.compile_str(xml).unwrap();
        // Assert: `Record` resolves `HeaderGroup` cleanly and becomes the root term.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "Record");
    }

    /// Verifies multi-file `<xs:include>` compilation using a closure-backed `SchemaResolver`.
    ///
    /// Confirms that a top-level `<xs:group name="CommonGroup">` defined in `common.xsd` is merged
    /// into the main schema's symbol table and resolved by `<xs:group ref="CommonGroup"/>`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Schema composition via include/import)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:include` semantics)
    #[test]
    fn test_schema_compiler_multi_file_include() {
        // Arrange: main schema includes `common.xsd`, which defines `CommonGroup`.
        let compiler = SchemaCompiler::compat();
        let main_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:include schemaLocation="common.xsd"/>
    <xs:element name="MainElem">
        <xs:complexType>
            <xs:sequence>
                <xs:group ref="CommonGroup"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let common_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:group name="CommonGroup">
        <xs:sequence>
            <xs:element name="CommonChild" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit" dfdl:representation="binary" dfdl:byteOrder="bigEndian"/>
        </xs:sequence>
    </xs:group>
</xs:schema>"#;

        // Act: supply an in-memory closure matching `SchemaResolver` for `"common.xsd"`.
        let schema = compiler
            .compile_str_with_resolver(main_xml, |location: &str| {
                if location == "common.xsd" {
                    Some(alloc::string::String::from(common_xml))
                } else {
                    None
                }
            })
            .unwrap();

        // Assert: `MainElem` compiles with the included `CommonGroup` definition resolved.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "MainElem");
    }

    /// Verifies that mutually circular `<xs:include>` chains terminate without infinite recursion.
    ///
    /// Sets up `main.xsd` -> `b.xsd` -> `main.xsd` and asserts compilation succeeds and selects
    /// `Root` as the root element.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Redundant/circular `xs:include` handling)
    #[test]
    fn test_schema_compiler_circular_include() {
        // Arrange: create a two-node include cycle (`main.xsd` <-> `b.xsd`).
        let compiler = SchemaCompiler::compat();
        let main_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:include schemaLocation="b.xsd"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Child" type="xs:string" dfdl:length="4" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let b_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:include schemaLocation="main.xsd"/>
</xs:schema>"#;

        // Verify compilation terminates without infinite stack recursion
        let schema = compiler
            .compile_str_with_resolver(main_xml, |location: &str| match location {
                "b.xsd" => Some(alloc::string::String::from(b_xml)),
                "main.xsd" => Some(alloc::string::String::from(main_xml)),
                _ => None,
            })
            .unwrap();

        // Confirm the root element from the entry schema is preserved after cycle breaking.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "Root");
    }

    /// Verifies compilation of `<dfdl:defineVariable>` and sequence-scoped `<dfdl:setVariable>`.
    ///
    /// Confirms that `intVar` is registered in `schema.variable_map()` with its compile-time
    /// `defaultValue="42"` (`DfdlValue::Int(42)`), unaffected at compile time by runtime
    /// `<dfdl:setVariable ref="intVar" value="100"/>` statements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`<dfdl:defineVariable>`)
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`<dfdl:setVariable>`)
    #[test]
    fn test_schema_compiler_define_and_set_variables() {
        // Arrange: declare `intVar` with default `42` and attach a `setVariable` statement in `Record`.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:defineVariable name="intVar" type="xs:int" defaultValue="42"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence>
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:setVariable ref="intVar" value="100"/>
                    </xs:appinfo>
                </xs:annotation>
                <xs:element name="Field" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit" dfdl:representation="binary" dfdl:byteOrder="bigEndian"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Act: compile the schema and inspect the initialized variable map.
        let schema = compiler.compile_str(xml).unwrap();
        // Assert: `intVar` exists and holds its typed default `42` prior to runtime execution.
        assert!(schema
            .instantiate_variable_map()
            .get_variable("intVar")
            .is_some());
        assert_eq!(
            schema.instantiate_variable_map().get_variable("intVar"),
            Some(&dfdl_core::infoset::value::DfdlValue::Int(42))
        );
    }

    /// Verifies recognition of built-in XSD simple types (`decimal`, `dateTime`, `date`, `time`,
    /// `nonNegativeInteger`, and `anyURI` with `dfdlx:objectKind="bytes"`).
    ///
    /// Exercises text-representation compilation with comma-delimited sequence members across
    /// numeric, calendar, and URI datatypes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported XSD built-in simple types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in primitive and derived datatypes)
    #[test]
    fn test_schema_compiler_built_in_types() {
        // Arrange: configure a text-mode sequence exercising six distinct XSD built-in types.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="UTF-8" lengthKind="explicit" textStandardDecimalSeparator="."/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=",">
                <xs:element name="Dec" type="xs:decimal" dfdl:length="4"/>
                <xs:element name="DT" type="xs:dateTime" dfdl:length="19"/>
                <xs:element name="D" type="xs:date" dfdl:length="10"/>
                <xs:element name="T" type="xs:time" dfdl:length="8"/>
                <xs:element name="NNI" type="xs:nonNegativeInteger" dfdl:length="2"/>
                <xs:element name="URI" type="xs:anyURI" dfdl:length="10" dfdlx:objectKind="bytes"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Act: compile the schema end-to-end.
        let schema = compiler.compile_str(xml).unwrap();
        // Assert: all built-in types lower cleanly under `Record`.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "Record");
    }

    /// Verifies that `<xs:documentation>` blocks inside `<xs:annotation>` are ignored cleanly.
    ///
    /// Ensures prose inside `<xs:documentation>` neither disrupts XML reader state nor prevents
    /// sibling `<xs:appinfo>` `<dfdl:format>` processing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) (Annotation structure)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:documentation` inside `xs:annotation`)
    #[test]
    fn test_schema_compiler_xs_documentation_handling() {
        // Arrange: place `<xs:documentation>` before `<xs:appinfo>` in the schema header annotation.
        let compiler = SchemaCompiler::compat();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:documentation>Sample DFDL Schema documentation text</xs:documentation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthKind="explicit" representation="binary"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="Item" type="xs:int" dfdl:length="4"/>
</xs:schema>"#;

        // Act: compile the schema and verify `<xs:documentation>` was skipped cleanly.
        let schema = compiler.compile_str(xml).unwrap();
        // Assert: global element `Item` is resolved as the root term.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "Item");
    }

    /// Verifies that non-conflicting default `<dfdl:format>` annotations merge across `<xs:include>`.
    ///
    /// Tests that `main.xsd` (defining `byteOrder`, `alignment`, `lengthKind`, `representation`)
    /// and `sub.xsd` (defining `encoding="UTF-8"`) combine without triggering duplicate-format
    /// conflict errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`<dfdl:format>`)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Property scoping across included schemas)
    #[test]
    fn test_schema_compiler_duplicate_format_merging() {
        // Arrange: split disjoint default `<dfdl:format>` properties between main and included schemas.
        let compiler = SchemaCompiler::compat();
        let main_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthKind="explicit" representation="binary"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:include schemaLocation="sub.xsd"/>
    <xs:element name="MainItem" type="xs:int" dfdl:length="4"/>
</xs:schema>"#;

        let sub_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format encoding="UTF-8"/>
        </xs:appinfo>
    </xs:annotation>
</xs:schema>"#;

        // Act: resolve `sub.xsd` and compile the combined schema.
        let schema = compiler
            .compile_str_with_resolver(main_xml, |location: &str| {
                if location == "sub.xsd" {
                    Some(alloc::string::String::from(sub_xml))
                } else {
                    None
                }
            })
            .unwrap();

        // Assert: `MainItem` compiles cleanly after merging default format properties.
        let root = schema.root_term().unwrap();
        assert_eq!(root.name.local_name, "MainItem");
    }
}
