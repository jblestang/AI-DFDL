# `div24` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `div24` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L7577-L7586) (lines 7577–7586) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L986-L994`](../../src/tdml/upstream_defects.rs#L986-L994) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `The expression result type 'Decimal' must be manually cast to 'Float'` |

## Upstream TDML Excerpt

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

**XPath 2.0 / F&O §6.2.4 (`op:numeric-divide`)** explicitly specifies that `div` between two `xs:integer` or `xs:decimal` operands returns **`xs:decimal`** (not `xs:double`). Only an `xs:float` or `xs:double` operand widens the result type.

## 2. What Our Implementation Does Today

Static type checking ([`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) and [`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) infers `Decimal` per XPath 2.0, requires an explicit cast (or compatible branch types), and raises `DFDLErrorKind::SchemaDefinition`. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L986-L994)) strictly checks the suite suffix (`section23/dfdl_expressions/expressions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `The expression result type 'Decimal' must be manually cast to 'Float'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`xs:int(5) div xs:int(3)` evaluates to `xs:decimal` under XPath 2.0 F&O §6.2.4. The upstream test asserts Apache Daffodil's non-conformant `Double` result type (`DAFFODIL-2192`) while implicit `Decimal -> Float` coercion is disabled. This is a known non-compliance of Apache Daffodil (`DAFFODIL-2192`) relative to XPath 2.0; AI-DFDL follows the normative specification.

**Verdict:** Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`).
