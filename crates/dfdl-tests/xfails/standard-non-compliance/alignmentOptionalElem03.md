# `alignmentOptionalElem03` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `alignmentOptionalElem03` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L2527-L2540) (lines 2527–2540) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L886-L894`](../../src/tdml/upstream_defects.rs#L886-L894) |
| Verified Substring | `Schema Definition Warning` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="alignmentOptionalElem03" root="e10b"
    model="alignmentSchema" description="Section 12.1 Aligned Data - Avoid Ambiguity when parsing - DFDL-12-011R">

  <tdml:document>
    <tdml:documentPart type="bits">00001011 00000100 00001110 00001001 00001011 00001011</tdml:documentPart>
  </tdml:document>
  <tdml:infoset>
    <tdml:dfdlInfoset><e10b><varArr><e>11</e><e>4</e><e>14</e><e>9</e><e>11</e></varArr><one>11</one></e10b>
  </tdml:dfdlInfoset>
  </tdml:infoset>
  <tdml:warnings>
    <tdml:warning>Schema Definition Warning Palceholder</tdml:warning>
  </tdml:warnings>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.1**: aligning an optional element or variable-length array may emit a *Schema Definition Warning*.

## 2. What Our Implementation Does Today

AI-DFDL emits a `Schema Definition Warning`, and the runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L384)) checks for the presence of `Schema Definition Warning`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The upstream TDML expectation contains the literal typo **`Schema Definition Warning Palceholder`** (`Palceholder`).

**Verdict:** Confirmed literal typo in upstream TDML expectation (`Palceholder`).
