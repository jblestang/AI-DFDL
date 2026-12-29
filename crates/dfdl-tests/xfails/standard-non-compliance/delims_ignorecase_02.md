# `delims_ignorecase_02` (`section12/delimiter_properties/DelimiterProperties.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `delims_ignorecase_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml`](../../tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml#L864-L875) (lines 864–875) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L964-L972`](../../src/tdml/upstream_defects.rs#L964-L972) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="delims_ignorecase_02" root="e2"
    model="ignoreCase" description="delimiters with ignore case">
    <tdml:document><![CDATA[iiXXaa1ssaa2SSaa3ssaa4YYtt]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e2> 
          <s1>1ssaa2</s1>
          <s1>3ssaa4</s1>
        </e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3** (`dfdl:ignoreCase="yes"`): case-insensitive matching applies on parse; on unparse, the processor must emit the **canonical literal delimiters declared in the schema** (`II`/`XX`/`AA`/`SS`/`YY`/`TT`), not the lowercase input casing.

## 2. What Our Implementation Does Today

AI-DFDL parses lowercase delimiters (Pass 1 matches expected infoset) and unparses canonical uppercase schema delimiters. The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L792)) verifies equivalence via `twoPass`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The input uses lowercase delimiters while the schema declares uppercase literals with `roundTrip="true"` (implicit `onePass`), which is impossible under DFDL §12.3.

**Verdict:** Impossible `onePass` round-trip (`twoPass` required by GFD.240 §12.3).
