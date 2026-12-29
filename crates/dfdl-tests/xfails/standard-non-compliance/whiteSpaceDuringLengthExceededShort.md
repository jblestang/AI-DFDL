# `whiteSpaceDuringLengthExceededShort` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `whiteSpaceDuringLengthExceededShort` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L1198-L1205) (lines 1198–1205) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L29-L32) & [`s_1`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L66-L67) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L898-L906`](../../src/tdml/upstream_defects.rs#L898-L906) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Unable to parse xs:short from text: 11 11` |

## Upstream TDML Excerpt

### Schema definition (`SimpleTypes-Embedded.dfdl.xsd` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 29–32 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="implicit" representation="text"
        lengthUnits="bytes" encoding="US-ASCII" initiator="" terminator="" calendarTimeZone="UTC"
                 separator="" textNumberCheckPolicy="lax" ignoreCase="no" textNumberRep="standard"
        textPadKind="padChar" textTrimKind="padChar"/>

<!-- <xs:element name="s_1"> lines 66–67 -->
    <xs:element name="s_1" type="xs:short" dfdl:lengthKind="explicit"
      dfdl:length="{ 5 }" />
```

### Test case (lines 1198–1205)

```xml
  <tdml:parserTestCase name="whiteSpaceDuringLengthExceededShort"
    root="s_1" model="SimpleTypes-Embedded.dfdl.xsd"
    description="Test parsing when encountering a whitespace character during a valid invalid short - DFDL-5-014R">
    <tdml:document><![CDATA[11 111]]></tdml:document>
    <tdml:errors>
      <tdml:error>Left over data</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.3 / §13.6**: for `s_1` (`xs:short`, explicit `dfdl:length="5"`), the parser reads exactly 5 bytes (`"11 11"`) and parses `xs:short` **before** checking any 6th byte.

| Byte Slice | Content | Length | Meaning |
| :--- | :--- | ---: | :--- |
| Bytes `0..5` | `"11 11"` | 5 bytes | Field `s_1` — embedded space is invalid in `xs:short` (**`Unable to parse`**) |
| Byte `5` | `"1"` | 1 byte | Never reached because `s_1` already failed |

## 2. What Our Implementation Does Today

AI-DFDL reads the 5-byte slice `"11 11"` and fails immediately with `DFDLErrorKind::Parse`.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Extract explicit 5-byte text for `s_1` | `"11 11"` |
| 2 | Parse `xs:short` | `DFDLErrorKind::Parse`: `Unable to parse xs:short from text: 11 11` |

The TDML runner ([`upstream_defects.rs:L898-L906`](../../src/tdml/upstream_defects.rs#L898-L906)) strictly checks suite suffix `section05/simple_types/SimpleTypes.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `Unable to parse xs:short from text: 11 11` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Input (6 bytes) | Expected Error Substring | Validity |
| :--- | :--- | :--- | :--- |
| [`whiteSpaceAfterLengthExceededShort`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L1180-L1187) | trailing space | `Left over data` | Space after 5-byte number |
| [`whiteSpaceDuringValidShort`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L1251-L1260) | internal space (5 B) | `Unable to parse` | PASS |
| `whiteSpaceDuringLengthExceededShort` | `"11 111"` | `Left over data` *(copy-pasted!)* | **Should be `Unable to parse`** |

**Verdict:** Confirmed upstream test defect (copy-pasted `Left over data` substring).
