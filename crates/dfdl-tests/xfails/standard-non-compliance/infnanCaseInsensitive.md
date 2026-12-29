# `infnanCaseInsensitive` (`section13/text_number_props/TextNumberProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `infnanCaseInsensitive` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L4050-L4068) (lines 4050–4068) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L953-L961`](../../src/tdml/upstream_defects.rs#L953-L961) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Unable to parse xs:double from text: 'Infinity'` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="infnanCaseInsensitive" root="infnanCaseInsensitive"
    model="textprops"
    description="Read infinity and not a number, ignoring case">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[Infinity|-iNfInItY|NOTaNumber]]]></tdml:documentPart>
    </tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <infnanCaseInsensitive>
          <posinf>INF</posinf>
          <neginf>-INF</neginf>
          <nan>NaN</nan>
        </infnanCaseInsensitive>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §8.1** (lexical property scoping): local properties placed on a complex parent element **do not inherit** to child simple elements (only `<dfdl:format>` / `<dfdl:defineFormat>` annotations or properties on the element/type itself apply).

## 2. What Our Implementation Does Today

AI-DFDL resolves `ignoreCase="no"` from the enclosing `<dfdl:format>` for child simple elements `posinf`/`neginf`/`nan` ([`crates/dfdl-parser/src/text/parse_scalar.rs`](../../../dfdl-parser/src/text/parse_scalar.rs#L222)) and rejects `'Infinity'` with `DFDLErrorKind::Parse`. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L953-L961)) strictly checks the suite suffix (`section13/text_number_props/TextNumberProps.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Unable to parse xs:double from text: 'Infinity'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`TextNumberProps.tdml:3511` sets `dfdl:ignoreCase="yes"` only on the enclosing complex parent `infnanCaseInsensitive`. Under GFD.240 §8.1, that property does not scope down to child `posinf`.

**Verdict:** Confirmed upstream test defect (violates GFD.240 §8.1 lexical scoping).
