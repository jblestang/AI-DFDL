# `more_count_0` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `more_count_0` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3270-L3286) (lines 3270–3286) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L498-L506`](../../src/tdml/upstream_defects.rs#L498-L506) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `fn:count must be an array` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="more_count_0" root="more_count"
    model="Functions.dfdl.xsd" description="Section 23 ">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[1,2,3]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <more_count>
          <i1>1</i1>
          <i2>2</i2>
          <i3>3</i3>
        </more_count>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §23.5.3** (`fn:count`) and **§5.3.1** (normative array definition: `maxOccurs > 1` or `unbounded`) require the argument to `fn:count(...)` to reference an array. Passing a scalar element is a static *Schema Definition Error*.

## 2. What Our Implementation Does Today

Static HIR path validation ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L260-L410)) checks the declared cardinality of the target of `fn:count(...)` and rejects any scalar path with `DFDLErrorKind::SchemaDefinition`: *"The argument to fn:count must be an array"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L498-L506)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `fn:count must be an array` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Element `more_count` evaluates `fn:count(/ex:more_count) eq 3` on a scalar root (`maxOccurs="1"`). This directly contradicts passing official tests `count_03` and `more_count_1b` in the same `Functions.tdml` file, which assert this exact static SDE.

**Verdict:** Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests).
