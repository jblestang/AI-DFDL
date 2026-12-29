# `more_count_2` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `more_count_2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3360-L3381) (lines 3360–3381) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L531-L539`](../../src/tdml/upstream_defects.rs#L531-L539) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `fn:count must be an array` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="more_count_2" root="more_count2"
    model="Functions.dfdl.xsd" description="Section 23 ">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[#:1,#:2,#:3,#:4,#:5]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <more_count2>
          <array>
            <i1>1</i1>
            <i1>2</i1>
            <i1>3</i1>
            <i1>4</i1>
            <i1>5</i1>
          </array>
          <occurs>5</occurs>
        </more_count2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §23.5.3** (`fn:count`) and **§5.3.1** (normative array definition: `maxOccurs > 1` or `unbounded`) require the argument to `fn:count(...)` to reference an array. Passing a scalar element is a static *Schema Definition Error*.

## 2. What Our Implementation Does Today

Static HIR path validation ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L260-L410)) checks the declared cardinality of the target of `fn:count(...)` and rejects any scalar path with `DFDLErrorKind::SchemaDefinition`: *"The argument to fn:count must be an array"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L531-L539)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `fn:count must be an array` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Evaluates `fn:count(/ex:more_count2/ex:array)` where child element `ex:array` is declared with `maxOccurs="1"` (scalar in DFDL). This directly contradicts passing official tests `count_03` and `more_count_1b` in the same `Functions.tdml` file, which assert this exact static SDE.

**Verdict:** Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests).
