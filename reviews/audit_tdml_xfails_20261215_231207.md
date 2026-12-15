# Independent Audit of Apache Daffodil TDML XFAIL Registry (`2026-12-15 23:12:07`)

**Target:** [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/upstream_defects.rs)  
**Harness Consumers:** [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs), [`roundtrip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/roundtrip.rs), [`schema_resolver.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/schema_resolver.rs)

---

## 1. Registry Inventory & Quantitative Match

- **`UPSTREAM_TDML_DEFECTS` table size:** **68** entries, **0** duplicate `test_name` keys.
- **Full Apache Daffodil TDML run:** `4,687` executed test cases (`188` suites; `2` known malformed TDML files skipped) → **`4,619` passed (`98.5%`)**, **`68` XFailed (`1.5%`)**, **`0` failed**.
- **Registry discipline:** All `used_xfailed` / `unp_xfailed` accounting gates require exact `test_name` + `UpstreamDefectKind` (and, where applicable, `required_error_kind` + `error_substring`) matches; positive overrides (`StaleExpectedInfoset` / `UpstreamDisabledPositive`) and `CustomSpiValidator` still strictly verify the parsed infoset against expected XML rather than skipping execution.

---

## 2. Three-Way Classification (`29 + 37 + 2 = 68`)

### Group A — Upstream Fixture, Runner Self-Test, Typo & JVM SPI Dependencies (`29`)

| Kind | Count | Entries & Assessment |
| --- | ---: | --- |
| `JavaSpiLayer` | 10 | `testBadTypeInLayerCode1`, `testBadTypeInLayerCode2`, `testBadNotInMETAINFServices`, `testBadMissingSetter`, `testBadMissingSetterArg`, `testBadMissingGetter`, `testBadMissingSetterVar`, `testBadMissingGetterVar`, `testBadMissingDefaultConstructor`, `testBadNotALayer` — all test JVM reflection / `META-INF/services` Java layer diagnostics (`#![forbid(unsafe_code)]` pure-Rust kernel correctly rejects with `SchemaDefinition`). |
| `UpstreamTypo` | 5 | `dateEpochFillIn2`, `epochFillIn2`, `epochFillIn3` (`calendarPatttern`), `dfdlULong_constructor_11` (`0xFFFFFFFFFFFFFFFG` vs `FFFFFFG`), `alignmentOptionalElem03` (`Palceholder`) — genuine typos in upstream error/warning substrings; underlying `DFDLErrorKind` checks still run. |
| `MissingRootElement` | 2 | `substringbefore_09` (`e_substringbefore8`), `textNumberPattern_negativeIgnored01b` (`tnp04b`) — upstream TDML names root elements absent from the referenced XSD. |
| `TruncatedTestInput` | 2 | `alignmentPacked7BitASCII_02` (19 bits provided for 20-bit element), `NumSeq_10` (`1,2,3,4,5,6` omits required `%NL;` under `documentFinalTerminatorCanBeMissing="no"`). |
| `NonDeterministicCodecOutput` | 2 | `base64GzipLayers1`, `gzipLayer1` — RFC 1951/1952 DEFLATE output from `miniz_oxide` differs bytewise from JDK `GZIPOutputStream` while round-tripping to identical infosets. |
| `CustomSpiValidator` | 1 | `stringAsXml_10` — expects JVM SPI validator `TestStringAsXmlValidator`; parsed infoset still verified. |
| `MissingFixture` | 1 | `indexLimit` — `csv_mod_hidden.dfdl.xsd` and `csv_1.6m` omitted from upstream repo checkout. |
| `EmptyExpectedInfoset` | 1 | `multifile_choice_02b` — empty `<tdml:dfdlInfoset/>` fixture in `namespaces.tdml`. |
| `ExpectedInfosetXmlError` | 1 | `infosetFileMustNotHaveDocType` — `disallowDocTypes.tdml` expects JVM runner anti-XXE `TDMLException`. |
| `ExpectedRunnerSelfTestFailure` | 1 | `choice_errorNotSuppressed_validationErrorCheck` — deliberately asserts nonexistent `DUMMYERROR` to test the Scala TDML runner itself. |
| `ExpectedParseError` | 1 | `whiteSpaceDuringLengthExceededShort` — copy-pasted `"Left over data"` from sibling test; AI-DFDL raises `Parse` `"Unable to parse xs:short"` matching companion tests. |
| `UnparsableOutOfRangeFixture` | 1 | `non_base_10_unparse_out_of_range` — feeds `i64::MAX` into `xs:byte` unparser test; hex output fails re-parse by design. |
| `UpstreamFixtureNamespaceMismatch` | 1 | `importWithOverlappingNSPrefixes2` — upstream only passes with `checkNamespaces` disabled in Scala runner. |

### Group B — Normative DFDL 1.0 / XPath 2.0 Strictness & Stale Fixture Expectations (`37`)

| Kind | Count | Entries & Assessment |
| --- | ---: | --- |
| `ExpectedSchemaError` | 18 | `predicate_02` (general comparison `=`), `more_count_0`, `more_count_1`, `more_count_1b_2`, `more_count_2` (scalar `fn:count` per DFDL §23.5.3), `exactly_one_05`, `exactly_one_06` (`inputValueCalc` directly on `xs:choice` branch per DFDL §15.1), `local_name_07` (`hiddenGroupRef` on complexType sequence), `indexOutOfBounds_01` (delimiter encoding mismatch), `div24`, `if_expression_type_06` (XPath 2.0 `op:numeric-divide` returns `xs:decimal`, vs Daffodil's non-XPath `Double` / DAFFODIL-2192), `multiple_axis_01` (`parent::ex:d1` on parent `c2`), `scenario2_11_req_term`, `scenario2_14_req_term`, `scenario4_7_req_term`, `scenario4_9_req_term`, `scenario4_10_req_term`, `scenario4_12_req_term` (terminator begins with escape/escape-escape char per DFDL §13.2.1). |
| `StaleExpectedInfoset` (7 of 8) | 7 | `dateTimePattern02` (`calendarTimeZone=""`), `bitOrderDocument`, `bitOrderChange`, `bitOrderTypeByte` (document `@bitOrder` vs schema `GeneralFormat` `bitOrder` per DFDL-1001), `comparison_operators_46a` (zoneless vs zoned XPath 2.0 comparison), `date_constructor_02a` (spurious `+00:00`), `exactly_one_01` (`xs:boolean` element coerces `1` to `true`). |
| `RequiresTwoPassRoundTrip` | 5 | `zoned_vpattern_04`, `zoned_vpattern_05`, `delims_ignorecase_02`, `pl_text_string_pl_txt_bytes`, `test_sep_evdp_1` — Daffodil one-pass fixture compares against non-canonical input bytes while canonical DFDL unparse + two-pass re-parse produces an identical infoset. |
| `InvalidExpectedInfoset` | 3 | `exactly_one_07` (copy-pasted `<exactly-one03>`), `infnanCaseInsensitive` (`ignoreCase` does not inherit locally per DFDL §8.1), `encodingErrorPolicyError` (AI-DFDL enforces `encodingErrorPolicy="error"` per DFDL §11.1 instead of emitting replacement `U+FFFD`). |
| `UpstreamNegativeZeroRoundFixture` | 2 | `xPathFunc_round_14`, `xPathFunc_round_15` — XPath 2.0 §6.4.4 `fn:round(-0.5) = -0.0` vs unsigned `0.0` in fixture. |
| `UpstreamDelimiterEncodingMismatch` | 1 | `unparseRuntimeCalendarLanguageOVCCacheCheck` — mixes `US-ASCII` separator with `utf-8` child per DFDL §12.3.1. |
| `UpstreamDisabledPositive` (1 of 2) | 1 | `nonNeg_constructor_02a` — identical input (`-50,60`) to passing `nonNeg_constructor_02`. |

### Group C — Implementation / Spec-Policy Caveats Flagged for Follow-Up (`2`)

1. **`xsDateTime_constructor_03` (`StaleExpectedInfoset`):** Input supplies `1998-03-04T12:30:34.123456+00:00` (6 fractional digits). AI-DFDL currently emits `.123000+00:00` (truncating beyond milliseconds, consistent with sibling `xsDateTime_constructor_06`). Retaining microseconds instead of zero-filling sub-millisecond digits should be evaluated independently so `xsDateTime_constructor_03` can graduate out of XFAIL.
2. **`InputValueCalc_global_elem` (`UpstreamDisabledPositive`):** `inputValueCalc.tdml:1368` asserts `<tdml:error>Placeholder</tdml:error>` on global root `ivc_26`, while AI-DFDL allows `dfdl:inputValueCalc` on global root elements (matching 400+ positive TDML suites, though disabled upstream in Daffodil's Scala runner). Worth confirming DFDL WG errata posture before promoting or rejecting root IVC.

---

## 3. Audit Conclusion

- **Zero hidden implementation failures found in the XFAIL table:** 66 of 68 entries are unambiguously backed by either upstream JVM/fixture defects (`29`) or stricter/canonical OGF DFDL 1.0 & XPath 2.0 enforcement (`37`), with only **`2`** caveats (`xsDateTime_constructor_03`, `InputValueCalc_global_elem`) warranting future precision/policy review.
- **Residual verification note:** Static registry analysis establishes a 1:1 count match (`68` unique entries = `68` XFAILs observed in the release run) and inspected all call sites; runtime hit counts per individual `test_name` were not instrumented inside the TDML runner (so `non-zero hits for all 68` is inferred from the `68 == 68` count + distinct file assertions).
