# `if_expression_type_06` (`section23/dfdl_expressions/expressions2.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `if_expression_type_06` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions2.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions2.tdml#L214-L224) (lines 214–224) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L997-L1005`](../../src/tdml/upstream_defects.rs#L997-L1005) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `If-expression branches must have similar types: Decimal vs String` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="if_expression_type_06" root="e5" model="s1"
    description="convert then and else parts of if expression.">
    <tdml:document>
      <tdml:documentPart type="bits">10</tdml:documentPart></tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>If-expression branches must have similar types</tdml:error>
      <tdml:error>Double</tdml:error>
      <tdml:error>String</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / F&O §6.2.4 (`op:numeric-divide`)** explicitly specifies that `div` between two `xs:integer` or `xs:decimal` operands returns **`xs:decimal`** (not `xs:double`). Only an `xs:float` or `xs:double` operand widens the result type.

## 2. What Our Implementation Does Today

Static type checking ([`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) and [`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) infers `Decimal` per XPath 2.0, requires an explicit cast (or compatible branch types), and raises `DFDLErrorKind::SchemaDefinition`. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L997-L1005)) strictly checks the suite suffix (`section23/dfdl_expressions/expressions2.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `If-expression branches must have similar types: Decimal vs String` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The expression `../count div 0.75` (`xs:unsignedByte div xs:decimal`) evaluates to `xs:decimal` under XPath 2.0 F&O §6.2.4, conflicting with the `xs:string` type of the other `if (...) then ... else ...` branch. The upstream test relies on Apache Daffodil's non-conformant `Double` result type (`DAFFODIL-2192`). This is a known non-compliance of Apache Daffodil (`DAFFODIL-2192`) relative to XPath 2.0; AI-DFDL follows the normative specification.

**Verdict:** Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`).
