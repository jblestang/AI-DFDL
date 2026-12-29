# `textNumberPattern_negativeIgnored01b` (`section13/text_number_props/TextNumberProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `textNumberPattern_negativeIgnored01b` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L480-L490) (lines 480–490) |
| Schema | [`TextNumberProps.tdml` (`dfdl:format`)](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L34-L34) & *(root `tnp04b` **not found** in `TextNumberProps.tdml`)* |
| Classification | `MissingRootElement` (Root element missing from referenced schema) |
| AI-DFDL Registry | [`upstream_defects.rs:L598-L606`](../../src/tdml/upstream_defects.rs#L598-L606) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `No global element found matching root 'tnp04b'` |

## Upstream TDML Excerpt

### Schema definition (`textNumberPattern` in `TextNumberProps.tdml`)

```xml
<!-- <dfdl:format> lines 34–34 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited" occursCountKind="implicit"/>

<!-- Root element 'tnp04b' does not exist in crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml -->
```

### Test case (lines 480–490)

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

**OGF GFD.240 (DFDL 1.0) §5.2**: the schema compiler must resolve the requested global root element and raise a *Schema Definition Error* when it does not exist (no silent fallback).

| Attribute | Declared Value | Available Roots in Schema | Exists? |
| :--- | :--- | :--- | :--- |
| `root` | **`tnp04b`** | `tnp01..tnp19` in `textNumberPattern` | **No** |

## 2. What Our Implementation Does Today

The compiler ([`lower/mod.rs:L976-L980`](../../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) rejects the missing root before expression/parse checks run.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Lookup global element `tnp04b` | Not found |
| 2 | SDE emission | `No global element found matching root 'tnp04b'` |

The TDML runner ([`upstream_defects.rs:L598-L606`](../../src/tdml/upstream_defects.rs#L598-L606)) strictly checks suite suffix `section13/text_number_props/TextNumberProps.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `No global element found matching root 'tnp04b'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `root` | Status |
| :--- | :--- | :--- |
| [`textNumberPattern_negativeIgnored01`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L456-L469) | Valid root | PASS |
| `textNumberPattern_negativeIgnored01b` | **`tnp04b`** *(non-existent)* | **Compilation stops legitimately at missing-root SDE** |

**Verdict:** Confirmed upstream test defect (non-existent global root element `tnp04b`).
