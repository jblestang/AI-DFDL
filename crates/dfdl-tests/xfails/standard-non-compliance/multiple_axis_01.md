# `multiple_axis_01` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `multiple_axis_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L5800-L5816) (lines 5800–5816) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1052-L1060`](../../src/tdml/upstream_defects.rs#L1052-L1060) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `parent::ex:d1 does not match parent element 'c2'` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="multiple_axis_01" root="e14"
    model="axes" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>abc</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e14>
          <ex:c1>abc</ex:c1>
          <ex:c2>
            <ex:d1>abc</ex:d1>
            <ex:d2>abc</ex:d2>
          </ex:c2>
          <ex:c3>abc</ex:c3>
        </ex:e14>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 §3.2.1.1** and **GFD.240 §23.2** define the `parent::QName` axis as selecting the unique parent node of the context node *only if it is named `QName`*. It never selects a sibling element.

## 2. What Our Implementation Does Today

Static HIR path resolution ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L440)) validates the actual parent name (`c2`) against `parent::ex:d1` and rejects the path with `DFDLErrorKind::SchemaDefinition`: *"parent::ex:d1 does not match parent element 'c2'"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1052-L1060)) strictly checks the suite suffix (`section23/dfdl_expressions/expressions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `parent::ex:d1 does not match parent element 'c2'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

In `expressions.tdml` (`e14/c2/d2`), element `d2` evaluates `dfdl:inputValueCalc="{ parent::ex:d1 }"` even though `c2` is its parent and `d1` is a sibling. The expression should be `../ex:d1` (or `parent::ex:c2/ex:d1`).

**Verdict:** Confirmed upstream test defect (misuse of `parent::` axis to address a sibling).
