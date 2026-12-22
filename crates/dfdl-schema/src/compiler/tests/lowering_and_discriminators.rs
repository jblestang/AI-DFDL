//! Schema document resolution, HIR/IR lowering, and discriminator runtime tests.
//!
//! This test module exercises the `dfdl-schema` compiler front-end and lowering
//! pipeline together with end-to-end `dfdl-core` parsing for complex bit-packed
//! discriminator scenarios:
//!
//! - **Schema document resolution & chameleon includes**: verifies import
//!   `targetNamespace` enforcement, targetless schema adoption into a
//!   namespaced host (`<xs:include>`), duplicate definition diagnostics, and
//!   relative `schemaLocation` path normalization via `resolve_schema_location`.
//! - **Model group & facet validation**: checks DFDL Schema Definition Errors
//!   (SDEs) for invalid choice branch occurrences, arrays with defaults,
//!   duplicate branch names, `dfdl:hiddenGroupRef` placement rules,
//!   incompatible sibling element types, and conflicting range facets.
//! - **Lowering coverage**: verifies compilation of choice dispatch keys and
//!   ranges, sequence separator positions and suppression policies, text
//!   number/boolean formatting, alignment/skips, `occursCountKind` variants, and
//!   binary number/float/boolean/hexBinary representations.
//! - **Discriminators & STANAG 5516 (Link 16) reproduction**: validates MSB-first
//!   bit-level parsing of 70-bit Link 16 `Word_J12.7*` messages, unqualified path
//!   resolution under `PreferDefaultNamespace`, and exact discriminator failure
//!   diagnostics.
//! - **Scoping, cycles, and strict QName resolution**: ensures DFDL §8.1 local
//!   properties (`encoding`, `byteOrder`, `ignoreCase`) do not leak to child
//!   components, enforces hierarchical `dfdlx:parseUnparsePolicy` checks,
//!   rejects circular `<dfdl:defineFormat>` references, rejects ambiguous
//!   polymorphic group path steps, and disables case-insensitive or
//!   namespace-dropping root/type/ref fallbacks.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Schema components)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Namespaces, imports, and includes)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property scoping rules)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators and assertions)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, and lengths)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and delimiters)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups and dispatch keys)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)

use super::*;

/// Verifies `<xs:import>` namespace enforcement and chameleon `<xs:include>` compilation.
///
/// Exercises two cross-file schema composition paths via
/// `SchemaCompiler::compile_str_with_resolver`:
/// 1. An `<xs:import>` whose declared `namespace` disagrees with the imported
///    document's `targetNamespace` must fail with a schema definition error.
/// 2. A targetless schema (`cham.xsd`) defining `<dfdl:defineFormat>`,
///    `<xs:group>`, `<xs:complexType>`, and `<xs:simpleType>` included into a
///    namespaced schema must adopt the host `targetNamespace` (`tns`) so all
///    qualified references resolve cleanly.
///
/// # Chameleon Semantics
///
/// Under XML Schema 1.0 Part 1 §4.2.1 and DFDL 1.0 §5.2, an `<xs:include>` of
/// a schema document without a `targetNamespace` rebinds all top-level
/// components (`chamFmt`, `chamGroup`, `chamComplex`, `chamSimple`) into the
/// including schema's `targetNamespace`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.1, §4.2.3)
#[test]
fn test_schema_doc_imports_and_chameleon_includes() {
    // Arrange an imported schema whose actual `targetNamespace` differs from `<xs:import namespace="...">`.
    // Import namespace mismatch -> SDE
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/actual">
      <xs:element name="sub" type="xs:string"/>
    </xs:schema>"#;
    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/main">
      <xs:import namespace="http://example.com/expected" schemaLocation="sub.xsd"/>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Custom schema-location resolver supplying `sub.xsd` in-memory without touching the filesystem.
    let compiler = SchemaCompiler::compat();
    let mut resolver = |loc: &str| -> Option<String> {
        // Match only the expected relative location; unknown imports return `None`.
        if loc == "sub.xsd" {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    // Assert: mismatched import namespace triggers a compile-time SDE.
    assert!(compiler
        .compile_str_with_resolver(main_xsd, &mut resolver)
        .is_err());

    // Arrange a targetless chameleon schema exporting a named format, group, complexType, and simpleType.
    // Because `cham.xsd` omits `targetNamespace`, all top-level definitions adopt the host's namespace on include.
    // Chameleon include of targetless schema into namespaced schema
    let chameleon_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="chamFmt">
        <dfdl:format byteOrder="bigEndian" representation="text"/>
      </dfdl:defineFormat>
      <xs:group name="chamGroup">
        <xs:sequence>
          <xs:element name="gElem" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:representation="text"/>
        </xs:sequence>
      </xs:group>
      <xs:complexType name="chamComplex">
        <xs:sequence>
          <xs:element name="cElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="3"/>
        </xs:sequence>
      </xs:complexType>
      <xs:simpleType name="chamSimple">
        <xs:restriction base="xs:string">
          <xs:maxLength value="10"/>
        </xs:restriction>
      </xs:simpleType>
    </xs:schema>"#;
    // Include `cham.xsd` into a namespaced host schema and reference all imported components via `tns:`.
    let main_chameleon = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
      xmlns:tns="http://example.com/chameleon"
      targetNamespace="http://example.com/chameleon">
      <xs:include schemaLocation="cham.xsd"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:group ref="tns:chamGroup"/>
            <xs:element name="comp" type="tns:chamComplex"/>
            <xs:element name="simp" type="tns:chamSimple" dfdl:lengthKind="explicit" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Provide `cham.xsd` through the custom schema-location resolver.
    let mut cham_resolver = |loc: &str| -> Option<String> {
        // Return the targetless schema document when `<xs:include schemaLocation="cham.xsd"/>` is resolved.
        if loc == "cham.xsd" {
            Some(String::from(chameleon_xsd))
        } else {
            None
        }
    };
    // Act & Assert: chameleon inclusion succeeds and binds all top-level definitions into `tns`.
    let res = compiler.compile_str_with_resolver(main_chameleon, &mut cham_resolver);
    assert!(res.is_ok(), "Failed chameleon compile: {:?}", res.err());
}

/// Verifies top-level schema definition error checks during schema document parsing.
///
/// Tests six distinct invalid schema declarations that must be rejected at
/// compile time:
/// 1. Duplicate top-level `<xs:group>` names.
/// 2. Duplicate top-level `<xs:complexType>` names.
/// 3. Duplicate top-level `<xs:simpleType>` names.
/// 4. `<xs:complexType>` whose root model group carries `dfdl:hiddenGroupRef`
///    directly instead of nesting a hidden sequence inside a regular sequence.
/// 5. `<xs:simpleType>` carrying `dfdlx:repType` without `<xs:enumeration>` facets.
/// 6. `<xs:simpleType>` with leading/trailing whitespace in `<xs:restriction base="...">`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_schema_doc_definition_errors() {
    // Case 1: two `<xs:group>` definitions sharing the name `grp` in the same namespace.
    // Duplicate group name -> SDE
    let schema_dup_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="grp">
        <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
      </xs:group>
      <xs:group name="grp">
        <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
      </xs:group>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: global symbol table rejects duplicate named group definitions.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_dup_group)
        .is_err());

    // Case 2: two `<xs:complexType>` definitions sharing the name `CT`.
    // Duplicate complexType name -> SDE
    let schema_dup_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="CT">
        <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
      </xs:complexType>
      <xs:complexType name="CT">
        <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
      </xs:complexType>
      <xs:element name="root" type="CT"/>
    </xs:schema>"#;
    // Assert: global symbol table rejects duplicate complexType definitions.
    assert!(SchemaCompiler::compat().compile_str(schema_dup_ct).is_err());

    // Case 3: two `<xs:simpleType>` definitions sharing the name `ST`.
    // Duplicate simpleType name -> SDE
    let schema_dup_st = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    // Assert: global symbol table rejects duplicate simpleType definitions.
    assert!(SchemaCompiler::compat().compile_str(schema_dup_st).is_err());

    // Case 4: `dfdl:hiddenGroupRef` is prohibited on the top-level `<xs:sequence>` of a `<xs:complexType>`.
    // In DFDL §14.5, a hidden group reference must be nested inside an enclosing sequence or choice.
    // ComplexType with sequence hiddenGroupRef -> SDE
    let schema_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:string" dfdl:inputValueCalc="{ 'x' }"/></xs:sequence></xs:group>
      <xs:complexType name="CT">
        <xs:sequence dfdl:hiddenGroupRef="hg"/>
      </xs:complexType>
      <xs:element name="root" type="CT"/>
    </xs:schema>"#;
    // Assert: top-level complexType sequence carrying `hiddenGroupRef` is rejected.
    assert!(SchemaCompiler::compat().compile_str(schema_ct_hgr).is_err());

    // Case 5: Daffodil `dfdlx:repType` enumeration mapping requires at least one `<xs:enumeration>` facet
    // to define how physical representation values map to logical enumeration strings.
    // SimpleType with repType but no enumeration -> SDE
    let schema_rep_no_enum = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://example.com/dfdlx">
      <xs:simpleType name="RepST" dfdlx:repType="xs:int">
        <xs:restriction base="xs:string"/>
      </xs:simpleType>
      <xs:element name="root" type="RepST"/>
    </xs:schema>"#;
    // Assert: `repType` without enumeration facets triggers an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_rep_no_enum)
        .is_err());

    // Case 6: `base` QName must not contain surrounding whitespace (untrimmed QNames are invalid).
    // SimpleType with whitespace in restriction base -> SDE
    let schema_ws_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="WsST">
        <xs:restriction base=" xs:string "/>
      </xs:simpleType>
      <xs:element name="root" type="WsST"/>
    </xs:schema>"#;
    // Assert: whitespace-padded `base` attribute is rejected during simpleType parsing.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_ws_base)
        .is_err());
}

/// Verifies base-relative path and URI normalization in `resolve_schema_location`.
///
/// Covers:
/// - Absolute paths (`/abs/path.xsd`), `http://` URLs, `urn:` URNs, and
///   target paths without a base directory (`None`) are returned unmodified.
/// - Relative paths resolve against the directory prefix of `base_loc`,
///   collapsing `..` parent segments while preserving whether `base_loc` was
///   rooted at `/`.
/// - Bare filenames without a `/` in `base_loc` fall back to `target_loc`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.3)
#[test]
fn test_schema_location_resolution_helper() {
    use crate::compiler::schema_doc::resolve_schema_location;

    // Absolute paths, explicit URI schemes, and targets lacking a base location stay unchanged.
    // Absolute and URI schemes returned verbatim
    assert_eq!(
        resolve_schema_location(None, "/abs/path.xsd"),
        "/abs/path.xsd"
    );
    // Explicit `http://` scheme bypasses base-relative joining even when `base_loc` is present.
    assert_eq!(
        resolve_schema_location(Some("base/"), "http://example.com/a.xsd"),
        "http://example.com/a.xsd"
    );
    // Explicit `urn:` scheme likewise bypasses base-relative joining.
    assert_eq!(
        resolve_schema_location(Some("base/"), "urn:dfdl:test"),
        "urn:dfdl:test"
    );
    // Without a base location (`None`), relative paths are preserved as-is.
    assert_eq!(resolve_schema_location(None, "rel.xsd"), "rel.xsd");

    // Relative targets resolve against `base_loc`'s parent directory and normalize `..` segments.
    // Relative with slash
    assert_eq!(
        resolve_schema_location(Some("dir/main.xsd"), "sub.xsd"),
        "dir/sub.xsd"
    );
    // Single `..` pops `sub` from `dir/sub` while staying unrooted.
    assert_eq!(
        resolve_schema_location(Some("dir/sub/main.xsd"), "../other.xsd"),
        "dir/other.xsd"
    );
    // Leading `/` on `base_loc` is preserved after resolving `..` out of `dir/`.
    assert_eq!(
        resolve_schema_location(Some("/root/dir/main.xsd"), "../peer/other.xsd"),
        "/root/peer/other.xsd"
    );
    // A base location without `/` has no directory component, so `target_loc` is returned directly.
    assert_eq!(
        resolve_schema_location(Some("no_slash"), "sub.xsd"),
        "sub.xsd"
    );
}

/// Verifies validation SDEs for model groups (`<xs:choice>`, `<xs:sequence>`, `<xs:group>`).
///
/// Asserts compilation rejects:
/// 1. `<xs:choice>` branch elements with `minOccurs="0"`.
/// 2. `<xs:choice>` array branch elements (`maxOccurs="2"`) specifying `default`.
/// 3. Duplicate element names within the same `<xs:choice>`.
/// 4. Named `<xs:group>` definitions whose direct model group sets `dfdl:hiddenGroupRef`.
/// 5. `<xs:sequence dfdl:hiddenGroupRef="...">` containing explicit child particles.
/// 6. Sibling elements in the same model group sharing a name with different types.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
#[test]
fn test_groups_validation_and_errors() {
    // Case 1: optionality (`minOccurs="0"`) is forbidden on direct `<xs:choice>` branch elements.
    // Choice branch with minOccurs="0" -> SDE
    let schema_choice_opt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:choice>
            <xs:element name="a" type="xs:string" minOccurs="0"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: optional direct choice branch fails schema validation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_choice_opt)
        .is_err());

    // Case 2: DFDL disallows `default` values on array elements (`maxOccurs > 1`), including choice branches.
    // Choice branch default value on array -> SDE
    let schema_choice_arr_def = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:choice>
            <xs:element name="a" type="xs:string" default="def" maxOccurs="2"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: defaulting an array choice branch fails with an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_choice_arr_def)
        .is_err());

    // Case 3: duplicate branch element names inside an `<xs:choice>` violate DFDL UPA/branch uniqueness.
    // Choice branch duplicate element name -> SDE
    let schema_choice_dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:choice>
            <xs:element name="dup" type="xs:string"/>
            <xs:element name="dup" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: colliding branch names inside `<xs:choice>` are rejected.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_choice_dup)
        .is_err());

    // Case 4: named `<xs:group>` definitions cannot use `dfdl:hiddenGroupRef` on their outer sequence.
    // Group definition with hiddenGroupRef -> SDE
    let schema_grp_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:string" dfdl:inputValueCalc="{ '1' }"/></xs:sequence></xs:group>
      <xs:group name="badGrp">
        <xs:sequence dfdl:hiddenGroupRef="hg"/>
      </xs:group>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: named group whose root sequence is a hidden group ref fails validation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_grp_hgr)
        .is_err());

    // Case 5: a sequence carrying `dfdl:hiddenGroupRef` must be empty of child particles.
    // Sequence with hiddenGroupRef and children -> SDE
    let schema_seq_hgr_children = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:string" dfdl:inputValueCalc="{ '1' }"/></xs:sequence></xs:group>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence dfdl:hiddenGroupRef="hg">
            <xs:element name="extra" type="xs:string"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: mixing `dfdl:hiddenGroupRef` with inline child elements is rejected.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_seq_hgr_children)
        .is_err());

    // Case 6: XML Schema Element Declarations Consistent constraint rejects same-named siblings with distinct types.
    // Model group with same element name but different types -> SDE
    let schema_diff_types = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item" type="xs:string"/>
            <xs:element name="item" type="xs:int"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: inconsistent sibling types (`xs:string` vs `xs:int`) trigger an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_diff_types)
        .is_err());
}

/// Verifies compilation and lowering of `dfdl:choiceDispatchKey` with scalar and ranged branch keys.
///
/// Compiles a choice driven by `dfdl:choiceDispatchKey="{ xs:string(./tag) }"`
/// whose branches specify both standard `dfdl:choiceBranchKey` values (`"1"`,
/// `"6"`) and the Daffodil extension `dfdlx:choiceBranchKeyRanges="2 5"`.
///
/// # Expected Behavior
///
/// - The compiler parses `choiceDispatchKey` as an XPath expression returning a
///   string key from the preceding sibling `tag`.
/// - `dfdl:choiceBranchKey` registers discrete key matches (`1`, `6`).
/// - `dfdlx:choiceBranchKeyRanges` lowers inclusive `[low, high]` pairs (`2..=5`).
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
#[test]
fn test_lower_choice_dispatch_keys_and_ranges() {
    // Arrange a sequence with a 1-byte text integer tag followed by a key-dispatched choice.
    // Choice with choiceDispatchKey and branches with choiceBranchKey / choiceBranchKeyRanges
    let schema_dispatch = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="tag" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:representation="text"/>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
              <xs:element name="branchA" type="xs:string" dfdl:choiceBranchKey="1" dfdl:lengthKind="explicit" dfdl:length="4"/>
              <xs:element name="branchB" type="xs:string" dfdlx:choiceBranchKeyRanges="2 5" dfdl:lengthKind="explicit" dfdl:length="4"/>
              <xs:element name="branchC" type="xs:string" dfdl:choiceBranchKey="6" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:choice>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: lowering parses both single keys and inclusive integer ranges without error.
    let res = SchemaCompiler::compat().compile_str(schema_dispatch);
    assert!(
        res.is_ok(),
        "Failed choice dispatch compile: {:?}",
        res.err()
    );
}

/// Verifies lowering of `<xs:sequence>` separator positions and suppression policies.
///
/// Exercises two separated sequences:
/// - `dfdl:separator=","` with `dfdl:separatorPosition="infix"` and
///   `dfdl:separatorSuppressionPolicy="trailingEmpty"`.
/// - `dfdl:separator=";"` with `dfdl:separatorPosition="prefix"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
#[test]
fn test_lower_sequence_delimiters_and_suppression() {
    // Case 1: infix comma-separated sequence (`f1,f2,f3`) allowing trailing empty elements
    // to omit their preceding separators (`trailingEmpty`).
    // Sequence with separator, separatorPosition, separatorSuppressionPolicy
    let schema_seq_sep = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:format representation="text" lengthKind="delimited" encoding="UTF-8"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="trailingEmpty">
            <xs:element name="f1" type="xs:string"/>
            <xs:element name="f2" type="xs:string"/>
            <xs:element name="f3" type="xs:string"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: infix separator + `trailingEmpty` suppression policy compiles cleanly.
    assert!(SchemaCompiler::compat().compile_str(schema_seq_sep).is_ok());

    // Case 2: prefix semicolon-separated sequence (`;a;b`) where each item is preceded by `;`.
    // Prefix and postfix separator positions
    let schema_prefix_sep = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:format representation="text" lengthKind="delimited" encoding="UTF-8"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence dfdl:separator=";" dfdl:separatorPosition="prefix">
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: prefix separator position compiles cleanly.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_prefix_sep)
        .is_ok());
}

/// Verifies lowering of text numeric and boolean formatting properties.
///
/// Covers:
/// - `xs:decimal` with `dfdl:textNumberPattern`, decimal/grouping separators,
///   exponent representation, pattern rounding, and `lax` check policy.
/// - `xs:boolean` with custom `dfdl:textBooleanTrueRep` / `dfdl:textBooleanFalseRep`,
///   centered justification, and `_` padding character.
///
/// # Expected Behavior
///
/// Both text representations must compile without SDEs and populate the
/// lowered element formatting fields (`textNumberPattern`, separators,
/// rounding mode, boolean rep strings, justification, and pad character).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
#[test]
fn test_lower_text_numbers_and_booleans_formatting() {
    // Case 1: explicit-length text decimal using ICU pattern `#,##0.00`, custom separators,
    // pattern-based rounding, and `lax` number check policy.
    // Text number with pattern, standard decimal/grouping separators, exponent rep
    let schema_text_num = r##"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="num" type="xs:decimal" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="8"
        dfdl:textNumberPattern="#,##0.00" dfdl:textStandardDecimalSeparator="."
        dfdl:textStandardGroupingSeparator="," dfdl:textStandardExponentRep="E"
        dfdl:textNumberRounding="pattern" dfdl:textNumberCheckPolicy="lax"/>
    </xs:schema>"##;
    // Assert: text decimal formatting properties lower without error.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_text_num)
        .is_ok());

    // Case 2: 4-character padded text boolean with custom true/false representations and center trimming.
    // Text boolean with true/false reps, pad character, justification
    let schema_text_bool = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="b" type="xs:boolean" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="4"
        dfdl:textBooleanTrueRep="TRUE" dfdl:textBooleanFalseRep="FALS"
        dfdl:textBooleanJustification="center" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="_"/>
    </xs:schema>"#;
    // Act & Assert: text boolean formatting and pad properties lower cleanly.
    let res = SchemaCompiler::compat().compile_str(schema_text_bool);
    assert!(res.is_ok(), "text_bool err: {:?}", res.err());
}

/// Verifies lowering of binary alignment/skip properties and dynamic `occursCountKind` modes.
///
/// Covers:
/// - `dfdl:alignment="4"` with `dfdl:alignmentUnits="bytes"`, `dfdl:leadingSkip="1"`,
///   and `dfdl:trailingSkip="2"` on a binary integer element.
/// - Unbounded delimited arrays configured with `dfdl:occursCountKind="parsed"`
///   and `dfdl:occursCountKind="stopValue"` (`dfdl:occursStopValue="STOP"`).
///
/// # Framing & Array Invariants
///
/// - `alignment="4"` aligns the start bit offset to a 4-byte boundary before
///   consuming `leadingSkip` (1 byte), the 4-byte `xs:int` payload, and
///   `trailingSkip` (2 bytes).
/// - `stopValue` arrays must carry a non-empty `dfdl:occursStopValue` literal.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_lower_alignment_skips_and_occurs() {
    // Case 1: 4-byte aligned binary integer framed by 1 leading and 2 trailing skip units
    // (skip units follow `alignmentUnits="bytes"` per DFDL §12.1).
    // Alignment, leadingSkip, trailingSkip
    let schema_align = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:format byteOrder="bigEndian"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="f1" type="xs:int" dfdl:representation="binary" dfdl:binaryNumberRep="binary"
              dfdl:lengthKind="explicit" dfdl:length="4" dfdl:alignment="4" dfdl:alignmentUnits="bytes"
              dfdl:leadingSkip="1" dfdl:trailingSkip="2"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: alignment and skip framing properties lower into IR.
    let res = SchemaCompiler::compat().compile_str(schema_align);
    assert!(res.is_ok(), "align err: {:?}", res.err());

    // Case 2: text arrays lowered with `parsed` (greedy until parse failure) and `stopValue`
    // (terminated by literal `"STOP"` sentinel) occurrence counting.
    // OccursCountKind parsed and stopValue
    let schema_occurs = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:format representation="text"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="arrParsed" type="xs:string" minOccurs="0" maxOccurs="unbounded"
              dfdl:lengthKind="delimited" dfdl:terminator=";" dfdl:occursCountKind="parsed"/>
            <xs:element name="arrStop" type="xs:string" minOccurs="0" maxOccurs="unbounded"
              dfdl:lengthKind="delimited" dfdl:terminator="," dfdl:occursCountKind="stopValue" dfdl:occursStopValue="STOP"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Assert: both dynamic `occursCountKind` modes lower cleanly.
    assert!(SchemaCompiler::compat().compile_str(schema_occurs).is_ok());
}

/// Verifies lowering of packed decimal, BCD, IEEE float, boolean, and hexBinary binary representations.
///
/// Compiles a big-endian sequence exercising:
/// - `packed` (`dfdl:binaryPackedSignCodes="C D F C"` for positive/negative/unsigned/zero-or-pos nibbles),
///   unsigned `bcd`, and `ibm4690Packed` integers (4 bytes each).
/// - IEEE 754 `xs:float` (4 bytes) and `xs:double` (8 bytes).
/// - Binary `xs:boolean` (`true="1"`, `false="0"`, 1 byte) and `xs:hexBinary` (4 bytes).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
#[test]
fn test_lower_binary_types_and_representations() {
    // Arrange a sequence combining packed/BCD decimals, IEEE floats, binary boolean, and hexBinary.
    // All elements inherit `byteOrder="bigEndian"` from the top-level `<dfdl:format>`.
    // - `p1`: 4-byte signed packed decimal (sign codes C=pos, D=neg, F=unsigned, C=zero).
    // - `b1`: 4-byte unsigned BCD integer (two decimal digits per byte).
    // - `i1`: 4-byte IBM 4690 packed decimal signed integer.
    // - `f1` / `d1`: 32-bit and 64-bit IEEE 754 floating-point values.
    // - `bool1`: 1-byte binary boolean matching `1` for true and `0` for false.
    // - `hb1`: 4-byte opaque `xs:hexBinary` byte sequence.
    // Packed, bcd, and ibm4690Packed binaryNumberRep
    let schema_packed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:format byteOrder="bigEndian"/>
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="p1" type="xs:int" dfdl:representation="binary" dfdl:binaryNumberRep="packed"
              dfdl:binaryPackedSignCodes="C D F C" dfdl:lengthKind="explicit" dfdl:length="4"/>
            <xs:element name="b1" type="xs:unsignedInt" dfdl:representation="binary" dfdl:binaryNumberRep="bcd"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            <xs:element name="i1" type="xs:int" dfdl:representation="binary" dfdl:binaryNumberRep="ibm4690Packed"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            <xs:element name="f1" type="xs:float" dfdl:representation="binary" dfdl:binaryFloatRep="ieee"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            <xs:element name="d1" type="xs:double" dfdl:representation="binary" dfdl:binaryFloatRep="ieee"
              dfdl:lengthKind="explicit" dfdl:length="8"/>
            <xs:element name="bool1" type="xs:boolean" dfdl:representation="binary"
              dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"
              dfdl:lengthKind="explicit" dfdl:length="1"/>
            <xs:element name="hb1" type="xs:hexBinary" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: all binary representation variants lower cleanly.
    let res = SchemaCompiler::compat().compile_str(schema_packed);
    assert!(res.is_ok(), "packed err: {:?}", res.err());
}

/// Verifies compile-time validation SDEs during lowering and facet checking.
///
/// Covers six invalid property/facet combinations:
/// 1. `minOccurs > maxOccurs` (`5 > 2`).
/// 2. `dfdl:occursCountKind="fixed"` when `minOccurs != maxOccurs` (`1 != 3`).
/// 3. `dfdl:occursCountKind="expression"` without `dfdl:occursCount`.
/// 4. `dfdl:representation="binary"` paired with `dfdl:lengthKind="delimited"` on a numeric element.
/// 5. Contradictory range bounds (`minInclusive="100"` > `maxInclusive="50"`).
/// 6. Simultaneous `minInclusive` and `minExclusive` on the same restriction.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_lower_validation_error_paths() {
    // Case 1: `minOccurs` exceeds `maxOccurs` (`5 > 2`), violating XML Schema cardinality bounds.
    // minOccurs > maxOccurs -> SDE
    let schema_min_gt_max = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string" minOccurs="5" maxOccurs="2"/>
    </xs:schema>"#;
    // Assert: invalid occurrence range fails during element validation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_min_gt_max)
        .is_err());

    // Case 2: `occursCountKind="fixed"` requires `minOccurs == maxOccurs` (1 != 3).
    // occursCountKind="fixed" with minOccurs != maxOccurs -> SDE
    let schema_fixed_mismatch = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" minOccurs="1" maxOccurs="3" dfdl:occursCountKind="fixed"/>
    </xs:schema>"#;
    // Assert: mismatched fixed occurrence bounds fail validation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_fixed_mismatch)
        .is_err());

    // Case 3: `occursCountKind="expression"` requires `dfdl:occursCount` to supply the count XPath expression.
    // occursCountKind="expression" without dfdl:occursCount -> SDE
    let schema_expr_missing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" minOccurs="0" maxOccurs="5" dfdl:occursCountKind="expression"/>
    </xs:schema>"#;
    // Assert: missing `dfdl:occursCount` under `expression` kind triggers an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_expr_missing)
        .is_err());

    // Case 4: binary representation cannot use `lengthKind="delimited"` for numeric types (DFDL §12.3).
    // Binary data with lengthKind="delimited" -> SDE
    let schema_bin_delim = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
    </xs:schema>"#;
    // Assert: binary integer with delimited length triggers an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_bin_delim)
        .is_err());

    // Case 5: lower inclusive bound (`100`) exceeds upper inclusive bound (`50`), making the value space empty.
    // MinInclusive > MaxInclusive -> SDE
    let schema_min_gt_max_inc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="BadRange">
        <xs:restriction base="xs:int">
          <xs:minInclusive value="100"/>
          <xs:maxInclusive value="50"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="root" type="BadRange"/>
    </xs:schema>"#;
    // Assert: inverted inclusive range facet triggers an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_min_gt_max_inc)
        .is_err());

    // Case 6: XML Schema Part 2 forbids specifying both `minInclusive` and `minExclusive` in one restriction.
    // MinExclusive and MinInclusive both specified -> SDE
    let schema_both_min = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="BothMin">
        <xs:restriction base="xs:int">
          <xs:minInclusive value="10"/>
          <xs:minExclusive value="5"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="root" type="BothMin"/>
    </xs:schema>"#;
    // Assert: conflicting lower-bound facets trigger an SDE.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_both_min)
        .is_err());
}

/// Reproduces Link 16 (STANAG 5516) J12.7 sequence compilation and discriminator parsing.
///
/// Compiles `Message_J12_7` with `elementFormDefault="qualified"` and a default
/// `xmlns` bound to `targetNamespace` so that the unqualified discriminator
/// expression `{ ../Word_J12.7I/continuation eq 1 }` on `Word_J12.7C1` resolves
/// under `PreferDefaultNamespace`.
///
/// # Schema Structure
///
/// `Message_J12_7` is a sequence of 70-bit big-endian bit-packed words:
/// - `Word_J12.7I`: required initial word (`w_type` 2b, `continuation` 1b, `data` 64b, `data_extra` 3b).
/// - `Word_J12.7E0` / `E1`: optional extension words (`occursCountKind="implicit"`)
///   gated on `../ms:Word_J12.7I/ms:w_type eq 1` and `eq 2`.
/// - `Word_J12.7C1` / `C2` / `C3`: optional continuation words (`occursCountKind="parsed"`)
///   gated on `continuation eq 1`, `eq 2`, and `eq 3` (`C1` uses an unqualified path).
///
/// # Bit Layout (140 bits total, MSB-first, Big-Endian)
///
/// - Bits `0..70` (`Word_J12.7I`): `w_type=0` (2 bits), `continuation=1` (1 bit,
///   byte `0` = `0x20`), `data=0` (64 bits), `data_extra=0` (3 bits).
/// - Bits `70..140` (all zero bytes): optional `Word_J12.7E0` (`w_type eq 1`)
///   and `Word_J12.7E1` (`w_type eq 2`) fail their discriminators and backtrack;
///   `Word_J12.7C1` matches `continuation eq 1` and parses as the second child;
///   `Word_J12.7C2` and `Word_J12.7C3` fail (`continuation eq 2` / `3`) and
///   yield 0 occurrences under `occursCountKind="parsed"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
#[test]
fn test_link16_j12_7_sequence_reproduction() {
    // Bind default `xmlns` to targetNamespace so unqualified discriminator path `../Word_J12.7I/continuation` resolves under PreferDefaultNamespace.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   xmlns="urn:nato:stanag:5516:test"
                   targetNamespace="urn:nato:stanag:5516:test"
                   xmlns:ms="urn:nato:stanag:5516:test"
                   elementFormDefault="qualified">
      <dfdl:format byteOrder="bigEndian" representation="binary" binaryNumberRep="binary"
                   lengthUnits="bits" lengthKind="explicit" alignment="1" alignmentUnits="bits"/>
      <xs:element name="Word_J12.7I">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="continuation" type="xs:unsignedInt" dfdl:length="1"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="3"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
      <xs:element name="Word_J12.7E0">
        <xs:complexType>
          <xs:sequence>
            <xs:annotation>
              <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ ../ms:Word_J12.7I/ms:w_type eq 1 }"/>
              </xs:appinfo>
            </xs:annotation>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
      <xs:element name="Word_J12.7E1">
        <xs:complexType>
          <xs:sequence>
            <xs:annotation>
              <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ ../ms:Word_J12.7I/ms:w_type eq 2 }"/>
              </xs:appinfo>
            </xs:annotation>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
      <xs:element name="Word_J12.7C1">
        <xs:complexType>
          <xs:sequence>
            <xs:annotation>
              <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ ../Word_J12.7I/continuation eq 1 }"/>
              </xs:appinfo>
            </xs:annotation>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
      <xs:element name="Word_J12.7C2">
        <xs:complexType>
          <xs:sequence>
            <xs:annotation>
              <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ ../ms:Word_J12.7I/ms:continuation eq 2 }"/>
              </xs:appinfo>
            </xs:annotation>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
      <xs:element name="Word_J12.7C3">
        <xs:complexType>
          <xs:sequence>
            <xs:annotation>
              <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ ../ms:Word_J12.7I/ms:continuation eq 3 }"/>
              </xs:appinfo>
            </xs:annotation>
            <xs:element name="w_type" type="xs:unsignedInt" dfdl:length="2"/>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="64"/>
            <xs:element name="data_extra" type="xs:unsignedInt" dfdl:length="4"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>

      <xs:element name="Message_J12_7">
        <xs:complexType>
          <xs:sequence>
            <xs:element ref="ms:Word_J12.7I"/>
            <xs:element ref="ms:Word_J12.7E0" minOccurs="0" dfdl:occursCountKind="implicit"/>
            <xs:element ref="ms:Word_J12.7E1"
                        minOccurs="0"
                        dfdl:occursCountKind="implicit"
                        maxOccurs="unbounded"/>
            <xs:element ref="ms:Word_J12.7C1" dfdl:occursCountKind="parsed" minOccurs="0"/>
            <xs:element ref="ms:Word_J12.7C2" dfdl:occursCountKind="parsed" minOccurs="0"/>
            <xs:element ref="ms:Word_J12.7C3" dfdl:occursCountKind="parsed" minOccurs="0"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    // Arrange: compile with explicit root `Message_J12_7` (bypassing automatic root selection).
    let compiler = SchemaCompiler::compat();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(
        compiled_res.is_ok(),
        "compile schema: {:?}",
        compiled_res.err()
    );
    // Early guard mirrors the assertion above so subsequent parsing operates on a valid compiled schema.
    let Ok(compiled) = compiled_res else {
        return;
    };

    // Construct an 18-byte (144-bit) buffer holding two 70-bit Link 16 words plus 4 trailing pad bits.
    // Note: bytes 1..18 remain zero, so `Word_J12.7I` has `w_type=0, continuation=1` and bits 70..140
    // have `w_type=0`; thus `E0`/`E1` fail their discriminators and `C1` succeeds via `continuation eq 1`.
    // Word 1 (70 bits): w_type = 0 (2 bits: 00), continuation = 1 (1 bit: 1), data = 0 (64 bits: 0), data_extra = 0 (3 bits: 000). Total: 70 bits.
    // Word 2 (70 bits): w_type = 1 (2 bits: 01), data = 0 (64 bits: 0), data_extra = 0 (4 bits: 0000). Total: 70 bits.
    // Total bits = 140 bits = 17.5 bytes -> 18 bytes (144 bits with 4 bits trailing padding).
    let mut data = alloc::vec![0u8; 18];
    // Set bit 2 (MSB-first, 0-indexed) of byte 0 (`0x20`) so `Word_J12.7I/continuation` == 1 while all remaining bits are 0.
    // In Word 1, bits 0-1: 00, bit 2: 1. So byte 0 has bit 2 set = 0b0010_0000 = 0x20.
    if let Some(b0) = data.first_mut() {
        *b0 = 0x20;
    }

    // Wrap the slice in an MSB-first big-endian `BitReader` capped at the exact 140-bit message boundary
    // so `occursCountKind="parsed"` stops cleanly after the second 70-bit word without reading padding bits.
    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    // Set bit limit to exactly 140 bits
    reader.set_bit_limit(Some(140));
    // Act: parse the document; `Word_J12.7I` consumes bits 0..70 and `Word_J12.7C1` consumes bits 70..140.
    let mut parser = dfdl_parser::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    // Assert: parsing succeeds and produces exactly 2 children (`Word_J12.7I` and `Word_J12.7C1`) under `Message_J12_7`.
    assert!(
        parse_res.is_ok(),
        "Expected parse to succeed but got {:?}",
        parse_res
    );
    if let Ok(doc) = parse_res {
        // Verify root infoset node presence and child element count.
        assert!(doc.root.is_some(), "root exists");
        if let Some(root) = doc.root {
            assert_eq!(root.children.len(), 2);
        }
    }
}

/// Verifies a `<dfdl:discriminator>` placed inside an inner `<xs:sequence>` of a complex root element.
///
/// Compiles `Message_J12_7` with `targetNamespace="urn:nato:stanag:5516:test"`
/// and `elementFormDefault="qualified"`, and parses a 70-bit `Word_J12.7I`
/// matching:
/// `{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }`.
///
/// # Discriminator Placement
///
/// Placing the `<dfdl:discriminator>` inside an empty nested `<xs:sequence>`
/// immediately after the three header fields ensures those 10 bits are already
/// populated in the infoset when the predicate runs, before parsing the
/// remaining 60-bit `data` payload.
///
/// # Bit Layout (70 bits, MSB-first, Big-Endian)
///
/// - Byte `0` = `0x19` (`0001_1001`), Byte `1` = `0xC0` (`1100_0000`):
///   - Bits `0..2`: `00` (`WordFormat_1550-001` = `0`)
///   - Bits `2..7`: `01100` (`LabelJSeries_270-004` = `12`)
///   - Bits `7..10`: `111` (`SublabelJSeries_271-005` = `7`)
///   - Bits `10..70`: `0` (`data` = `0`, 60 bits)
///
/// # Normative References
///
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
#[test]
fn test_discriminator_in_complex_root_with_target_namespace() {
    // Arrange: schema with namespace-qualified element references in the discriminator XPath expression.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   targetNamespace="urn:nato:stanag:5516:test"
                   xmlns:ms="urn:nato:stanag:5516:test"
                   elementFormDefault="qualified">
      <dfdl:format byteOrder="bigEndian" representation="binary" binaryNumberRep="binary"
                   lengthUnits="bits" lengthKind="explicit" alignment="1" alignmentUnits="bits"/>
      <xs:element name="Word_J12.7I">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="WordFormat_1550-001" type="xs:nonNegativeInteger" dfdl:length="2"/>
            <xs:element name="LabelJSeries_270-004" type="xs:nonNegativeInteger" dfdl:length="5"/>
            <xs:element name="SublabelJSeries_271-005" type="xs:nonNegativeInteger" dfdl:length="3"/>
            <xs:sequence>
              <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator>{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }</dfdl:discriminator>
                </xs:appinfo>
              </xs:annotation>
            </xs:sequence>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="60"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>

      <xs:element name="Message_J12_7">
        <xs:complexType>
          <xs:sequence>
            <xs:element ref="ms:Word_J12.7I"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    // Compile explicitly against `Message_J12_7` so `Word_J12.7I` is parsed as a qualified child ref.
    let compiler = SchemaCompiler::compat();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(
        compiled_res.is_ok(),
        "compile schema: {:?}",
        compiled_res.err()
    );
    let Ok(compiled) = compiled_res else {
        return;
    };

    // Encode `WordFormat=0` (`00`), `Label=12` (`01100`), `Sublabel=7` (`111`) across the top 10 MSB bits (`0x19C0`).
    // Byte 0: `0001_1001` (`0x19`), Byte 1: `1100_0000` (`0xC0`); remaining 60 `data` bits are 0.
    let mut data = alloc::vec![0u8; 9];
    if let Some(b0) = data.first_mut() {
        *b0 = 0x19;
    }
    if let Some(b1) = data.get_mut(1) {
        *b1 = 0xC0;
    }

    // Configure an MSB-first big-endian bit reader bounded to 70 bits (1 Link 16 word out of 72 buffer bits).
    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    // Limit stream to exact 70-bit word length (9 bytes = 72 bits minus 2 trailing pad bits).
    reader.set_bit_limit(Some(70));
    // Act & Assert: inner-sequence discriminator evaluates to true and parsing completes cleanly.
    let mut parser = dfdl_parser::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    assert!(
        parse_res.is_ok(),
        "Expected parse to succeed: {:?}",
        parse_res
    );
}

/// Unit test reproducing the exact discriminator parse error reported when input data does not
/// match the Link 16 J12.7 discriminator:
/// `{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }`.
///
/// Feeds a 70-bit word whose label field decodes to `2` (J2.0) rather than `12`
/// (J12.7) and asserts that `ParserEngine::parse_document` returns a
/// discriminator failure diagnostic naming the full predicate expression.
///
/// # Bit Layout (70 bits, MSB-first, Big-Endian)
///
/// - Byte `0` = `0x04` (`0000_0100`), Byte `1` = `0x00`:
///   - Bits `0..2`: `00` (`WordFormat_1550-001` = `0`)
///   - Bits `2..7`: `00010` (`LabelJSeries_270-004` = `2`, mismatch vs `12`)
///   - Bits `7..10`: `000` (`SublabelJSeries_271-005` = `0`, mismatch vs `7`)
///
/// # Normative References
///
/// - [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
#[test]
fn test_reproduce_discriminator_parse_error() {
    // Arrange: compile the same `Message_J12_7` schema with the J12.7 label/sublabel discriminator.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   targetNamespace="urn:nato:stanag:5516:test"
                   xmlns:ms="urn:nato:stanag:5516:test"
                   elementFormDefault="qualified">
      <dfdl:format byteOrder="bigEndian" representation="binary" binaryNumberRep="binary"
                   lengthUnits="bits" lengthKind="explicit" alignment="1" alignmentUnits="bits"/>
      <xs:element name="Word_J12.7I">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="WordFormat_1550-001" type="xs:nonNegativeInteger" dfdl:length="2"/>
            <xs:element name="LabelJSeries_270-004" type="xs:nonNegativeInteger" dfdl:length="5"/>
            <xs:element name="SublabelJSeries_271-005" type="xs:nonNegativeInteger" dfdl:length="3"/>
            <xs:sequence>
              <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator>{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }</dfdl:discriminator>
                </xs:appinfo>
              </xs:annotation>
            </xs:sequence>
            <xs:element name="data" type="xs:unsignedLong" dfdl:length="60"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>

      <xs:element name="Message_J12_7">
        <xs:complexType>
          <xs:sequence>
            <xs:element ref="ms:Word_J12.7I"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    // Compile explicitly against `Message_J12_7` to match the production entry element.
    let compiler = SchemaCompiler::compat();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(
        compiled_res.is_ok(),
        "compile schema: {:?}",
        compiled_res.err()
    );
    let Ok(compiled) = compiled_res else {
        return;
    };

    // Construct 70 bits with non-matching Label (e.g. Label 2 = J2.0, instead of Label 12 = J12.7):
    // WordFormat: 0 (00), Label: 2 (00010), Sublabel: 0 (000)
    // Bits 0-9: 00 00010 000 -> Byte 0: 0000 0100 = 0x04, Byte 1: 0x00
    let mut data = alloc::vec![0u8; 9];
    if let Some(b0) = data.first_mut() {
        *b0 = 0x04;
    }
    if let Some(b1) = data.get_mut(1) {
        *b1 = 0x00;
    }

    // Act: parse the non-matching 70-bit frame; the inner sequence discriminator must evaluate to false.
    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    // Cap input at 70 bits (exact 1-word frame).
    reader.set_bit_limit(Some(70));
    let mut parser = dfdl_parser::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    // Assert: discriminator failure produces a parse error quoting the exact failed expression.
    assert!(
        parse_res.is_err(),
        "Expected parse to fail with discriminator error"
    );
    // Format the `DFDLError` and verify the failing predicate text is preserved verbatim in diagnostics.
    let err = parse_res.unwrap_err();
    let err_str = alloc::format!("{}", err);
    assert!(
        err_str.contains("Discriminator failed for '{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }'"),
        "Unexpected error message: {}",
        err_str
    );
}

/// Unit test verifying that reusable named groups referenced from both scalar and array sibling contexts reject ambiguous unpredicated path steps.
///
/// The group `tns:g` evaluates `<dfdl:setVariable ref="tns:v">{ ./foo }</dfdl:setVariable>`,
/// where `foo` is scalar in `e1` (`maxOccurs=1`) and an unbounded array in `e2`
/// (`maxOccurs="unbounded"`). Without an index predicate such as `./foo[1]`,
/// static path resolution must fail with an `"Path step is ambiguous"` SDE.
///
/// # Why Multiplicity Is Checked Per Call Site
///
/// Group definitions are lowered in the context of each `<xs:group ref="..."/>`
/// call site so relative path steps validate against the enclosing sequence's
/// actual sibling cardinalities rather than assuming scalar multiplicity.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
#[test]
fn test_polymorphic_group_multiplicity_ambiguity_rejected() {
    // Arrange: reusable group `g` shared across scalar (`e1`) and array (`e2`) `foo` contexts.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:test:poly"
        targetNamespace="urn:test:poly"
        elementFormDefault="unqualified">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <dfdl:defineVariable name="v" type="xs:int"/>
        <xs:group name="g">
            <xs:sequence>
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:setVariable ref="tns:v">{ ./foo }</dfdl:setVariable>
                </xs:appinfo></xs:annotation>
            </xs:sequence>
        </xs:group>
        <xs:element name="r">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="e1">
                        <xs:complexType><xs:sequence>
                            <xs:element name="foo" type="xs:int"/>
                            <xs:group ref="tns:g"/>
                        </xs:sequence></xs:complexType>
                    </xs:element>
                    <xs:element name="e2">
                        <xs:complexType><xs:sequence>
                            <xs:element name="foo" type="xs:int" maxOccurs="unbounded"/>
                            <xs:group ref="tns:g"/>
                        </xs:sequence></xs:complexType>
                    </xs:element>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert: compiler detects the ambiguous unpredicated array step `./foo` when lowering `e2`'s group ref.
    let err = compiler.compile_str(schema_xml).unwrap_err();
    assert!(alloc::format!("{}", err).contains("Path step is ambiguous"));
}

/// Verifies that circular `<dfdl:defineFormat>` `ref` chains are rejected with a cycle SDE.
///
/// Defines `tns:f1` referencing `tns:f2` and `tns:f2` referencing `tns:f1`, then
/// asserts `SchemaCompiler::compile_str` fails with
/// `DFDLErrorKind::SchemaDefinition` and a diagnostic mentioning `"cycle"`.
///
/// # Expected Behavior
///
/// Format inheritance resolution must detect cycles on the active resolution
/// stack and return `DFDLErrorKind::SchemaDefinition` rather than overflowing
/// the call stack.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[test]
fn test_circular_define_format_cycle_rejected() {
    // Arrange: two named formats forming a mutual reference cycle (`f1 -> f2 -> f1`).
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:test:cyc"
        targetNamespace="urn:test:cyc">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineFormat name="f1"><dfdl:format ref="tns:f2"/></dfdl:defineFormat>
            <dfdl:defineFormat name="f2"><dfdl:format ref="tns:f1"/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    // Act & Assert: cycle resolution aborts with a `SchemaDefinition` error citing the cycle.
    let err = compiler.compile_str(schema_xml).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        alloc::format!("{}", err)
            .to_ascii_lowercase()
            .contains("cycle"),
        "expected cycle diagnostic, got: {err}"
    );
}

/// Verifies DFDL §8.1 non-lexical property scoping and `dfdlx:parseUnparsePolicy` compatibility.
///
/// Ensures two scoping invariants:
/// 1. Format properties declared locally on a parent complex element or
///    `<xs:sequence>` (`encoding="EBCDIC-CP-US"`, `byteOrder="littleEndian"`,
///    `ignoreCase="yes"`) are NOT lexically inherited by child `<xs:element>`
///    components; instead, `child` inherits `UTF-8`, `BigEndian`, and
///    `ignoreCase="no"` from the schema-level `<dfdl:format>`.
/// 2. Hierarchical `dfdlx:parseUnparsePolicy` restrictions remain enforced
///    (`parseUnparsePolicy="both"` parent cannot contain a `parseOnly` child).
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099)
#[test]
fn test_section8_1_local_property_non_leakage_and_policy_check() {
    let compiler = SchemaCompiler::compat();

    // Case 1: compile to HIR and inspect resolved properties on `child`.
    // In DFDL §8.1, format properties on an element or sequence apply only to that component,
    // not to descendant elements, which instead resolve against the enclosing schema `<dfdl:format>`.
    // Local encoding / byteOrder / ignoreCase on parent complex element & sequence must NOT leak to child
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format encoding="UTF-8" byteOrder="bigEndian" ignoreCase="no"
            representation="text" lengthKind="delimited"/>
        <xs:element name="root" dfdl:lengthKind="implicit"
            dfdl:encoding="EBCDIC-CP-US" dfdl:byteOrder="littleEndian" dfdl:ignoreCase="yes">
            <xs:complexType>
                <xs:sequence dfdl:encoding="EBCDIC-CP-US" dfdl:ignoreCase="yes">
                    <xs:element name="child" type="xs:string" dfdl:terminator=";"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Compile directly to HIR so we can inspect the lowered term property table.
    let compiled = compiler.compile_hir_str(schema_xml).unwrap();
    let root_id = compiled.root_element_id();
    // Locate the `child` term node (distinct from `root_id`).
    let child_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "child" && t.id != root_id)
        .unwrap();
    // Assert: `child` retains the schema-level default format rather than parent/sequence overrides:
    // - `encoding`: UTF-8 (not EBCDIC-CP-US from `root` or `<xs:sequence>`)
    // - `byte_order`: BigEndian (not LittleEndian from `root`)
    // - `ignore_case`: false (not `yes` from `root` or `<xs:sequence>`)
    assert_eq!(
        child_term.properties.encoding,
        dfdl_core::encoding::EncodingKind::Utf8
    );
    assert_eq!(
        child_term.properties.byte_order,
        dfdl_core::io::ByteOrder::BigEndian
    );
    assert!(!child_term.properties.ignore_case);

    // Case 2: parent requiring `both` (parse+unparse) rejects a `parseOnly` child element
    // because unparsing the parent requires all children to support unparsing.
    // Hierarchical parseUnparsePolicy compatibility check must remain enforced
    let bad_policy_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="root" dfdl:lengthKind="implicit" dfdlx:parseUnparsePolicy="both">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="child" type="xs:string" dfdlx:parseUnparsePolicy="parseOnly"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert: mismatched policy hierarchy triggers a `SchemaDefinition` error.
    let err = compiler.compile_str(bad_policy_xml).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(alloc::format!("{err}").contains("Incompatible parseUnparsePolicy"));
}

/// Verifies strict case-sensitive and namespace-exact root, type, and `@ref` QName lookup.
///
/// Confirms five lookup invariants without permissive fallbacks:
/// 1. Exact local root name `"root"` compiles successfully.
/// 2. Case-mismatched `"Root"` fails with `DFDLErrorKind::SchemaDefinition`.
/// 3. Wrong Clark-notation namespace `"{urn:other}root"` fails with
///    `DFDLErrorKind::SchemaDefinition`.
/// 4. An `<xs:element type="other:MyInt">` referencing a type defined in
///    `urn:real` fails instead of dropping the namespace.
/// 5. An `<xs:element ref="other:target"/>` referencing a global element in
///    `urn:real` fails instead of falling back to `targetNamespace`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[test]
fn test_strict_root_and_ref_lookup_no_case_or_ns_fallback() {
    // Arrange a simple qualified schema defining a single global `root` element in `urn:real`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:real"
        targetNamespace="urn:real"
        elementFormDefault="qualified">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;

    // 1. Exact local root succeeds (matches global `root` in the sole schema `targetNamespace`).
    assert!(compiler
        .compile_str_with_root(schema_xml, Some("root"))
        .is_ok());
    // 2. Wrong case root fails (no eq_ignore_ascii_case fallback)
    // XML element names are strictly case-sensitive (`"Root" != "root"`).
    let err_case = compiler
        .compile_str_with_root(schema_xml, Some("Root"))
        .unwrap_err();
    assert_eq!(err_case.kind, DFDLErrorKind::SchemaDefinition);
    // 3. Wrong namespace root fails (no namespace-dropping fallback)
    // Clark-notation `{urn:other}root` does not match `targetNamespace="urn:real"`.
    let err_ns = compiler
        .compile_str_with_root(schema_xml, Some("{urn:other}root"))
        .unwrap_err();
    assert_eq!(err_ns.kind, DFDLErrorKind::SchemaDefinition);

    // 4. Mismatched named simpleType / complexType namespace fails cleanly (no namespace dropping)
    // `MyInt` is defined in `urn:real`, so `type="other:MyInt"` (`urn:other`) must remain unresolved.
    let bad_type_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:real"
        xmlns:other="urn:other"
        targetNamespace="urn:real"
        elementFormDefault="qualified">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:simpleType name="MyInt">
            <xs:restriction base="xs:int"/>
        </xs:simpleType>
        <xs:element name="wrapper" type="other:MyInt"/>
    </xs:schema>"#;
    // Assert: unresolved cross-namespace type QName raises `SchemaDefinition`.
    let err_type = compiler
        .compile_str_with_root(bad_type_xml, Some("wrapper"))
        .unwrap_err();
    assert_eq!(err_type.kind, DFDLErrorKind::SchemaDefinition);

    // 5. Unresolved element/@ref fails with SchemaDefinition instead of cross-binding to targetNamespace
    // `target` lives in `urn:real`, so `ref="other:target"` (`urn:other`) must fail rather than alias `tns:target`.
    let bad_ref_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:real"
        xmlns:other="urn:other"
        targetNamespace="urn:real"
        elementFormDefault="qualified">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="target" type="xs:int"/>
        <xs:element name="wrapper">
            <xs:complexType><xs:sequence>
                <xs:element ref="other:target"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert: unresolved cross-namespace element `@ref` raises `SchemaDefinition`.
    let err_ref = compiler
        .compile_str_with_root(bad_ref_xml, Some("wrapper"))
        .unwrap_err();
    assert_eq!(err_ref.kind, DFDLErrorKind::SchemaDefinition);
}
