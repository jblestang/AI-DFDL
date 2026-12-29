# `substringbefore_09` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `substringbefore_09` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L2069-L2078) (lines 2069–2078) |
| Classification | `MissingRootElement` (Root element missing from referenced schema) |
| AI-DFDL Registry | [`upstream_defects.rs:L587-L595`](../../src/tdml/upstream_defects.rs#L587-L595) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `No global element found matching root 'e_substringbefore8'` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="substringbefore_09" root="e_substringbefore8"
    model="Functions.dfdl.xsd" description="Section 23 - Functions - fn:substring-before - DFDL-23-107R">

    <tdml:document/>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>fn:substring-before</tdml:error>
      <tdml:error>requires 2 argument(s)</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §5.2**: the compiler must resolve the requested global root element before validating expressions.

## 2. What Our Implementation Does Today

The compiler ([`crates/dfdl-schema/src/compiler/lower/mod.rs`](../../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) raises `DFDLErrorKind::SchemaDefinition`: *"No global element found matching root 'e_substringbefore8'"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L587-L595)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `No global element found matching root 'e_substringbefore8'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test requests `root="e_substringbefore8"`, which does not exist in `Functions.dfdl.xsd` (only `e_substringbefore1..6` exist). Compilation therefore legitimately stops before reaching the intended `fn:substring-before` arity error.

**Verdict:** Confirmed upstream test defect (non-existent global root element).
