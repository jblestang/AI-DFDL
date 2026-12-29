# `indexOutOfBounds_01` (`section06/namespaces/namespaces.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `indexOutOfBounds_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L1261-L1273) (lines 1261–1273) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L875-L883`](../../src/tdml/upstream_defects.rs#L875-L883) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `terminating delimiter does not have the same encoding as the content preceding it` |

## Upstream TDML Excerpt

```xml
   <tdml:parserTestCase name="indexOutOfBounds_01"
    root="base4" model="multi_base_09.dfdl.xsd" description="import a schema - DFDL-6-007R">
    <tdml:document>
      <tdml:documentPart type="byte">35 35</tdml:documentPart>              <!-- UTF-8 for "55," -->
      <tdml:documentPart type="byte">00 41 00 3A 00 6F 00 6E 00 65 00 3A 00 41</tdml:documentPart>  <!-- UTF-16BE for "A:one:A" -->
    </tdml:document>
    <tdml:errors>
    <tdml:error>Processing Error</tdml:error>
    <tdml:error>Not enough data</tdml:error>
    <tdml:error>6</tdml:error><!-- start location -->
    <tdml:error>A:one:A</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** requires that a terminating/separating delimiter and the preceding delimited text content share a compatible character encoding (no silent `utf-8` / `utf-16be` mixing).

## 2. What Our Implementation Does Today

Schema validation ([`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505)) detects the mixed encoding on `base4` and raises `DFDLErrorKind::SchemaDefinition`: *"terminating delimiter does not have the same encoding as the content preceding it"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L875-L883)) strictly checks the suite suffix (`section06/namespaces/namespaces.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `terminating delimiter does not have the same encoding as the content preceding it` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`indexOutOfBounds_01` specifies `model="multi_base_09.dfdl.xsd" root="base4"`, the exact same root as **passing** companion test `multi_encoding_04` (which asserts a compile-time SDE). The comment and data (`A:one:A`) targeted a different root element; `root="base4"` was copy-pasted by mistake.

**Verdict:** Confirmed upstream test defect (`root="base4"` copy-pasted by mistake).
