# `NumSeq_10` (`section12/lengthKind/DelimitedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `NumSeq_10` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/DelimitedTests.tdml`](../../tests/daffodil/section12/lengthKind/DelimitedTests.tdml#L710-L726) (lines 710–726) |
| Classification | `TruncatedTestInput` (Truncated test input or missing required final terminator) |
| AI-DFDL Registry | [`upstream_defects.rs:L975-L983`](../../src/tdml/upstream_defects.rs#L975-L983) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Delimiter not found! Was looking for (%NL;) but found "end of input"` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §12.3.2** (`dfdl:documentFinalTerminatorCanBeMissing="no"`) requires the final terminator (`%NL;`) to be present at EOF whenever this property is `no`.

## 2. What Our Implementation Does Today

AI-DFDL checks `can_omit_document_final_terminator_sir` ([`crates/dfdl-parser/src/lib.rs`](../../../dfdl-parser/src/lib.rs#L2434-L2438)) and rejects the input with `DFDLErrorKind::Parse`: *"Delimiter not found! Was looking for (%NL;) but found \"end of input\""*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L975-L983)) strictly checks the suite suffix (`section12/lengthKind/DelimitedTests.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Delimiter not found! Was looking for (%NL;) but found "end of input"` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`DelimitedTests.tdml` inherits `documentFinalTerminatorCanBeMissing="no"` from `DFDLGeneralFormatBase.dfdl.xsd`, yet the input `'1,2,3,4,5,6'` omits the mandatory trailing `%NL;`.

**Verdict:** Incomplete upstream input fixture (missing required final `%NL;` terminator per GFD.240 §12.3.2).
