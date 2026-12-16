use super::*;
use crate::resolver::MapResolver;

const HDR: &str = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;
const FMT: &str = r#"<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" encoding="UTF-8" representation="text" lengthKind="delimited" lengthUnits="bytes" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardZeroRep="" textPadKind="none" textTrimKind="none" emptyValueDelimiterPolicy="none" initiatedContent="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" sequenceKind="ordered" occursCountKind="implicit" ignoreCase="no" nilKind="literalValue" nilValueDelimiterPolicy="none" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0" calendarPatternKind="implicit" calendarTimeZone="UTC"/>"#;

/// Compiles `body` wrapped in a standard DFDL schema header.
fn compile_std(body: &str) -> DFDLResult<CompiledSchema> {
    let doc = alloc::format!("<xs:schema {HDR}>\n{FMT}\n{body}\n</xs:schema>");
    SchemaCompiler::new().compile_hir_str(&doc)
}

/// Asserts that `schema` fails compilation with `SchemaDefinition`.
fn assert_sde(schema: &str, expected: &str, label: &str) {
    let res = SchemaCompiler::new().compile_str(schema);
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition, "{label}: {err:?}");
    let msg = alloc::format!("{err}");
    assert!(
        expected.is_empty() || msg.contains(expected),
        "{label}: expected '{expected}' in '{msg}'"
    );
}

/// Asserts that multi-file schema compilation via `resolver` fails with SDE.
fn assert_resolver_sde(
    schema: &str,
    resolver: MapResolver,
    root: Option<&str>,
    expected: &str,
    label: &str,
) {
    let (res, _) = SchemaCompiler::new().compile_str_with_resolver_root_and_warnings(
        schema, resolver, root,
    );
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition, "{label}: {err:?}");
    let msg = alloc::format!("{err}");
    assert!(
        expected.is_empty() || msg.contains(expected),
        "{label}: expected '{expected}' in '{msg}'"
    );
}

/// P0-15, P0-23, P0-26: Variable cycles, undefined variables, invalid expression syntax,
/// valid logical comparisons, `occursCount` arithmetic, and non-hardcoded group paths.
#[test]
fn test_wave_s3_p0_15_p0_23_p0_26_variables_and_expressions() {
    // Undeclared variable in inputValueCalc and setVariable must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:int" dfdl:inputValueCalc="{{ $tns:missing + 1 }}"/>
            </xs:schema>"#
        ),
        "",
        "P0-15 undeclared IVC var",
    );

    // Cyclic defineVariable default values must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:v" xmlns:tns="urn:v">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              {FMT}
              <dfdl:defineVariable name="a" type="xs:int" defaultValue="{{ $tns:b }}"/>
              <dfdl:defineVariable name="b" type="xs:int" defaultValue="{{ $tns:a }}"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="root" type="xs:string"/>
            </xs:schema>"#
        ),
        "",
        "P0-15 cyclic defineVariable",
    );

    // P0-26: AST-based expression validation accepts valid comparisons & arithmetic.
    assert!(compile_std(
        r#"<xs:element name="root">
          <xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="1"/>
            <xs:element name="flag" type="xs:boolean" dfdl:inputValueCalc="{ 'a' eq 'b' }"/>
            <xs:element name="item" type="xs:string" maxOccurs="unbounded"
              dfdl:occursCountKind="expression" dfdl:occursCount="{ 1 + ../n }"
              dfdl:lengthKind="explicit" dfdl:length="1"/>
          </xs:sequence></xs:complexType>
        </xs:element>"#
    )
    .is_ok());

    // P0-26: disallow_expression_result_coercion tunable rejects String->Boolean IVC via AST hint.
    let mut strict_compiler = SchemaCompiler::new();
    strict_compiler.disallow_expression_result_coercion = true;
    let coerce_err = strict_compiler
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" representation="text" lengthKind="delimited"/>
            <xs:element name="root" type="xs:boolean" dfdl:inputValueCalc="{{ 'true' }}"/>
            </xs:schema>"#
        ))
        .unwrap_err();
    assert!(alloc::format!("{coerce_err}").contains("Boolean"));

    // P0-23: Relative path with `.` and literal strings must not trigger fake ambiguity.
    assert!(compile_std(
        r#"<xs:group name="G"><xs:sequence>
          <xs:element name="a" type="xs:string" dfdl:inputValueCalc="{ 'tag' }"/>
        </xs:sequence></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:group ref="G"/>
          <xs:element name="tag" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());
}

/// P0-24: `prefixLengthType` missing, disallowed lengths, nesting depth > 1, cycles,
/// `prefixIncludesPrefixLength="yes"` lengthUnits on built-ins, and §8.3 overlaps.
#[test]
fn test_wave_s3_p0_24_prefix_length_validation() {
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"/>
            </xs:schema>"#
        ),
        "prefixLengthType",
        "P0-24 missing prefixLengthType",
    );

    // Nested prefixed >= 2 levels deep must raise SDE; 1 level nested must succeed.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:p" xmlns:tns="urn:p">{FMT}
            <xs:simpleType name="p3" dfdl:lengthKind="explicit" dfdl:length="1"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p3"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p2"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p1"/>
            </xs:schema>"#
        ),
        "Nested",
        "P0-24 2-level nested prefixLengthType",
    );

    assert!(SchemaCompiler::new()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:p" xmlns:tns="urn:p">{FMT}
            <xs:simpleType name="p2" dfdl:lengthKind="explicit" dfdl:length="1"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p2"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p1"/>
            </xs:schema>"#
        ))
        .is_ok());

    // prefixIncludesPrefixLength="yes" with built-in xs:int prefix (bytes) vs element bits -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"
              dfdl:prefixLengthType="xs:int" dfdl:lengthUnits="bits"
              dfdl:prefixIncludesPrefixLength="yes"/>
            </xs:schema>"#
        ),
        "lengthUnits",
        "P0-24 built-in prefixIncludesPrefixLength units mismatch",
    );

    // xs:positiveInteger is excluded and disallowed as prefixLengthType.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"
              dfdl:prefixLengthType="xs:positiveInteger"/>
            </xs:schema>"#
        ),
        "",
        "P0-24 positiveInteger prefix",
    );
}

/// P0-25 & P0-27: Removing `global_format.bindings().len()` bypasses and guarding
/// inherited properties strictly by component applicability (§7.1).
#[test]
fn test_wave_s3_p0_25_and_p0_27_inherited_applicability_and_no_bypass() {
    // Even with >= 6 global format bindings and outputValueCalc, binary byteOrder is still checked.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format encoding="UTF-8" alignment="1" alignmentUnits="bytes"
              leadingSkip="0" trailingSkip="0" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="root" type="xs:int" dfdl:representation="binary" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "byteOrder",
        "P0-25 no >5 bindings bypass",
    );

    // OutputValueCalc must still validate required representation properties (not bypassed).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" lengthKind="delimited"/>
            <xs:element name="root" type="xs:int" dfdl:outputValueCalc="{{ 1 }}"/>
            </xs:schema>"#
        ),
        "representation",
        "P0-25 OVC still requires representation",
    );

    // P0-27: Inherited zoned/V/base-16/packed/characters/useNilForDefault on format
    // must NOT reject unrelated string or complex elements.
    assert!(SchemaCompiler::new()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
              encoding="UTF-8" representation="text" lengthKind="delimited"
              textNumberRep="zoned" textNumberPattern="'V'00" textStandardBase="16"
              textStandardDecimalSeparator="." textStandardGroupingSeparator=","
              useNilForDefault="yes" lengthUnits="characters"
              binaryNumberRep="packed" binaryPackedSignCodes="C D F C"/>
            <xs:element name="root">
              <xs:complexType><xs:sequence>
                <xs:element name="s" type="xs:string"/>
                <xs:element name="f" type="xs:float" dfdl:representation="binary"
                  dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"
                  dfdl:binaryFloatRep="ieee"/>
              </xs:sequence></xs:complexType>
            </xs:element>
            </xs:schema>"#
        ))
        .is_ok());
}

/// P0-28 & P1-23: Booleans (`textPadKind="padChar"`, overlap, binary bit width),
/// `binaryPackedSignCodes`, calendar, escape conflicts, and text float reps.
#[test]
fn test_wave_s3_p0_28_and_p1_23_repr_and_escape_validation() {
    // P0-28: Differing true/false boolean reps allowed when textPadKind="padChar".
    assert!(compile_std(
        r#"<xs:element name="b" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="5"
          dfdl:textPadKind="padChar" dfdl:textBooleanPadCharacter="%SP;"
          dfdl:textBooleanTrueRep="true" dfdl:textBooleanFalseRep="false"/>"#
    )
    .is_ok());

    // P0-28: Overlapping or empty boolean reps rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"
              dfdl:textBooleanTrueRep="1" dfdl:textBooleanFalseRep="1"/>
            </xs:schema>"#
        ),
        "identical token",
        "P0-28 overlapping boolean reps",
    );

    // P1-23: binaryPackedSignCodes missing or invalid must fail.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="p" type="xs:int" dfdl:representation="binary"
              dfdl:binaryNumberRep="packed" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "binaryPackedSignCodes",
        "P1-23 missing binaryPackedSignCodes",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="p" type="xs:int" dfdl:representation="binary"
              dfdl:binaryNumberRep="packed" dfdl:binaryPackedSignCodes="C C F C"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "binaryPackedSignCodes",
        "P1-23 duplicate pos/neg sign codes",
    );

    // P1-23: binaryBoolean negative or out-of-width values rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bits"
              dfdl:binaryBooleanTrueRep="9" dfdl:binaryBooleanFalseRep="0"/>
            </xs:schema>"#
        ),
        "",
        "P1-23 binaryBooleanTrueRep out of 2-bit range",
    );

    // P1-23: binaryCalendarRep="packed" invalid bit length & invalid calendarTimeZone rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:dateTime" dfdl:representation="binary"
              dfdl:binaryCalendarRep="packed" dfdl:binaryPackedSignCodes="C D F C"
              dfdl:lengthKind="explicit" dfdl:length="7" dfdl:lengthUnits="bits"
              dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMddHHmmss"/>
            </xs:schema>"#
        ),
        "",
        "P1-23 packed calendar bit multiple of 4",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:date" dfdl:calendarTimeZone="INVALID_TZ"
              dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd"/>
            </xs:schema>"#
        ),
        "calendarTimeZone",
        "P1-23 invalid calendarTimeZone",
    );

    // P1-23: Escape character entity conflicts with initiator -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              {FMT}
              <dfdl:defineEscapeScheme name="es">
                <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="%WSP;"
                  escapeEscapeCharacter="" extraEscapedCharacters=""/>
              </dfdl:defineEscapeScheme>
            </xs:appinfo></xs:annotation>
            <xs:element name="s" type="xs:string" dfdl:escapeSchemeRef="es" dfdl:initiator=" "/>
            </xs:schema>"#
        ),
        "escape",
        "P1-23 entity escapeCharacter vs initiator conflict",
    );

    // P1-23: Text float requires textStandardInfinityRep and NaNRep.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="f" type="xs:float" dfdl:textStandardExponentRep="E"/>
            </xs:schema>"#
        ),
        "textStandard",
        "P1-23 float missing inf/nan reps",
    );

    // P1-23: Decimal/int with unquoted 'E' requires textStandardExponentRep.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:decimal" dfdl:textNumberPattern="0.0E0"/>
            </xs:schema>"#
        ),
        "textStandardExponentRep",
        "P1-23 unquoted E without exponentRep",
    );
}

/// P1-1..P1-4: Excluded XSD types, excluded/per-element XSD attrs, `xs:union`, `xs:group/@minOccurs`.
#[test]
fn test_wave_s3_p1_1_to_p1_4_xsd_subset_enforcement() {
    for bad_ty in [
        "xs:positiveInteger",
        "xs:nonPositiveInteger",
        "xs:negativeInteger",
        "xs:normalizedString",
        "xs:token",
        "xs:language",
        "xs:Name",
        "xs:NCName",
        "xs:anyURI",
    ] {
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR}>{FMT}<xs:element name="x" type="{bad_ty}"/></xs:schema>"#
            ),
            "",
            bad_ty,
        );
    }

    // xs:anyURI WITH dfdlx:objectKind="bytes" IS valid (Daffodil extension).
    assert!(SchemaCompiler::new()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            {FMT}
            <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ))
        .is_ok());

    // P1-2: Excluded XSD attributes and bad minOccurs/maxOccurs placements rejected.
    assert_sde(
        &alloc::format!(
            r##"<xs:schema {HDR} blockDefault="#all">{FMT}<xs:element name="x" type="xs:string"/></xs:schema>"##
        ),
        "",
        "P1-2 blockDefault on schema",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:complexType name="CT" abstract="true"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            <xs:element name="x" type="CT"/>
            </xs:schema>"#
        ),
        "",
        "P1-2 abstract on complexType",
    );

    // P1-3: Top-level and inline xs:union resolve by actual member base type (no substring guessing).
    let named_union_res = compile_std(
        r#"<xs:simpleType name="MyIntNamedUnion"><xs:union memberTypes="xs:string"/></xs:simpleType>
        <xs:element name="x" type="MyIntNamedUnion"/>"#,
    );
    assert!(named_union_res.is_ok(), "named xs:union compiles by member base: {:?}", named_union_res.err());
    if let Ok(named_union) = named_union_res {
        if let Some(nu_term) = named_union.get_term(named_union.root_element_id()) {
            if let TermKind::Element(ref el) = nu_term.kind {
                assert_eq!(el.type_ir, CompiledType::Simple(DfdlSimpleType::String));
            }
        }
    }
    assert!(compile_std(
        r#"<xs:element name="x">
          <xs:simpleType><xs:union memberTypes="xs:int"/></xs:simpleType>
        </xs:element>"#
    )
    .is_ok());

    // P1-4: minOccurs / maxOccurs on <xs:group ref> rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="G"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group>
            <xs:element name="root"><xs:complexType><xs:sequence>
              <xs:group ref="G" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "",
        "P1-4 group ref occurs",
    );
}

/// P1-18 & P1-19: XSD facets, derived integer preservation, pattern OR-ing, defaults.
#[test]
fn test_wave_s3_p1_18_and_p1_19_facets_and_defaults() {
    // P1-18: fractionDigits="0" valid on xs:int; fractionDigits="2" invalid on xs:integer.
    assert!(compile_std(
        r#"<xs:element name="i"><xs:simpleType><xs:restriction base="xs:int">
          <xs:fractionDigits value="0"/>
        </xs:restriction></xs:simpleType></xs:element>"#
    )
    .is_ok());
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="i"><xs:simpleType><xs:restriction base="xs:integer">
              <xs:fractionDigits value="2"/>
            </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        ),
        "fractionDigits",
        "P1-18 fractionDigits=2 on xs:integer",
    );

    // P1-18: Ordering facets rejected on xs:boolean / xs:hexBinary / xs:string.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s"><xs:simpleType><xs:restriction base="xs:string">
              <xs:minInclusive value="a"/>
            </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        ),
        "",
        "P1-18 ordering facet on string",
    );

    // P1-18: Multiple xs:pattern facets OR-combine (default "B" matches second pattern).
    assert!(compile_std(
        r#"<xs:element name="p" default="B"><xs:simpleType><xs:restriction base="xs:string">
          <xs:pattern value="A"/>
          <xs:pattern value="B"/>
        </xs:restriction></xs:simpleType></xs:element>"#
    )
    .is_ok());

    // P1-19: Whitespace preserved on xs:string @default, and `{foo}` treated literally.
    let compiled_res = compile_std(
        r#"<xs:element name="s" type="xs:string" default="  hi  "/>
        <xs:element name="lit" type="xs:string" default="{notAnExpr}"/>"#,
    );
    assert!(compiled_res.is_ok(), "string default compile: {:?}", compiled_res.err());
    if let Ok(compiled) = compiled_res {
        if let Some(root) = compiled.get_term(compiled.root_element_id()) {
            if let TermKind::Element(ref el) = root.kind {
                assert_eq!(el.default_value, Some(DfdlValue::String(String::from("  hi  "))));
            }
        }
    }
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2" default="ZZZZ"/>
            </xs:schema>"#
        ),
        "",
        "P1-19 invalid hexBinary default",
    );
}

/// P1-20, P1-21, P1-22: Encoding/alignment/bitOrder, `xs:hexBinary` coercion, `nillable`.
#[test]
fn test_wave_s3_p1_20_to_p1_22_encoding_hexbinary_and_nil() {
    // P1-20: Custom unknown encoding rejected, power-of-2 bytes alignment enforced, LSBF+UTF-16BE rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:encoding="UNKNOWN-ENC"/>
            </xs:schema>"#
        ),
        "Unsupported encoding",
        "P1-20 unknown encoding",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:alignment="3" dfdl:alignmentUnits="bytes"/>
            </xs:schema>"#
        ),
        "power of 2",
        "P1-20 non-power-of-2 bytes alignment",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:encoding="UTF-16BE"
              dfdl:byteOrder="littleEndian" dfdl:bitOrder="leastSignificantBitFirst"/>
            </xs:schema>"#
        ),
        "leastSignificantBitFirst",
        "P1-20 LSBF with UTF-16BE",
    );

    // P1-21: hexBinary coerced to Representation::Binary even under text default format.
    let hb_res = compile_std(
        r#"<xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>"#,
    );
    assert!(hb_res.is_ok(), "hexBinary with text format: {:?}", hb_res.err());
    if let Ok(hb) = hb_res {
        if let Some(t) = hb.get_term(hb.root_element_id()) {
            assert_eq!(t.properties.representation, Representation::Binary);
        }
    }

    // P1-21: hexBinary with pattern requires ISO-8859-1.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="pattern" dfdl:lengthPattern=".."/>
            </xs:schema>"#
        ),
        "ISO-8859-1",
        "P1-21 hexBinary pattern encoding",
    );

    // P1-21: text xs:boolean with lengthKind="implicit" rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:lengthKind="implicit"
              dfdl:textBooleanTrueRep="T" dfdl:textBooleanFalseRep="F"/>
            </xs:schema>"#
        ),
        "implicit",
        "P1-21 text boolean implicit",
    );

    // P1-22: nillable checks (missing nilValue, complex non-%ES;, literalCharacter+delimited, bad logicalValue).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" representation="text" lengthKind="delimited"/>
            <xs:element name="x" type="xs:string" nillable="true"/>
            </xs:schema>"#
        ),
        "nilValue",
        "P1-22 missing nilValue",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="c" nillable="true" dfdl:nilValue="NIL">
              <xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            </xs:element>
            </xs:schema>"#
        ),
        "%ES;",
        "P1-22 complex nillable non-ES",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="x" type="xs:string" nillable="true"
              dfdl:nilKind="literalCharacter" dfdl:nilValue="-"/>
            </xs:schema>"#
        ),
        "literalCharacter",
        "P1-22 literalCharacter on delimited",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="x" type="xs:int" nillable="true"
              dfdl:nilKind="logicalValue" dfdl:nilValue="notAnInt"/>
            </xs:schema>"#
        ),
        "",
        "P1-22 logicalValue type check",
    );
}

/// P1-24, P1-25, P1-26: Model groups (`initiatedContent`, `choiceDispatchKey`, UPA namespaces,
/// `sequenceKind="unordered"`, `hiddenGroupRef`), cross-NS enumeration subsets, and `dfdlx:repType`.
#[test]
fn test_wave_s3_p1_24_to_p1_26_groups_subsets_and_reptype() {
    // P1-24: initiatedContent="yes" rejects `initiator="A %ES;"` and allows IVC elements.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:initiatedContent="yes">
                <xs:element name="a" type="xs:string" dfdl:initiator="A %ES;"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "initiatedContent",
        "P1-24 A %ES; initiator rejected",
    );
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType>
          <xs:sequence dfdl:initiatedContent="yes">
            <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:emptyValueDelimiterPolicy="initiator"/>
            <xs:element name="c" type="xs:string" dfdl:inputValueCalc="{ ../a }"/>
          </xs:sequence>
        </xs:complexType></xs:element>"#
    )
    .is_ok());

    // P1-24: choiceDispatchKey="" inactive (valid with initiatedContent="yes"); non-expr rejected.
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType>
          <xs:choice dfdl:choiceDispatchKey="" dfdl:initiatedContent="yes">
            <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:emptyValueDelimiterPolicy="initiator"/>
            <xs:element name="b" type="xs:string" dfdl:initiator="B:" dfdl:emptyValueDelimiterPolicy="initiator"/>
          </xs:choice>
        </xs:complexType></xs:element>"#
    )
    .is_ok());
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:choice dfdl:choiceDispatchKey="notAnExpr">
                <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1"/>
              </xs:choice>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "choiceDispatchKey",
        "P1-24 non-expr choiceDispatchKey",
    );

    // P1-24: choice branch key inherited via dfdl:ref succeeds; unordered sequence empty via ref fails.
    assert!(compile_std(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineFormat name="br1"><dfdl:format choiceBranchKey="k1"/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="k" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
          <xs:choice dfdl:choiceDispatchKey="{ ./k }">
            <xs:element name="a" type="xs:string" dfdl:ref="br1"/>
          </xs:choice>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:defineFormat name="unord"><dfdl:format sequenceKind="unordered"/></dfdl:defineFormat>
            </xs:appinfo></xs:annotation>
            <xs:element name="r" dfdl:lengthKind="explicit" dfdl:length="0"><xs:complexType>
              <xs:sequence dfdl:ref="unord"/>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "Unordered",
        "P1-24 empty unordered via ref",
    );

    // P1-24: Unordered sequence rejects valid inputValueCalc on member.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:sequenceKind="unordered">
                <xs:element name="a" type="xs:int" dfdl:inputValueCalc="{{ 42 }}"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "inputValueCalc",
        "P1-24 IVC inside unordered sequence",
    );

    // P1-24: hiddenGroupRef rejects direct statements (`assert`), and unseparated text+binary passes.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="G"><xs:sequence><xs:element name="h" type="xs:int" dfdl:outputValueCalc="{{ 1 }}"/></xs:sequence></xs:group>
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:sequence dfdl:hiddenGroupRef="G">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:assert>{{ true() }}</dfdl:assert>
                </xs:appinfo></xs:annotation>
              </xs:sequence>
              <xs:element name="v" type="xs:int"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "hiddenGroupRef",
        "P1-24 assert on hiddenGroupRef",
    );
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="s" type="xs:string" dfdl:terminator=","/>
          <xs:element name="n" type="xs:int" dfdl:representation="binary"
            dfdl:encoding="ISO-8859-1" dfdl:lengthKind="explicit" dfdl:length="4"/>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());

    // P1-25: Cross-namespace derived simpleTypes with same local name & enum subset must succeed.
    let mut resolver = MapResolver::new();
    resolver.add(
        "base.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:base" xmlns:b="urn:base">
            <xs:simpleType name="Code"><xs:restriction base="xs:string">
              <xs:enumeration value="A"/><xs:enumeration value="B"/>
            </xs:restriction></xs:simpleType>
            </xs:schema>"#
        ),
    );
    let main_schema = alloc::format!(
        r#"<xs:schema {HDR} targetNamespace="urn:top" xmlns:t="urn:top" xmlns:b="urn:base">
        <xs:import namespace="urn:base" schemaLocation="base.dfdl.xsd"/>
        {FMT}
        <xs:simpleType name="Code"><xs:restriction base="b:Code">
          <xs:enumeration value="A"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r" type="t:Code"/>
        </xs:schema>"#
    );
    let (res, _) = SchemaCompiler::new().compile_str_with_resolver_root_and_warnings(
        &main_schema, resolver, None,
    );
    assert!(res.is_ok(), "P1-25 cross-NS enum subset err: {:?}", res.err());

    // P1-24: Cross-namespace choice branches sharing local name `x` pass UPA cleanly.
    let mut upa_res = MapResolver::new();
    upa_res.add(
        "a.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:a"><xs:element name="x" type="xs:string"/></xs:schema>"#
        ),
    );
    upa_res.add(
        "b.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:b"><xs:element name="x" type="xs:int"/></xs:schema>"#
        ),
    );
    let upa_main = alloc::format!(
        r#"<xs:schema {HDR} targetNamespace="urn:m" xmlns:a="urn:a" xmlns:b="urn:b">
        <xs:import namespace="urn:a" schemaLocation="a.dfdl.xsd"/>
        <xs:import namespace="urn:b" schemaLocation="b.dfdl.xsd"/>
        {FMT}
        <xs:element name="r"><xs:complexType><xs:choice>
          <xs:element ref="a:x" dfdl:initiator="A:"/>
          <xs:element ref="b:x" dfdl:initiator="B:"/>
        </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let (upa_compiled, _) = SchemaCompiler::new()
        .compile_str_with_resolver_root_and_warnings(&upa_main, upa_res, None);
    assert!(upa_compiled.is_ok(), "P1-24 cross-NS choice UPA err: {:?}", upa_compiled.err());

    // P1-26: Unresolved dfdlx:repType raises SDE; valid repType transfers encoding & byteOrder.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">{FMT}
            <xs:simpleType name="E" dfdlx:repType="NoSuchRep"><xs:restriction base="xs:string">
              <xs:enumeration value="ONE" dfdlx:repValues="1"/>
            </xs:restriction></xs:simpleType>
            <xs:element name="r" type="E"/>
            </xs:schema>"#
        ),
        "Unresolved dfdlx:repType",
        "P1-26 unresolved repType",
    );

    let rep_res = SchemaCompiler::new().compile_hir_str(&alloc::format!(
        r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" encoding="UTF-8"
              representation="text" lengthKind="delimited" textNumberRep="standard"
              textStandardDecimalSeparator="." textStandardGroupingSeparator=","/>
            <xs:simpleType name="RepByte" dfdl:representation="binary" dfdl:byteOrder="littleEndian"
              dfdl:encoding="ISO-8859-1" dfdl:lengthKind="explicit" dfdl:length="1">
              <xs:restriction base="xs:unsignedByte"/>
            </xs:simpleType>
            <xs:simpleType name="Kind" dfdlx:repType="RepByte"><xs:restriction base="xs:string">
              <xs:enumeration value="FIRST" dfdlx:repValues="1"/>
            </xs:restriction></xs:simpleType>
            <xs:element name="r" type="Kind"/>
            </xs:schema>"#
    ));
    assert!(rep_res.is_ok(), "valid repType: {:?}", rep_res.err());
    if let Ok(rep_ok) = rep_res {
        if let Some(t) = rep_ok.get_term(rep_ok.root_element_id()) {
            let rep_props = &t.properties;
            assert_eq!(rep_props.representation, Representation::Binary);
            assert_eq!(rep_props.byte_order, dfdl_core::io::traits::ByteOrder::LittleEndian);
            assert_eq!(rep_props.encoding, dfdl_core::encoding::EncodingKind::Iso8859_1);
        }
    }

    // Silence unused helper warning if resolver-based negative helper isn't needed elsewhere.
    let mut dummy = MapResolver::new();
    dummy.add("x.xsd", "<not-xml/>");
    assert_resolver_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}><xs:include schemaLocation="x.xsd"/><xs:element name="r" type="xs:string"/></xs:schema>"#
        ),
        dummy,
        None,
        "",
        "resolver helper smoke",
    );
}
