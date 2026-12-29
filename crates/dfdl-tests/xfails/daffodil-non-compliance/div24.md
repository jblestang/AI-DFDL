# `div24` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `div24` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L7577-L7586) (lines 7577–7586) |
| Schema | [`expressions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L7366-L7366) & [`div24`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L7394-L7394) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L986-L994`](../../src/tdml/upstream_defects.rs#L986-L994) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `The expression result type 'Decimal' must be manually cast to 'Float'` |

## Upstream TDML Excerpt

### Schema definition (`XPathMath` in `expressions.tdml`)

```xml
<!-- <dfdl:format> lines 7366–7366 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="div24"> lines 7394–7394 -->
    <xs:element name="div24" type="xs:float" dfdl:inputValueCalc="{ (xs:int(5)) div xs:int(3) }" />
```

### Test case (lines 7577–7586)

```xml
  <tdml:parserTestCase name="div24" root="div24" model="XPathMath" description="Section 23 - DFDL Expressions - div"
    config="cfg_errorOnResultCoercion">
    <tdml:document></tdml:document>
      <tdml:errors>
        <tdml:error>result type</tdml:error>
        <tdml:error>Double</tdml:error>
        <tdml:error>must be manually cast</tdml:error>
        <tdml:error>Float</tdml:error>
      </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / Functions & Operators §6.2.4 (`op:numeric-divide`)** explicitly mandates that `div` between two `xs:integer` or `xs:decimal` operands returns **`xs:decimal`**. Only when at least one operand is `xs:float` or `xs:double` does the result widen to floating point.

| Sub-expression | Inferred Type (XPath 2.0) | Target Type | Rule |
| :--- | :--- | :--- | :--- |
| `xs:int(5)` | `xs:int` | — | Integer operand |
| `xs:int(3)` | `xs:int` | — | Integer operand |
| `xs:int(5) div xs:int(3)` | **`xs:decimal`** *(F&O §6.2.4)* | `xs:float` *(element `div24`)* | Requires explicit `xs:float(...)` cast |

## 2. What Our Implementation Does Today

AI-DFDL's static type checker ([`ast_checks.rs:L628-L641`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) and [`L680-L690`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) follows F&O §6.2.4 verbatim.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Type inference | Evaluates `BinaryOp::Div` | Returns `Some("Decimal")` |
| 2 | Compatibility check | Compares inferred type against target/branch | Raises SDE: `The expression result type 'Decimal' must be manually cast to 'Float'` |

The TDML runner ([`upstream_defects.rs:L986-L994`](../../src/tdml/upstream_defects.rs#L986-L994)) strictly checks suite suffix `section23/dfdl_expressions/expressions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `The expression result type 'Decimal' must be manually cast to 'Float'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil (`DAFFODIL-2192`) | XPath 2.0 F&O §6.2.4 / AI-DFDL |
| :--- | :--- | :--- |
| Inferred `div` type | `xs:double` *(non-conformant)* | **`xs:decimal`** *(normative)* |
| Expected SDE text | `DAFFODIL-2192`: infers `xs:double` instead of `xs:decimal` and reports `Double must be manually cast to Float`. | `The expression result type 'Decimal' must be manually cast to 'Float'` |

Minimal schema fix:
```xml
<xs:element name="div24" type="xs:float" dfdl:inputValueCalc="{ xs:float((xs:int(5)) div xs:int(3)) }" />
```

**Verdict:** Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`).
