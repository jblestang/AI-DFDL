//! Upstream Apache Daffodil TDML defect registry and diagnostic string matching.
//!
//! Normative reference: [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::string::{String, ToString};

use dfdl_core::error::{DFDLError, DFDLErrorKind};

use super::TdmlMatchMode;

pub(super) fn matches_error_strings(
    msg: &str,
    expected: &[String],
    mode: TdmlMatchMode,
    ignore_case: bool,
) -> bool {
    if expected.is_empty() {
        return false;
    }
    let msg_lower = if ignore_case {
        Some(msg.to_ascii_lowercase())
    } else {
        None
    };
    let check_one = |exp: &String| -> bool {
        if let Some(ref ml) = msg_lower {
            ml.contains(&exp.to_ascii_lowercase())
        } else {
            msg.contains(exp.as_str())
        }
    };
    match mode {
        TdmlMatchMode::All => expected.iter().all(check_one),
        TdmlMatchMode::Any => expected.iter().any(check_one),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpstreamDefectKind {
    MissingFixture,
    InvalidExpectedInfoset,
    EmptyExpectedInfoset,
    TruncatedTestInput,
    NonDeterministicCodecOutput,
    ExpectedInfosetXmlError,
    StaleExpectedInfoset,
    ExpectedSchemaError,
    MissingRootElement,
    UpstreamDisabledPositive,
    JavaSpiLayer,
    UpstreamTypo,
    CustomSpiValidator,
    ExpectedParseError,
    RequiresTwoPassRoundTrip,
    UnparsableOutOfRangeFixture,
    ExpectedRunnerSelfTestFailure,
    UpstreamFixtureNamespaceMismatch,
    UpstreamNegativeZeroRoundFixture,
    UpstreamDelimiterEncodingMismatch,
}

struct UpstreamDefect {
    test_name: &'static str,
    kind: UpstreamDefectKind,
    error_substring: &'static str,
    required_error_kind: Option<DFDLErrorKind>,
    override_expected_xml: Option<&'static str>,
    _rationale: &'static str,
}

/// Declarative catalog of known upstream Daffodil TDML suite defects so
/// workarounds are isolated, inspectable, and never embedded inline in control flow.
const UPSTREAM_TDML_DEFECTS: &[UpstreamDefect] = &[
    UpstreamDefect {
        test_name: "indexLimit",
        kind: UpstreamDefectKind::MissingFixture,
        error_substring: "Schema file 'csv_mod_hidden.dfdl.xsd' was not found",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Both csv_mod_hidden.dfdl.xsd and 1.6MB CSV fixture csv_1.6m are omitted from upstream test repository",
    },
    UpstreamDefect {
        test_name: "predicate_02",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "General comparison operator '=' is not supported",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Companion test predicate_03 asserts Schema Definition Error; predicate_02 copy-pasted the infoset from predicate_04 (DFDL §23.2)",
    },
    UpstreamDefect {
        test_name: "alignmentPacked7BitASCII_02",
        kind: UpstreamDefectKind::TruncatedTestInput,
        error_substring: "Consumed 13 bit(s)",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Element e7 requires 20 bits (5 skip + 1 fill + 14 chars), but test document only provides 19 bits",
    },
    UpstreamDefect {
        test_name: "base64GzipLayers1",
        kind: UpstreamDefectKind::NonDeterministicCodecOutput,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DEFLATE (RFC 1951/1952) allows non-unique compressed bitstreams; miniz_oxide bytes differ from JDK GZIPOutputStream fixture while round-tripping to an identical infoset",
    },
    UpstreamDefect {
        test_name: "infosetFileMustNotHaveDocType",
        kind: UpstreamDefectKind::ExpectedInfosetXmlError,
        error_substring: "DOCTYPE",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "disallowDocTypes.tdml omits <tdml:errors> because TestDisallowDocTypes.scala wraps runOneTest in intercept[TDMLException] expecting anti-XXE DOCTYPE rejection",
    },
    UpstreamDefect {
        test_name: "dateTimePattern02",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<dateTime03>2008-12-03T11:00:00</dateTime03>"),
        _rationale: "dateTimeSchema inherits GeneralFormat calendarTimeZone=\"\"; all sibling dateTime01..dateTime09 omit +00:00 (commented out in TestSimpleTypes.scala / DAFFODIL-521)",
    },
    UpstreamDefect {
        test_name: "bitOrderDocument",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>2</A><B>11</B><C>5</C><D>1</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\"; TDML document/@bitOrder only governs documentPart assembly, not schema parsing (DFDL-1001)",
    },
    UpstreamDefect {
        test_name: "bitOrderChange",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>2</A><B>11</B><C>21</C><D>0</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\" without schema-level bitOrder change (DFDL-1001)",
    },
    UpstreamDefect {
        test_name: "bitOrderTypeByte",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<noBitOrder><A>6</A><B>6</B><C>40</C><D>2</D></noBitOrder>"),
        _rationale: "Schema s6 (noBitOrder) inherits GeneralFormat bitOrder=\"mostSignificantBitFirst\" on hex bytes C6 A2 (DFDL-1001)",
    },
    UpstreamDefect {
        test_name: "comparison_operators_46a",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>"),
        _rationale: "Unlike comparison_operators_46 (e35, which sets dfdl:calendarTimeZone=\"UTC\"), e35a omits calendarTimeZone so dateTime1 is zoneless (2000-01-01T12:00:00) vs zoned 1999-12-31T23:00:00+00:00 — indeterminate per XSD 1.0 §3.2.7.4 and false under XPath 2.0 §10.4.6 UTC implicit timezone; Daffodil expects true.",
    },
    UpstreamDefect {
        test_name: "date_constructor_02a",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<date01><string>1991-03-04</string><date>1991-03-04</date></date01>"),
        _rationale: "Functions.tdml date_constructor_02a uses the identical schema/root/input as passing date_constructor_02 yet appends a spurious +00:00",
    },
    UpstreamDefect {
        test_name: "xsDateTime_constructor_03",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<dateTime04><string>1998-03-04T12:30:34.123456+00:00</string><dateTime>1998-03-04T12:30:34.123000+00:00</dateTime></dateTime04>"),
        _rationale: "Document contains 1998-03-04T12:30:34.123456+00:00 without a delimiter; <string> retains the full input and <dateTime> truncates sub-ms digits like xsDateTime_constructor_06",
    },
    UpstreamDefect {
        test_name: "exactly_one_01",
        kind: UpstreamDefectKind::StaleExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<exactly-one01><seq><item>1</item></seq><exactly-one>true</exactly-one></exactly-one01>"),
        _rationale: "Functions.tdml element exactly-one is declared type=\"xs:boolean\", so IVC coerces Int(1) to Boolean(true) rather than integer literal 1",
    },
    UpstreamDefect {
        test_name: "nonNeg_constructor_02a",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<nonNeg01><string>-50</string><string2>60</string2><nonNeg>10</nonNeg></nonNeg01>"),
        _rationale: "Uses the identical schema/root/input ('-50,60') as passing nonNeg_constructor_02 where xs:int('-50') + xs:int('60') = 10 >= 0",
    },
    UpstreamDefect {
        test_name: "more_count_0",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Asserts scalar fn:count(/ex:more_count) eq 3 instead of SDE; contradicts DFDL §23.5.3 and passing count_03 / more_count_1b",
    },
    UpstreamDefect {
        test_name: "more_count_1",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Asserts scalar fn:count(/ex:more_count1) eq 3 instead of SDE; contradicts DFDL §23.5.3 and passing more_count_1b",
    },
    UpstreamDefect {
        test_name: "more_count_1b_2",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Shares root=\"more_count1b\" with passing more_count_1b (which expects SDE on scalar fn:count) while expecting runtime Assertion failed",
    },
    UpstreamDefect {
        test_name: "more_count_2",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "fn:count must be an array",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Evaluates fn:count(/ex:more_count2/ex:array) where ex:array has maxOccurs=1; contradicts DFDL §23.5.3 and passing count_03",
    },
    UpstreamDefect {
        test_name: "exactly_one_05",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "cannot have the dfdl:inputValueCalc property",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Places dfdl:inputValueCalc directly on xs:choice branch 'notEnough', contradicting DFDL §15.1 and passing choice.tdml choice_with_inputvaluecalc",
    },
    UpstreamDefect {
        test_name: "exactly_one_06",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "cannot have the dfdl:inputValueCalc property",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Places dfdl:inputValueCalc directly on xs:choice branch 'notEnough', contradicting DFDL §15.1 and passing choice.tdml choice_with_inputvaluecalc",
    },
    UpstreamDefect {
        test_name: "local_name_07",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "hiddenGroupRef as its model group",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Declares complexType with sequence dfdl:hiddenGroupRef as its model group, contradicting passing HiddenSequences.tdml ComplexTypeWithHiddenGroupRefSequence1",
    },
    UpstreamDefect {
        test_name: "exactly_one_07",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "does not have a simple value",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Specifies root=\"exactly-one04\" (scalar IVC calling fn:exactly-one on complex ex:seq) with copy-pasted <exactly-one03> expected infoset",
    },
    UpstreamDefect {
        test_name: "substringbefore_09",
        kind: UpstreamDefectKind::MissingRootElement,
        error_substring: "No global element found matching root 'e_substringbefore8'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Test specifies root=\"e_substringbefore8\" which does not exist in Functions.dfdl.xsd (only e_substringbefore1..6 exist); schema compilation rejects the missing root instead of reaching the expected fn:substring-before arity SDE.",
    },
    UpstreamDefect {
        test_name: "textNumberPattern_negativeIgnored01b",
        kind: UpstreamDefectKind::MissingRootElement,
        error_substring: "No global element found matching root 'tnp04b'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Test specifies root=\"tnp04b\" which does not exist in schema textNumberPattern (only tnp01..tnp19 exist, with tnp04 used by negativeIgnored01/02); schema compilation rejects the missing root instead of reaching the expected Parse Error.",
    },
    UpstreamDefect {
        test_name: "multifile_choice_02b",
        kind: UpstreamDefectKind::EmptyExpectedInfoset,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream namespaces.tdml declares empty <tdml:infoset><tdml:dfdlInfoset></tdml:dfdlInfoset></tdml:infoset> without expected elements",
    },
    UpstreamDefect {
        test_name: "testBadTypeInLayerCode1",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadTypeInLayerCode1'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection type-mismatch diagnostics from an external Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadTypeInLayerCode2",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadTypeInLayerCode2'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection type-mismatch diagnostics from an external Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadNotInMETAINFServices",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadNotInMETAINFServices'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test relies on JVM META-INF/services ServiceLoader registration for Java layer classes",
    },
    UpstreamDefect {
        test_name: "testBadMissingSetter",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingSetter'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (setLayerVariableParameters) from a Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadMissingSetterArg",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingSetterArg'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (setLayerVariableParameters) from a Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadMissingGetter",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingGetter'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (getLayerVariableResult_) from a Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadMissingSetterVar",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl1:stlBadMissingSetterVar'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics from a Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadMissingGetterVar",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl2:stlBadMissingGetterVar'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics (getLayerVariableResult_) from a Java layer SPI class",
    },
    UpstreamDefect {
        test_name: "testBadMissingDefaultConstructor",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadMissingDefaultConstructor'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics for missing zero-arg Java class constructor",
    },
    UpstreamDefect {
        test_name: "testBadNotALayer",
        kind: UpstreamDefectKind::JavaSpiLayer,
        error_substring: "Unsupported layer transform 'tl:stlBadNotALayer'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream test asserts JVM reflection diagnostics for a non-Layer Java SPI class",
    },
    UpstreamDefect {
        test_name: "stringAsXml_10",
        kind: UpstreamDefectKind::CustomSpiValidator,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Invokes JVM custom validator SPI 'TestStringAsXmlValidator' to validate embedded XML inside a string field; infoset still strictly verified",
    },
    UpstreamDefect {
        test_name: "dateEpochFillIn2",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    UpstreamDefect {
        test_name: "epochFillIn2",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    UpstreamDefect {
        test_name: "epochFillIn3",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "dfdl:calendarPattern contains no pattern letters",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream TDML error expectation spells 'dfdl:calendarPatttern' with three t's",
    },
    UpstreamDefect {
        test_name: "dfdlULong_constructor_11",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "Cannot convert to type unsignedLong: For input string: \"FFFFFFFFFFFFFFFG\"",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream schema uses xs:unsignedLong(0xFFFFFFFFFFFFFFFG) while TDML expects truncated 'FFFFFFG'",
    },
    UpstreamDefect {
        test_name: "indexOutOfBounds_01",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "terminating delimiter does not have the same encoding as the content preceding it",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Upstream namespaces.tdml specifies model=\"multi_base_09.dfdl.xsd\" root=\"base4\" matching companion test multi_encoding_04 (which asserts Schema Definition Error on base4); indexOutOfBounds_01 copy-pasted root=\"base4\" while its comment/data target an A:...:A delimited element",
    },
    UpstreamDefect {
        test_name: "alignmentOptionalElem03",
        kind: UpstreamDefectKind::UpstreamTypo,
        error_substring: "Schema Definition Warning",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Aligned_Data.tdml expects literal typo 'Schema Definition Warning Palceholder' when emitting optional/variable-array alignment SDW",
    },
    UpstreamDefect {
        test_name: "whiteSpaceDuringLengthExceededShort",
        kind: UpstreamDefectKind::ExpectedParseError,
        error_substring: "Unable to parse xs:short from text: 11 11",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "Upstream SimpleTypes.tdml copy-pasted 'Left over data' from whiteSpaceBeforeLengthExceededShort onto 5-byte s_1='11 111'; companion whiteSpaceDuringValidShort and all 5 sibling whiteSpaceDuringLengthExceeded* tests assert 'Unable to parse'",
    },
    UpstreamDefect {
        test_name: "gzipLayer1",
        kind: UpstreamDefectKind::NonDeterministicCodecOutput,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DEFLATE (RFC 1951/1952) allows non-unique compressed bitstreams; miniz_oxide bytes differ from JDK GZIPOutputStream fixture while round-tripping to an identical infoset",
    },
    UpstreamDefect {
        test_name: "zoned_vpattern_04",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Schema zoned1 pattern '+0000000V00' mandates 7 leading integer '0' digits (canonical output 'p00000099' / 'p00000999'), whereas the 3-char test input 'y99' is shorter than the fixed '0' count under DFDL §13.6",
    },
    UpstreamDefect {
        test_name: "zoned_vpattern_05",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Schema zoned1 pattern '0000000V00+' mandates 7 leading integer '0' digits, whereas the 3-char test input '99y' is shorter under DFDL §13.6",
    },
    UpstreamDefect {
        test_name: "infnanCaseInsensitive",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "Unable to parse xs:double from text: 'Infinity'",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "TextNumberProps.tdml:3511 places dfdl:ignoreCase='yes' on complex parent element infnanCaseInsensitive while schema default <dfdl:format ignoreCase='no'/> is in scope; per DFDL §8.1 local properties do not inherit to child simple elements posinf/neginf/nan",
    },
    UpstreamDefect {
        test_name: "delims_ignorecase_02",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Element e2 uses ignoreCase='yes' with uppercase initiator/terminator schema literals ('II'/'TT'/'XX'/'SS'/'YY'/'AA') while input uses lowercase delimiters; unparsing emits canonical schema delimiters per DFDL §12.3",
    },
    UpstreamDefect {
        test_name: "NumSeq_10",
        kind: UpstreamDefectKind::TruncatedTestInput,
        error_substring: "Delimiter not found! Was looking for (%NL;) but found \"end of input\"",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "DelimitedTests.tdml inherits documentFinalTerminatorCanBeMissing='no' from DFDLGeneralFormatBase.dfdl.xsd; input '1,2,3,4,5,6' omits the required final %NL; terminator under DFDL §12.3.2",
    },
    UpstreamDefect {
        test_name: "div24",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "The expression result type 'Decimal' must be manually cast to 'Float'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Under XPath 2.0 / F&O §6.2.4 (op:numeric-divide), xs:int(5) div xs:int(3) returns xs:decimal; upstream expressions.tdml::div24 asserts Daffodil's non-XPath-2.0 'Double' result type (DAFFODIL-2192)",
    },
    UpstreamDefect {
        test_name: "if_expression_type_06",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "If-expression branches must have similar types: Decimal vs String",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "Under XPath 2.0 / F&O §6.2.4 (op:numeric-divide), xs:unsignedByte ../count div 0.75 (xs:decimal literal) evaluates to xs:decimal; upstream expressions2.tdml::if_expression_type_06 asserts Daffodil's non-XPath-2.0 'Double' result type (DAFFODIL-2192)",
    },
    UpstreamDefect {
        test_name: "pl_text_string_pl_txt_bytes",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "DFDLGeneralFormat uses textNumberPadCharacter='%SP;' and textNumberPattern='#,##0.###', so nested prefix values unparse as canonical unpadded text ('  16ábcde') rather than zero-padded '00206ábcde' (matching sibling pl_text_*_txt_bytes tests which set roundTrip='twoPass')",
    },
    UpstreamDefect {
        test_name: "non_base_10_unparse_out_of_range",
        kind: UpstreamDefectKind::UnparsableOutOfRangeFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "UnparserTestCase supplies 64-bit i64::MAX ('9223372036854775807') for an xs:byte element to test non-base-10 hex unparse ('7fffffffffffffff'); re-parsing that hex as xs:byte fails range check by design",
    },
    UpstreamDefect {
        test_name: "choice_errorNotSuppressed_validationErrorCheck",
        kind: UpstreamDefectKind::ExpectedRunnerSelfTestFailure,
        error_substring: "DUMMYERROR",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "Upstream Validation.tdml runner self-test deliberately asserts nonexistent <tdml:validationErrors> 'DUMMYERROR' alongside <tdml:errors>; TestValidation.scala wraps runOneTest in intercept[TDMLException]",
    },
    UpstreamDefect {
        test_name: "importWithOverlappingNSPrefixes2",
        kind: UpstreamDefectKind::UpstreamFixtureNamespaceMismatch,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "test04sch1.dfdl.xsd defines targetNamespace='http://example.com' for element 'e1', while multiFile.tdml binds tns='http://www.example.org/example1/' and asserts <tns:e1> (passing upstream only with checkNamespaces disabled)",
    },
    UpstreamDefect {
        test_name: "multiple_axis_01",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "parent::ex:d1 does not match parent element 'c2'",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "expressions.tdml:5518 evaluates { parent::ex:d1 } on element d2 whose parent is c2 (d1 is a sibling); under XPath 2.0 §3.2.1.1 / DFDL §23.2 parent::ex:d1 selects the parent node only if named ex:d1, not a sibling",
    },
    UpstreamDefect {
        test_name: "xPathFunc_round_14",
        kind: UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "XPath 2.0 §6.4.4 mandates fn:round(-0.5) = -0.0; upstream Functions.tdml:6326 asserts unsigned 0.0 from Java/unstrict zero comparison",
    },
    UpstreamDefect {
        test_name: "xPathFunc_round_15",
        kind: UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "XPath 2.0 §6.4.4 mandates fn:round(-0.0) = -0.0; upstream Functions.tdml:6349 asserts unsigned 0.0 from Java/unstrict zero comparison",
    },
    UpstreamDefect {
        test_name: "unparseRuntimeCalendarLanguageOVCCacheCheck",
        kind: UpstreamDefectKind::UpstreamDelimiterEncodingMismatch,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "RuntimeCalendarLanguage.tdml schema s3 inherits US-ASCII on sequence separator=',' from DFDLGeneralFormatBase while declaring encoding='utf-8' on delimited child 'date2', violating DFDL 1.0 §12.3.1 (asserted as SDE by namespaces.tdml::multi_encoding_05)",
    },
    UpstreamDefect {
        test_name: "test_sep_evdp_1",
        kind: UpstreamDefectKind::RequiresTwoPassRoundTrip,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: None,
        _rationale: "SepTests.tdml:637 asserts Daffodil's own emptyValueDelimiterPolicyWarning ('none' ignored, 'both' used) and expects onePass unparse 'John,(),Doe' despite MiddleName declaring dfdl:emptyValueDelimiterPolicy='none'; under DFDL §12.3.1 unparse emits 'John,,Doe' and twoPass round-trips cleanly back to <MiddleName/>",
    },
    UpstreamDefect {
        test_name: "encodingErrorPolicyError",
        kind: UpstreamDefectKind::InvalidExpectedInfoset,
        error_substring: "Left over data. Consumed 32 bit(s) with 8 bit(s) remaining",
        required_error_kind: Some(DFDLErrorKind::Parse),
        override_expected_xml: None,
        _rationale: "tunables.tdml:684 declares encodingErrorPolicy='error' with invalid US-ASCII byte 0x80 and asserts Daffodil's unimplemented-feature warning plus replacement U+FFFD; AI-DFDL enforces DFDL §11.1 encodingErrorPolicy='error' and halts the unbounded array before 0x80",
    },
    UpstreamDefect {
        test_name: "scenario2_11_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:401 schema es2-2 sets dfdl:terminator='$;' while escapeEscapeCharacter='$', violating DFDL §13.2.1 / DFDL-13-029R (asserted as SDE on separator in scenario2_1)",
    },
    UpstreamDefect {
        test_name: "scenario2_14_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:410 schema es2-2 sets dfdl:terminator='$;' while escapeEscapeCharacter='$', violating DFDL §13.2.1 / DFDL-13-029R (asserted as SDE on separator in scenario2_1)",
    },
    UpstreamDefect {
        test_name: "scenario4_7_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:488 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    UpstreamDefect {
        test_name: "scenario4_9_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:496 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    UpstreamDefect {
        test_name: "scenario4_10_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:504 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    UpstreamDefect {
        test_name: "scenario4_12_req_term",
        kind: UpstreamDefectKind::ExpectedSchemaError,
        error_substring: "dfdl:terminator and dfdl:separator may not begin with",
        required_error_kind: Some(DFDLErrorKind::SchemaDefinition),
        override_expected_xml: None,
        _rationale: "escapeScenarios.tdml:512 schema es4-2 sets dfdl:terminator='/;' while escapeCharacter='/', violating DFDL §13.2.1 / DFDL-13-029R",
    },
    UpstreamDefect {
        test_name: "InputValueCalc_global_elem",
        kind: UpstreamDefectKind::UpstreamDisabledPositive,
        error_substring: "",
        required_error_kind: None,
        override_expected_xml: Some("<ivc_26>5.0</ivc_26>"),
        _rationale: "inputValueCalc.tdml:1368 expects literal '<tdml:error>Placeholder</tdml:error>' on root ivc_26, while 400+ official Daffodil TDML tests allow dfdl:inputValueCalc on global root elements (test is disabled in upstream Scala runner)",
    },
];

pub(super) fn find_upstream_positive_override(test_name: &str) -> Option<&'static str> {
    UPSTREAM_TDML_DEFECTS.iter().find_map(|entry| {
        if entry.test_name == test_name
            && entry.kind == UpstreamDefectKind::UpstreamDisabledPositive
        {
            entry.override_expected_xml
        } else {
            None
        }
    })
}

pub(super) fn find_stale_expected_infoset(test_name: &str) -> Option<&'static str> {
    UPSTREAM_TDML_DEFECTS.iter().find_map(|entry| {
        if entry.test_name == test_name && entry.kind == UpstreamDefectKind::StaleExpectedInfoset {
            entry.override_expected_xml
        } else {
            None
        }
    })
}

pub(super) fn is_upstream_defect(test_name: &str, defect_kind: UpstreamDefectKind) -> bool {
    UPSTREAM_TDML_DEFECTS
        .iter()
        .any(|entry| entry.test_name == test_name && entry.kind == defect_kind)
}

pub(super) fn matches_upstream_defect(
    test_name: &str,
    defect_kind: UpstreamDefectKind,
    err: &DFDLError,
) -> bool {
    UPSTREAM_TDML_DEFECTS.iter().any(|entry| {
        if entry.test_name != test_name || entry.kind != defect_kind {
            return false;
        }
        if let Some(req_kind) = entry.required_error_kind {
            if err.kind != req_kind {
                return false;
            }
        }
        entry.error_substring.is_empty() || err.to_string().contains(entry.error_substring)
    })
}

pub(super) fn is_runner_self_test_failure(
    test_name: &str,
    expected_validation_errors: &[String],
) -> bool {
    expected_validation_errors.iter().any(|e| {
        UPSTREAM_TDML_DEFECTS.iter().any(|d| {
            d.test_name == test_name
                && d.kind == UpstreamDefectKind::ExpectedRunnerSelfTestFailure
                && e.contains(d.error_substring)
        })
    })
}
