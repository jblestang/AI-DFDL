# TDML XFailed & Strict-Properties Analysis Index

Executable source of truth: [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs)  
Cross-cutting summary: [`crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`](../UPSTREAM_TDML_DEFECTS.md)  
AI-DFDL conformance & documented limitations: [`CONFORMANCE.md`](../../../CONFORMANCE.md)

## Overview

| Bucket / Report | Cases | Scope |
| :--- | ---: | :--- |
| [`daffodil-non-compliance/`](daffodil-non-compliance/) | **41** | Apache Daffodil NYI stubs, Daffodil normative bugs (`DAFFODIL-2192`, Table 20 PE/RSDE, `emptyValueDelimiterPolicyWarning`), JVM/ICU4J truncation (`DAFFODIL-3086`), JVM SPI / Woodstox / OpenJDK / Scala harness specifics |
| [`standard-non-compliance/`](standard-non-compliance/) | **49** | Upstream TDML tests non-compliant with OGF GFD.240 / XPath 2.0 / XSD 1.0 / XML Namespaces / TDML (`onePass` impossible, stale/copy-pasted expectations, typos, missing roots/fixtures, truncated inputs) |
| **Total XFailed (`UPSTREAM_TDML_DEFECTS`)** | **90** | **88** official Apache Daffodil TDML cases (out of 4,689; 4,601 passed, **0 failed**) + **2** external DFDLSchemas `Syslog` cases (**91** registry entries; `test_sep_evdp_1` combines 2 entries) |
| **AI-DFDL non-compliances among XFailed** | **0** | None of the 90 XFailed cases represent an AI-DFDL violation of OGF GFD.240 |
| [`STRICT_PROPERTIES_NON_COMPLIANCE.md`](STRICT_PROPERTIES_NON_COMPLIANCE.md) | **199** | Separate report covering all **199** upstream TDML failures across **30** files when `TDML_STRICT_PROPS=1` (`MissingPropertyPolicy::StrictDfdl10`) is enabled |

> **Malformed `.tdml` files skipped before XML parsing (2):** see [`UPSTREAM_TDML_DEFECTS.md`](../UPSTREAM_TDML_DEFECTS.md) (`hasDocType.tdml` anti-XXE fixture and `escapeScheme.tdml` XML 1.0 duplicate attribute, whose 23 valid scenarios are covered by [`escape_scheme_conformance.rs`](../tests/escape_scheme_conformance.rs)).

---

## Bucket A — Apache Daffodil Non-Compliance & JVM/Harness Specifics (`daffodil-non-compliance/`, 41)

### 1. Daffodil NYI / Unimplemented DFDL 1.0 Features (9)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`TestEndOfParentNYIComplexTypes`](daffodil-non-compliance/TestEndOfParentNYIComplexTypes.md) | `section12/lengthKind/EndOfParentTests.tdml` | `ExpectedSchemaError` | Apache Daffodil NYI stub (AI-DFDL enforces normative GFD.240 §12.3.7 SDE). |
| [`TestEndOfParentNYISimpleTypes`](daffodil-non-compliance/TestEndOfParentNYISimpleTypes.md) | `section12/lengthKind/EndOfParentTests.tdml` | `ExpectedSchemaError` | Apache Daffodil NYI stub (AI-DFDL enforces normative GFD.240 §12.3.7 SDE). |
| [`encodingErrorPolicyError`](daffodil-non-compliance/encodingErrorPolicyError.md) | `section00/general/tunables.tdml` | `InvalidExpectedInfoset` | Apache Daffodil NYI fallback (AI-DFDL enforces normative GFD.240 §11.1). |
| [`floatingYes`](daffodil-non-compliance/floatingYes.md) | `section00/general/tunables.tdml` | `ExpectedSchemaError` | Apache Daffodil NYI stub (AI-DFDL implements §14.4 and emits normative SDE). |
| [`pl_complexContentLengthCharacters_utf8_1`](daffodil-non-compliance/pl_complexContentLengthCharacters_utf8_1.md) | `section12/lengthKind/PrefixedTests.tdml` | `UpstreamDisabledPositive` | Apache Daffodil NYI stub (AI-DFDL matches the commented-out conformant infoset). |
| [`pl_nest_err`](daffodil-non-compliance/pl_nest_err.md) | `section12/lengthKind/PrefixedTests.tdml` | `ExpectedParseError` | Apache Daffodil NYI stub (AI-DFDL returns normative EOF Parse Error). |
| [`test_prefix_alignment_3`](daffodil-non-compliance/test_prefix_alignment_3.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamDisabledPositive` | Apache Daffodil NYI stub (stub fixture omits nested prefix bytes). |
| [`test_prefix_alignment_4`](daffodil-non-compliance/test_prefix_alignment_4.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamDisabledPositive` | Apache Daffodil NYI stub (stub fixture omits nested prefix bytes). |
| [`variableWidthComplexType`](daffodil-non-compliance/variableWidthComplexType.md) | `section00/general/testUnparserGeneral.tdml` | `UpstreamDisabledPositive` | Apache Daffodil NYI stub (AI-DFDL implements GFD.240 §12.3.3). |

### 2. Daffodil Normative Bugs & Behavior Divergences (5)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`comparison_operators_46a`](daffodil-non-compliance/comparison_operators_46a.md) | `section23/dfdl_expressions/expressions.tdml` | `StaleExpectedInfoset` | Apache Daffodil non-compliance (expects `true` for `2000 < 1999` against XSD 1.0 / XPath 2.0). |
| [`pl_check_prefix_facets_before_use5`](daffodil-non-compliance/pl_check_prefix_facets_before_use5.md) | `section12/lengthKind/PrefixedTests.tdml` | `ExpectedParseError` | Apache Daffodil non-compliance (expects RSDE instead of GFD.240 §12.3.4 Table 20 Processing Error). |
| [`div24`](daffodil-non-compliance/div24.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`). |
| [`if_expression_type_06`](daffodil-non-compliance/if_expression_type_06.md) | `section23/dfdl_expressions/expressions2.tdml` | `ExpectedSchemaError` | Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`). |
| [`test_sep_evdp_1`](daffodil-non-compliance/test_sep_evdp_1.md) | `usertests/SepTests.tdml` | `RequiresTwoPassRoundTrip` + `DaffodilLimitationWarning` | Apache Daffodil non-compliance (`emptyValueDelimiterPolicyWarning` ignores `'none'`, `AUD-F07`). |

### 3. Daffodil JVM/ICU4J Millisecond Truncation (`DAFFODIL-3086`) (9)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`xsDateTime_constructor_06`](daffodil-non-compliance/xsDateTime_constructor_06.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`datetimemicroseconds_01`](daffodil-non-compliance/datetimemicroseconds_01.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`datetimemicroseconds_02`](daffodil-non-compliance/datetimemicroseconds_02.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`timeBinBCD2`](daffodil-non-compliance/timeBinBCD2.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`timeFractionalSeconds01`](daffodil-non-compliance/timeFractionalSeconds01.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`millisecondAccuracy2`](daffodil-non-compliance/millisecondAccuracy2.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`millisecondAccuracy5`](daffodil-non-compliance/millisecondAccuracy5.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`syslog_5424_example_02`](daffodil-non-compliance/syslog_5424_example_02__testsSolarwinds.md) | `Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable. |
| [`syslog_5424_example_02`](daffodil-non-compliance/syslog_5424_example_02__testsSyslog.md) | `Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml` | `DaffodilMillisDateTimeFixture` | Apache Daffodil JVM/ICU4J precision artifact (`DAFFODIL-3086`), gated by opt-in tunable (minor `_rationale` inaccuracy noted). |

### 4. Daffodil JVM SPI, Woodstox, OpenJDK & Scala Harness Specifics (18)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`base64GzipLayers1`](daffodil-non-compliance/base64GzipLayers1.md) | `layers/TestGzipFoldB64.tdml` | `NonDeterministicCodecOutput` | OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes). |
| [`infosetFileMustNotHaveDocType`](daffodil-non-compliance/infosetFileMustNotHaveDocType.md) | `section00/general/disallowDocTypes.tdml` | `ExpectedInfosetXmlError` | Apache Daffodil Scala harness artifact (`intercept[TDMLException]` omitted from TDML). |
| [`testBadTypeInLayerCode1`](daffodil-non-compliance/testBadTypeInLayerCode1.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadTypeInLayerCode2`](daffodil-non-compliance/testBadTypeInLayerCode2.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadNotInMETAINFServices`](daffodil-non-compliance/testBadNotInMETAINFServices.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingSetter`](daffodil-non-compliance/testBadMissingSetter.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingSetterArg`](daffodil-non-compliance/testBadMissingSetterArg.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingGetter`](daffodil-non-compliance/testBadMissingGetter.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingSetterVar`](daffodil-non-compliance/testBadMissingSetterVar.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingGetterVar`](daffodil-non-compliance/testBadMissingGetterVar.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadMissingDefaultConstructor`](daffodil-non-compliance/testBadMissingDefaultConstructor.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`testBadNotALayer`](daffodil-non-compliance/testBadNotALayer.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope). |
| [`stringAsXml_01_a`](daffodil-non-compliance/stringAsXml_01_a.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Apache Daffodil JVM validator SPI (outside DFDL 1.0 scope; infoset strictly verified). |
| [`stringAsXml_10`](daffodil-non-compliance/stringAsXml_10.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Apache Daffodil JVM validator SPI (outside DFDL 1.0 scope; infoset strictly verified). |
| [`stringAsXml_11`](daffodil-non-compliance/stringAsXml_11.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Apache Daffodil JVM validator SPI (outside DFDL 1.0 scope; infoset strictly verified). |
| [`stringAsXml_09`](daffodil-non-compliance/stringAsXml_09.md) | `infoset/stringAsXML.tdml` | `ExpectedParseError` | Daffodil/Woodstox DTD acceptance divergence vs intentional anti-XXE security rejection. |
| [`gzipLayer1`](daffodil-non-compliance/gzipLayer1.md) | `layers/TestGzipFoldB64.tdml` | `NonDeterministicCodecOutput` | OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes). |
| [`choice_errorNotSuppressed_validationErrorCheck`](daffodil-non-compliance/choice_errorNotSuppressed_validationErrorCheck.md) | `section02/validation_errors/Validation.tdml` | `ExpectedRunnerSelfTestFailure` | Apache Daffodil Scala harness self-test (not applicable as a DFDL test). |

---

## Bucket B — Standard Non-Compliance in Upstream TDML Tests (`standard-non-compliance/`, 49)

### 1. Normative Schema, Scoping & Expression Violations (19)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`predicate_02`](standard-non-compliance/predicate_02.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (copy-pasted `<tdml:infoset>` on a negative SDE case). |
| [`more_count_0`](standard-non-compliance/more_count_0.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests). |
| [`more_count_1`](standard-non-compliance/more_count_1.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests). |
| [`more_count_1b_2`](standard-non-compliance/more_count_1b_2.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests). |
| [`more_count_2`](standard-non-compliance/more_count_2.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests). |
| [`exactly_one_05`](standard-non-compliance/exactly_one_05.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (invalid schema per DFDL §15.1). |
| [`exactly_one_06`](standard-non-compliance/exactly_one_06.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (invalid schema per DFDL §15.1). |
| [`local_name_07`](standard-non-compliance/local_name_07.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (contradicts `HiddenSequences.tdml`). |
| [`exactly_one_07`](standard-non-compliance/exactly_one_07.md) | `section23/dfdl_functions/Functions.tdml` | `InvalidExpectedInfoset` | Confirmed upstream test defect (copy-pasted TDML fixture and invalid IVC). |
| [`indexOutOfBounds_01`](standard-non-compliance/indexOutOfBounds_01.md) | `section06/namespaces/namespaces.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (`root="base4"` copy-pasted by mistake). |
| [`infnanCaseInsensitive`](standard-non-compliance/infnanCaseInsensitive.md) | `section13/text_number_props/TextNumberProps.tdml` | `InvalidExpectedInfoset` | Confirmed upstream test defect (violates GFD.240 §8.1 lexical scoping). |
| [`multiple_axis_01`](standard-non-compliance/multiple_axis_01.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (misuse of `parent::` axis to address a sibling). |
| [`unparseRuntimeCalendarLanguageOVCCacheCheck`](standard-non-compliance/unparseRuntimeCalendarLanguageOVCCacheCheck.md) | `section05/simple_types/RuntimeCalendarLanguage.tdml` | `UpstreamDelimiterEncodingMismatch` | Non-conformant upstream schema per GFD.240 §12.3.1 (contradicts `multi_encoding_05`). |
| [`scenario2_11_req_term`](standard-non-compliance/scenario2_11_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario2_14_req_term`](standard-non-compliance/scenario2_14_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_7_req_term`](standard-non-compliance/scenario4_7_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_9_req_term`](standard-non-compliance/scenario4_9_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_10_req_term`](standard-non-compliance/scenario4_10_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_12_req_term`](standard-non-compliance/scenario4_12_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`). |

### 2. Stale / Contradictory Expected Infosets & Disabled Positives (10)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`dateTimePattern02`](standard-non-compliance/dateTimePattern02.md) | `section05/simple_types/SimpleTypes.tdml` | `StaleExpectedInfoset` | Stale upstream expected infoset (`DAFFODIL-521`, commented out in Daffodil). |
| [`bitOrderDocument`](standard-non-compliance/bitOrderDocument.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Stale upstream expected infoset (`DFDL-1001`). |
| [`bitOrderChange`](standard-non-compliance/bitOrderChange.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Stale upstream expected infoset (`DFDL-1001`). |
| [`bitOrderTypeByte`](standard-non-compliance/bitOrderTypeByte.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Stale upstream expected infoset (`DFDL-1001`). |
| [`date_constructor_02a`](standard-non-compliance/date_constructor_02a.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Confirmed upstream test defect (direct contradiction with `date_constructor_02`). |
| [`xsDateTime_constructor_03`](standard-non-compliance/xsDateTime_constructor_03.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Stale upstream expected infoset (drops `+00:00` present in input). |
| [`exactly_one_01`](standard-non-compliance/exactly_one_01.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Confirmed upstream test defect (writes `1` instead of `true` for `xs:boolean`). |
| [`nonNeg_constructor_02a`](standard-non-compliance/nonNeg_constructor_02a.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamDisabledPositive` | Confirmed upstream test defect (direct contradiction with `nonNeg_constructor_02`). |
| [`dateCalendarCenturyStart`](standard-non-compliance/dateCalendarCenturyStart.md) | `section05/simple_types/SimpleTypes.tdml` | `StaleExpectedInfoset` | Stale expected infoset (GFD.240 §13.11 sliding window depends on execution year). |
| [`InputValueCalc_global_elem`](standard-non-compliance/InputValueCalc_global_elem.md) | `section17/calc_value_properties/inputValueCalc.tdml` | `UpstreamDisabledPositive` | Disabled upstream test / unfinished stub (`Placeholder`). |

### 3. XPath 2.0 Signed Zero & XML Namespace Mismatches (3)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`importWithOverlappingNSPrefixes2`](standard-non-compliance/importWithOverlappingNSPrefixes2.md) | `section06/namespaces/multiFile.tdml` | `UpstreamFixtureNamespaceMismatch` | Namespace URI mismatch in upstream fixture. |
| [`xPathFunc_round_14`](standard-non-compliance/xPathFunc_round_14.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamNegativeZeroRoundFixture` | Confirmed upstream test defect (expects `0.0` instead of `-0.0` per XPath 2.0 §6.4.4). |
| [`xPathFunc_round_15`](standard-non-compliance/xPathFunc_round_15.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamNegativeZeroRoundFixture` | Confirmed upstream test defect (expects `0.0` instead of `-0.0` per XPath 2.0 §6.4.4). |

### 4. Impossible `onePass` Round-Trips & Out-of-Range Unparse Fixture (5)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`zoned_vpattern_04`](standard-non-compliance/zoned_vpattern_04.md) | `section13/zoned/pv.tdml` | `RequiresTwoPassRoundTrip` | Impossible `onePass` round-trip by construction (`twoPass` conforms to GFD.240 §13.6). |
| [`zoned_vpattern_05`](standard-non-compliance/zoned_vpattern_05.md) | `section13/zoned/pv.tdml` | `RequiresTwoPassRoundTrip` | Impossible `onePass` round-trip by construction (`twoPass` conforms to GFD.240 §13.6). |
| [`delims_ignorecase_02`](standard-non-compliance/delims_ignorecase_02.md) | `section12/delimiter_properties/DelimiterProperties.tdml` | `RequiresTwoPassRoundTrip` | Impossible `onePass` round-trip (`twoPass` required by GFD.240 §12.3). |
| [`pl_text_string_pl_txt_bytes`](standard-non-compliance/pl_text_string_pl_txt_bytes.md) | `section12/lengthKind/PrefixedTests.tdml` | `RequiresTwoPassRoundTrip` | Incorrect `onePass` expectation (`twoPass` required as in sibling test). |
| [`non_base_10_unparse_out_of_range`](standard-non-compliance/non_base_10_unparse_out_of_range.md) | `section13/text_number_props/TextStandardBase.tdml` | `UnparsableOutOfRangeFixture` | Intentionally out-of-range XSD fixture (Pass 1 conforms; Pass 2 is impossible by design). |

### 5. Typos, Copy-Pasted Errors, Missing Roots/Fixtures, Truncated Inputs & Empty Infoset (12)

| Test | Suite | Category (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`indexLimit`](standard-non-compliance/indexLimit.md) | `section23/dfdl_expressions/expressions.tdml` | `MissingFixture` | Missing external fixture in upstream repository. |
| [`alignmentPacked7BitASCII_02`](standard-non-compliance/alignmentPacked7BitASCII_02.md) | `section11/content_framing_properties/ContentFramingProps.tdml` | `TruncatedTestInput` | Truncated upstream input fixture — 19 bits supplied (spaces carry 0 bits) vs 20 bits required (`5` `LeadingSkip` + `1` `AlignmentFill` + `14` payload). |
| [`substringbefore_09`](standard-non-compliance/substringbefore_09.md) | `section23/dfdl_functions/Functions.tdml` | `MissingRootElement` | Confirmed upstream test defect (non-existent global root element `e_substringbefore8`). |
| [`textNumberPattern_negativeIgnored01b`](standard-non-compliance/textNumberPattern_negativeIgnored01b.md) | `section13/text_number_props/TextNumberProps.tdml` | `MissingRootElement` | Confirmed upstream test defect (non-existent global root element `tnp04b`). |
| [`multifile_choice_02b`](standard-non-compliance/multifile_choice_02b.md) | `section06/namespaces/namespaces.tdml` | `EmptyExpectedInfoset` | Incomplete upstream TDML fixture (empty expected infoset). |
| [`dateEpochFillIn2`](standard-non-compliance/dateEpochFillIn2.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Confirmed literal typo in upstream TDML expectation (`calendarPatttern`). |
| [`epochFillIn2`](standard-non-compliance/epochFillIn2.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Confirmed literal typo in upstream TDML expectation (`calendarPatttern`). |
| [`epochFillIn3`](standard-non-compliance/epochFillIn3.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Confirmed literal typo in upstream TDML expectation (`calendarPatttern`). |
| [`dfdlULong_constructor_11`](standard-non-compliance/dfdlULong_constructor_11.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamTypo` | Truncated upstream TDML expectation (actual schema input is `FFFFFFFFFFFFFFFG`). |
| [`alignmentOptionalElem03`](standard-non-compliance/alignmentOptionalElem03.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamTypo` | Confirmed literal typo in upstream TDML expectation (`Palceholder`). |
| [`whiteSpaceDuringLengthExceededShort`](standard-non-compliance/whiteSpaceDuringLengthExceededShort.md) | `section05/simple_types/SimpleTypes.tdml` | `ExpectedParseError` | Confirmed upstream test defect (copy-pasted `Left over data` substring). |
| [`NumSeq_10`](standard-non-compliance/NumSeq_10.md) | `section12/lengthKind/DelimitedTests.tdml` | `TruncatedTestInput` | Incomplete upstream input fixture (missing required final `%NL;` terminator per GFD.240 §12.3.2). |
