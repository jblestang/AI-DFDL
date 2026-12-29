# `predicate_02` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `predicate_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4374-L4389) (lines 4374–4389) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L342-L350`](../../src/tdml/upstream_defects.rs#L342-L350) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `General comparison operator '=' is not supported` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="predicate_02" root="e2"
    model="predicates" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>one,two;three,four;five,six</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e4>
          <ex:item>one</ex:item>
          <ex:item>two</ex:item>
          <ex:item>three</ex:item>
          <ex:p>one</ex:p>
        </ex:e4>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §23.2 / §23.4** (`DFDL-23-067R`) prohibits XPath general comparison operators (`=`, `!=`, `<`, `<=`, `>`, `>=`) in DFDL expressions (only value comparison operators `eq`, `ne`, `lt`, `le`, `gt`, `ge` are permitted) and requires path predicates to be integer expressions.

## 2. What Our Implementation Does Today

The expression parser ([`crates/dfdl-core/src/expr/parser.rs`](../../../dfdl-core/src/expr/parser.rs#L350-L365)) rejects general comparison operators (`=` here) at compile time with `DFDLErrorKind::SchemaDefinition`: *"General comparison operator '=' is not supported in DFDL expressions; use value comparison operator ('eq' or 'ne') instead"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L342-L350)) strictly checks the suite suffix (`section23/dfdl_expressions/expressions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `General comparison operator '=' is not supported` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Companion test `predicate_03` in the same `expressions.tdml` suite explicitly expects a *Schema Definition Error* for this exact pattern. By contrast, `predicate_02` (targeting `root="e2"`) carries a `<tdml:infoset><ex:e4>…</ex:e4></tdml:infoset>` copy-pasted from `predicate_04` (its root name does not even match the declared `root`).

**Verdict:** Confirmed upstream test defect (copy-pasted `<tdml:infoset>` on a negative SDE case).
