# `NumSeq_10` (`section12/lengthKind/DelimitedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `NumSeq_10` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/DelimitedTests.tdml`](../../tests/daffodil/section12/lengthKind/DelimitedTests.tdml#L710-L726) (lines 710–726) |
| Schema | [`DelimitedTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/DelimitedTests.tdml#L30-L33) & [`NS_10`](../../tests/daffodil/section12/lengthKind/DelimitedTests.tdml#L149-L157) |
| Classification | `TruncatedTestInput` (Truncated test input or missing required final terminator) |
| AI-DFDL Registry | [`upstream_defects.rs:L975-L983`](../../src/tdml/upstream_defects.rs#L975-L983) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Delimiter not found! Was looking for (%NL;) but found "end of input"` |

## Upstream TDML Excerpt

### Schema definition (`lengthKindDelimited-Embedded.dfdl.xsd` in `DelimitedTests.tdml`)

```xml
<!-- <dfdl:format> lines 30–33 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited"
      lengthUnits="bytes" encoding="ascii" separator="" initiator=""
      terminator="" occursCountKind="implicit" ignoreCase="no"
      textNumberRep="standard" representation="text" initiatedContent="no" />

<!-- <xs:element name="NS_10"> lines 149–157 -->
    <xs:element name="NS_10">
      <xs:complexType>
        <xs:sequence dfdl:initiatedContent="no"
          dfdl:separatorPosition="infix" dfdl:separator=","
          dfdl:separatorSuppressionPolicy="anyEmpty" dfdl:terminator="%NL;">
          <xs:element name="num" type="xs:int" maxOccurs="unbounded" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 710–726)

```xml
  <tdml:parserTestCase name="NumSeq_10" root="NS_10"
    model="lengthKindDelimited-Embedded.dfdl.xsd" description="Section 12 lengthKind-delimited - DFDL-12-038R">
    <tdml:document><![CDATA[1,2,3,4,5,6]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <NS_10>
          <num>1</num>
          <num>2</num>
          <num>3</num>
          <num>4</num>
          <num>5</num>
          <num>6</num>
        </NS_10>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.2** (`dfdl:documentFinalTerminatorCanBeMissing="no"`): when `no`, the sequence's declared `dfdl:terminator="%NL;"` **must** appear at EOF.

| Component | Schema Property | Input `'1,2,3,4,5,6'` | Status |
| :--- | :--- | :--- | :--- |
| Elements `num` (unbounded) | `separator=","`, `infix` | `1,2,3,4,5,6` | Parsed cleanly |
| Final terminator | `terminator="%NL;"`, `documentFinalTerminatorCanBeMissing="no"` | **EOF (no `%NL;`)** | **Missing required delimiter (PE)** |

## 2. What Our Implementation Does Today

AI-DFDL checks [`can_omit_document_final_terminator_sir`](../../../dfdl-parser/src/lib.rs#L2434-L2438).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse 6 `num` elements separated by `,` | Cursor at EOF |
| 2 | Check `documentFinalTerminatorCanBeMissing` | `false` — omission forbidden |
| 3 | Match `%NL;` | Fails: `Delimiter not found! Was looking for (%NL;) but found "end of input"` |

The TDML runner ([`upstream_defects.rs:L975-L983`](../../src/tdml/upstream_defects.rs#L975-L983)) strictly checks suite suffix `section12/lengthKind/DelimitedTests.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `Delimiter not found! Was looking for (%NL;) but found "end of input"` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Fixture | Schema (`DFDLGeneralFormatBase`) |
| :--- | :--- | :--- |
| Trailing `%NL;` | **Omitted** | **Mandatory** (`documentFinalTerminatorCanBeMissing="no"`) |

**Minimal fix upstream:** append `%NL;` to the input document (or set `documentFinalTerminatorCanBeMissing="yes"`).

**Verdict:** Incomplete upstream input fixture (missing required final `%NL;` terminator per GFD.240 §12.3.2).
