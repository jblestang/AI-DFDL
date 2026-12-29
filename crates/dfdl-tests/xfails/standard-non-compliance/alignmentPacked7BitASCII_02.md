# `alignmentPacked7BitASCII_02` (`section11/content_framing_properties/ContentFramingProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `alignmentPacked7BitASCII_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml`](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L737-L747) (lines 737–747) |
| Classification | `TruncatedTestInput` (Truncated test input or missing required final terminator) |
| AI-DFDL Registry | [`upstream_defects.rs:L353-L361`](../../src/tdml/upstream_defects.rs#L353-L361) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Consumed 13 bit(s)` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="alignmentPacked7BitASCII_02" root="e7"
    model="packed7BitASCII" roundTrip="true">
    <tdml:document bitOrder="LSBFirst">
      <tdml:documentPart type="bits" byteOrder="RTL">  0110010 0110100 01010</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e7>42</e7>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.1** (`leadingSkip`, `alignment`, `alignmentUnits="bits"`): element `e7` requires `5` skip bits + `1` fill bit (align to 6 bits) + `2 × 7 = 14` bits for two 7-bit ASCII characters, totaling **20 required bits**.

## 2. What Our Implementation Does Today

Parsing fails cleanly with `DFDLErrorKind::Parse` after partial consumption (`Consumed 13 bit(s)`). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L353-L361)) strictly checks the suite suffix (`section11/content_framing_properties/ContentFramingProps.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Consumed 13 bit(s)` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test's `<tdml:documentPart type="bits">` supplies only **19 bits** (`7 + 7 + 5`), one bit short of the 20 bits mandated by the schema.

**Verdict:** Truncated upstream input fixture (19 bits provided for 20 required).
