# `textNumberPattern_negativeIgnored01b` (`section13/text_number_props/TextNumberProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `textNumberPattern_negativeIgnored01b` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L480-L490) (lines 480–490) |
| Classification | `MissingRootElement` (Root element missing from referenced schema) |
| AI-DFDL Registry | [`upstream_defects.rs:L598-L606`](../../src/tdml/upstream_defects.rs#L598-L606) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `No global element found matching root 'tnp04b'` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="textNumberPattern_negativeIgnored01b" root="tnp04b" model="textNumberPattern"
    description="Section 13.6 - Number properties with Text Representation - DFDL-13-073R">

    <tdml:document>
      <tdml:documentPart type="text">(4030.00),+3000.00,(233.00),+1236.00,(06.00)</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Parse Error</tdml:error>
    </tdml:errors>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §5.2**: a missing TDML root element must raise a *Schema Definition Error* and must never silently fall back to another global element.

## 2. What Our Implementation Does Today

The compiler ([`crates/dfdl-schema/src/compiler/lower/mod.rs`](../../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) rejects `root="tnp04b"` with `DFDLErrorKind::SchemaDefinition`: *"No global element found matching root 'tnp04b'"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L598-L606)) strictly checks the suite suffix (`section13/text_number_props/TextNumberProps.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `No global element found matching root 'tnp04b'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Only `tnp01..tnp19` exist in schema `textNumberPattern` (`tnp04` is used by `textNumberPattern_negativeIgnored01`/`02`). The test references a missing root `tnp04b`.

**Verdict:** Confirmed upstream test defect (non-existent global root element `tnp04b`).
