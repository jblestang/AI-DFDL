# `if_expression_type_06` (`section23/dfdl_expressions/expressions2.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `if_expression_type_06` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions2.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions2.tdml#L214-L224) (lines 214–224) |
| Schema | [`expressions2.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_expressions/expressions2.tdml#L35-L38) & [`e5`](../../tests/daffodil/section23/dfdl_expressions/expressions2.tdml#L82-L89) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L997-L1005`](../../src/tdml/upstream_defects.rs#L997-L1005) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `If-expression branches must have similar types: Decimal vs String` |

## Upstream TDML Excerpt

### Schema definition (`s1` in `expressions2.tdml`)

```xml
<!-- <dfdl:format> lines 35–38 -->
    <dfdl:format
      ref="ex:GeneralFormat"
      lengthKind="explicit" 
      representation="binary" lengthUnits="bits"/>

<!-- <xs:element name="e5"> lines 82–89 -->
  <xs:element name="e5" dfdl:lengthKind="implicit">
   <xs:complexType>
    <xs:sequence>
     <xs:element name="count" type="xs:unsignedByte" dfdl:length="2" />
     <xs:element name="ovc" type="xs:unsignedByte" dfdl:inputValueCalc="{ xs:unsignedByte(5 + (if (../count eq 1) then ../count div 0.75 else '0') + 6) }" />
    </xs:sequence>
   </xs:complexType>
  </xs:element>
```

### Test case (lines 214–224)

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

**XPath 2.0 / Functions & Operators §6.2.4 (`op:numeric-divide`)** explicitly mandates that `div` between two `xs:integer` or `xs:decimal` operands returns **`xs:decimal`**. Only when at least one operand is `xs:float` or `xs:double` does the result widen to floating point.

| Sub-expression | Inferred Type (XPath 2.0) | Rule |
| :--- | :--- | :--- |
| `../count` | `xs:unsignedByte` | Integer operand |
| `0.75` | `xs:decimal` | Decimal literal (not `xs:double`!) |
| `../count div 0.75` (`then` branch) | **`xs:decimal`** *(F&O §6.2.4)* | Division of integer by decimal yields `xs:decimal` |
| `'0'` (`else` branch) | `xs:string` | Incompatible with `xs:decimal` |

## 2. What Our Implementation Does Today

AI-DFDL's static type checker ([`ast_checks.rs:L628-L641`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) and [`L680-L690`](../../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) follows F&O §6.2.4 verbatim.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Type inference | Evaluates `BinaryOp::Div` | Returns `Some("Decimal")` |
| 2 | Compatibility check | Compares inferred type against target/branch | Raises SDE: `If-expression branches must have similar types: Decimal vs String` |

The TDML runner ([`upstream_defects.rs:L997-L1005`](../../src/tdml/upstream_defects.rs#L997-L1005)) strictly checks suite suffix `section23/dfdl_expressions/expressions2.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `If-expression branches must have similar types: Decimal vs String` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil (`DAFFODIL-2192`) | XPath 2.0 F&O §6.2.4 / AI-DFDL |
| :--- | :--- | :--- |
| Inferred `div` type | `xs:double` *(non-conformant)* | **`xs:decimal`** *(normative)* |
| Expected SDE text | `DAFFODIL-2192`: infers `Double` instead of `Decimal`, expecting `Double vs String`. | `If-expression branches must have similar types: Decimal vs String` |

Minimal schema fix:
```xml
<!-- Use consistent branch types (e.g., `else 0.0` or explicit casts) -->
```

**Verdict:** Apache Daffodil non-compliance (`DAFFODIL-2192` returns `Double` instead of XPath 2.0 `xs:decimal`).
