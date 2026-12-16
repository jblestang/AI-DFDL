use super::*;

#[test]
fn test_schema_doc_imports_and_chameleon_includes() {
    // Import namespace mismatch -> SDE
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/actual">
      <xs:element name="sub" type="xs:string"/>
    </xs:schema>"#;
    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/main">
      <xs:import namespace="http://example.com/expected" schemaLocation="sub.xsd"/>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let mut resolver = |loc: &str| -> Option<String> {
        if loc == "sub.xsd" {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    assert!(compiler.compile_str_with_resolver(main_xsd, &mut resolver).is_err());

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
    let mut cham_resolver = |loc: &str| -> Option<String> {
        if loc == "cham.xsd" {
            Some(String::from(chameleon_xsd))
        } else {
            None
        }
    };
    let res = compiler.compile_str_with_resolver(main_chameleon, &mut cham_resolver);
    assert!(res.is_ok(), "Failed chameleon compile: {:?}", res.err());
}

#[test]
fn test_schema_doc_definition_errors() {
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
    assert!(SchemaCompiler::new().compile_str(schema_dup_group).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_dup_ct).is_err());

    // Duplicate simpleType name -> SDE
    let schema_dup_st = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_dup_st).is_err());

    // ComplexType with sequence hiddenGroupRef -> SDE
    let schema_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:string" dfdl:inputValueCalc="{ 'x' }"/></xs:sequence></xs:group>
      <xs:complexType name="CT">
        <xs:sequence dfdl:hiddenGroupRef="hg"/>
      </xs:complexType>
      <xs:element name="root" type="CT"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_ct_hgr).is_err());

    // SimpleType with repType but no enumeration -> SDE
    let schema_rep_no_enum = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://example.com/dfdlx">
      <xs:simpleType name="RepST" dfdlx:repType="xs:int">
        <xs:restriction base="xs:string"/>
      </xs:simpleType>
      <xs:element name="root" type="RepST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_rep_no_enum).is_err());

    // SimpleType with whitespace in restriction base -> SDE
    let schema_ws_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="WsST">
        <xs:restriction base=" xs:string "/>
      </xs:simpleType>
      <xs:element name="root" type="WsST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_ws_base).is_err());
}

#[test]
fn test_schema_location_resolution_helper() {
    use crate::compiler::schema_doc::resolve_schema_location;

    // Absolute and URI schemes returned verbatim
    assert_eq!(resolve_schema_location(None, "/abs/path.xsd"), "/abs/path.xsd");
    assert_eq!(resolve_schema_location(Some("base/"), "http://example.com/a.xsd"), "http://example.com/a.xsd");
    assert_eq!(resolve_schema_location(Some("base/"), "urn:dfdl:test"), "urn:dfdl:test");
    assert_eq!(resolve_schema_location(None, "rel.xsd"), "rel.xsd");

    // Relative with slash
    assert_eq!(resolve_schema_location(Some("dir/main.xsd"), "sub.xsd"), "dir/sub.xsd");
    assert_eq!(resolve_schema_location(Some("dir/sub/main.xsd"), "../other.xsd"), "dir/other.xsd");
    assert_eq!(resolve_schema_location(Some("/root/dir/main.xsd"), "../peer/other.xsd"), "/root/peer/other.xsd");
    assert_eq!(resolve_schema_location(Some("no_slash"), "sub.xsd"), "sub.xsd");
}

#[test]
fn test_groups_validation_and_errors() {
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
    assert!(SchemaCompiler::new().compile_str(schema_choice_opt).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_choice_arr_def).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_choice_dup).is_err());

    // Group definition with hiddenGroupRef -> SDE
    let schema_grp_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:string" dfdl:inputValueCalc="{ '1' }"/></xs:sequence></xs:group>
      <xs:group name="badGrp">
        <xs:sequence dfdl:hiddenGroupRef="hg"/>
      </xs:group>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_grp_hgr).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_seq_hgr_children).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_diff_types).is_err());
}

#[test]
fn test_lower_choice_dispatch_keys_and_ranges() {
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
    let res = SchemaCompiler::new().compile_str(schema_dispatch);
    assert!(res.is_ok(), "Failed choice dispatch compile: {:?}", res.err());
}

#[test]
fn test_lower_sequence_delimiters_and_suppression() {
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
    assert!(SchemaCompiler::new().compile_str(schema_seq_sep).is_ok());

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
    assert!(SchemaCompiler::new().compile_str(schema_prefix_sep).is_ok());
}

#[test]
fn test_lower_text_numbers_and_booleans_formatting() {
    // Text number with pattern, standard decimal/grouping separators, exponent rep
    let schema_text_num = r##"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="num" type="xs:decimal" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="8"
        dfdl:textNumberPattern="#,##0.00" dfdl:textStandardDecimalSeparator="."
        dfdl:textStandardGroupingSeparator="," dfdl:textStandardExponentRep="E"
        dfdl:textNumberRounding="pattern" dfdl:textNumberCheckPolicy="lax"/>
    </xs:schema>"##;
    assert!(SchemaCompiler::new().compile_str(schema_text_num).is_ok());

    // Text boolean with true/false reps, pad character, justification
    let schema_text_bool = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="b" type="xs:boolean" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="4"
        dfdl:textBooleanTrueRep="TRUE" dfdl:textBooleanFalseRep="FALS"
        dfdl:textBooleanJustification="center" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="_"/>
    </xs:schema>"#;
    let res = SchemaCompiler::new().compile_str(schema_text_bool);
    assert!(res.is_ok(), "text_bool err: {:?}", res.err());
}

#[test]
fn test_lower_alignment_skips_and_occurs() {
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
    let res = SchemaCompiler::new().compile_str(schema_align);
    assert!(res.is_ok(), "align err: {:?}", res.err());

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
    assert!(SchemaCompiler::new().compile_str(schema_occurs).is_ok());
}

#[test]
fn test_lower_binary_types_and_representations() {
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
    let res = SchemaCompiler::new().compile_str(schema_packed);
    assert!(res.is_ok(), "packed err: {:?}", res.err());
}

#[test]
fn test_lower_validation_error_paths() {
    // minOccurs > maxOccurs -> SDE
    let schema_min_gt_max = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string" minOccurs="5" maxOccurs="2"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_min_gt_max).is_err());

    // occursCountKind="fixed" with minOccurs != maxOccurs -> SDE
    let schema_fixed_mismatch = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" minOccurs="1" maxOccurs="3" dfdl:occursCountKind="fixed"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_fixed_mismatch).is_err());

    // occursCountKind="expression" without dfdl:occursCount -> SDE
    let schema_expr_missing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" minOccurs="0" maxOccurs="5" dfdl:occursCountKind="expression"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_expr_missing).is_err());

    // Binary data with lengthKind="delimited" -> SDE
    let schema_bin_delim = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_bin_delim).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_min_gt_max_inc).is_err());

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
    assert!(SchemaCompiler::new().compile_str(schema_both_min).is_err());
}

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

    let compiler = SchemaCompiler::new();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(compiled_res.is_ok(), "compile schema: {:?}", compiled_res.err());
    let Ok(compiled) = compiled_res else {
        return;
    };

    // Word 1 (70 bits): w_type = 0 (2 bits: 00), continuation = 1 (1 bit: 1), data = 0 (64 bits: 0), data_extra = 0 (3 bits: 000). Total: 70 bits.
    // Word 2 (70 bits): w_type = 1 (2 bits: 01), data = 0 (64 bits: 0), data_extra = 0 (4 bits: 0000). Total: 70 bits.
    // Total bits = 140 bits = 17.5 bytes -> 18 bytes (144 bits with 4 bits trailing padding).
    let mut data = alloc::vec![0u8; 18];
    // In Word 1, bits 0-1: 00, bit 2: 1. So byte 0 has bit 2 set = 0b0010_0000 = 0x20.
    if let Some(b0) = data.first_mut() {
        *b0 = 0x20;
    }

    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    // Set bit limit to exactly 140 bits
    reader.set_bit_limit(Some(140));
    let mut parser = dfdl_core::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    assert!(parse_res.is_ok(), "Expected parse to succeed but got {:?}", parse_res);
    if let Ok(doc) = parse_res {
        assert!(doc.root.is_some(), "root exists");
        if let Some(root) = doc.root {
            assert_eq!(root.children.len(), 2);
        }
    }
}

#[test]
fn test_discriminator_in_complex_root_with_target_namespace() {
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

    let compiler = SchemaCompiler::new();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(compiled_res.is_ok(), "compile schema: {:?}", compiled_res.err());
    let Ok(compiled) = compiled_res else {
        return;
    };

    let mut data = alloc::vec![0u8; 9];
    if let Some(b0) = data.first_mut() {
        *b0 = 0x19;
    }
    if let Some(b1) = data.get_mut(1) {
        *b1 = 0xC0;
    }

    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(70));
    let mut parser = dfdl_core::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    assert!(parse_res.is_ok(), "Expected parse to succeed: {:?}", parse_res);
}

/// Unit test reproducing the exact discriminator parse error reported when input data does not
/// match the Link 16 J12.7 discriminator:
/// '{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }'.
#[test]
fn test_reproduce_discriminator_parse_error() {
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

    let compiler = SchemaCompiler::new();
    let compiled_res = compiler.compile_str_with_root(schema_xml, Some("Message_J12_7"));
    assert!(compiled_res.is_ok(), "compile schema: {:?}", compiled_res.err());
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

    let src = dfdl_core::io::SliceByteSource::new(&data);
    let mut reader = dfdl_core::io::BitReader::new(
        src,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(70));
    let mut parser = dfdl_core::ParserEngine::new(&compiled, &mut reader);
    let parse_res = parser.parse_document();
    assert!(parse_res.is_err(), "Expected parse to fail with discriminator error");
    let err = parse_res.unwrap_err();
    let err_str = alloc::format!("{}", err);
    assert!(
        err_str.contains("Discriminator failed for '{ ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7 }'"),
        "Unexpected error message: {}",
        err_str
    );
}

/// Unit test verifying that reusable named groups referenced from both scalar and array sibling contexts reject ambiguous unpredicated path steps.
#[test]
fn test_polymorphic_group_multiplicity_ambiguity_rejected() {
    let compiler = SchemaCompiler::new();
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
    let err = compiler.compile_str(schema_xml).unwrap_err();
    assert!(alloc::format!("{}", err).contains("Path step is ambiguous"));
}

#[test]
fn test_circular_define_format_cycle_rejected() {
    let compiler = SchemaCompiler::new();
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
    let err = compiler.compile_str(schema_xml).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        alloc::format!("{}", err).to_ascii_lowercase().contains("cycle"),
        "expected cycle diagnostic, got: {err}"
    );
}

#[test]
fn test_section8_1_local_property_non_leakage_and_policy_check() {
    let compiler = SchemaCompiler::new();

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
    let compiled = compiler.compile_hir_str(schema_xml).unwrap();
    let root_id = compiled.root_element_id();
    let child_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "child" && t.id != root_id)
        .unwrap();
    assert_eq!(
        child_term.properties.encoding,
        dfdl_core::encoding::EncodingKind::Utf8
    );
    assert_eq!(
        child_term.properties.byte_order,
        dfdl_core::io::ByteOrder::BigEndian
    );
    assert!(!child_term.properties.ignore_case);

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
    let err = compiler.compile_str(bad_policy_xml).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(alloc::format!("{err}").contains("Incompatible parseUnparsePolicy"));
}

#[test]
fn test_strict_root_and_ref_lookup_no_case_or_ns_fallback() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:real"
        targetNamespace="urn:real"
        elementFormDefault="qualified">
        <dfdl:format encoding="UTF-8" representation="text" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;

    // 1. Exact local root succeeds
    assert!(compiler.compile_str_with_root(schema_xml, Some("root")).is_ok());
    // 2. Wrong case root fails (no eq_ignore_ascii_case fallback)
    let err_case = compiler.compile_str_with_root(schema_xml, Some("Root")).unwrap_err();
    assert_eq!(err_case.kind, DFDLErrorKind::SchemaDefinition);
    // 3. Wrong namespace root fails (no namespace-dropping fallback)
    let err_ns = compiler
        .compile_str_with_root(schema_xml, Some("{urn:other}root"))
        .unwrap_err();
    assert_eq!(err_ns.kind, DFDLErrorKind::SchemaDefinition);

    // 4. Mismatched named simpleType / complexType namespace fails cleanly (no namespace dropping)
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
    let err_type = compiler
        .compile_str_with_root(bad_type_xml, Some("wrapper"))
        .unwrap_err();
    assert_eq!(err_type.kind, DFDLErrorKind::SchemaDefinition);

    // 5. Unresolved element/@ref fails with SchemaDefinition instead of cross-binding to targetNamespace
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
    let err_ref = compiler
        .compile_str_with_root(bad_ref_xml, Some("wrapper"))
        .unwrap_err();
    assert_eq!(err_ref.kind, DFDLErrorKind::SchemaDefinition);
}
