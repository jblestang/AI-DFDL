# `whiteSpaceDuringLengthExceededShort` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `whiteSpaceDuringLengthExceededShort` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L1198-L1205) (lines 1198–1205) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L898-L906`](../../src/tdml/upstream_defects.rs#L898-L906) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Unable to parse xs:short from text: 11 11` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §12.3.3 / §13.6**: for a text `xs:short` element with explicit `dfdl:length="5"`, the parser first extracts the 5-byte field (`"11 11"`) and then attempts numeric conversion. The disallowed embedded space triggers a *Processing Error* (`Unable to parse`) before the 6th byte is ever inspected.

## 2. What Our Implementation Does Today

AI-DFDL fails immediately with `DFDLErrorKind::Parse`: *"Unable to parse xs:short from text: 11 11"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L898-L906)) strictly checks the suite suffix (`section05/simple_types/SimpleTypes.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Unable to parse xs:short from text: 11 11` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`SimpleTypes.tdml:1198` expects *"Left over data"* (copy-pasted from `whiteSpaceAfterLengthExceededShort` at line 1180). All sibling `whiteSpaceDuringLengthExceeded*` tests (`Int`, `Integer`, `Long`, `Byte`, `Unsigned*`) assert *"Unable to parse"*.

**Verdict:** Confirmed upstream test defect (copy-pasted `Left over data` substring).
