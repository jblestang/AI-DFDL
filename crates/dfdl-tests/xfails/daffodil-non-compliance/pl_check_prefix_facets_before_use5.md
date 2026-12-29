# `pl_check_prefix_facets_before_use5` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_check_prefix_facets_before_use5` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L3038-L3051) (lines 3038–3051) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L909-L917`](../../src/tdml/upstream_defects.rs#L909-L917) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="pl_check_prefix_facets_before_use5"
      root="field4"
      model="PrefixFacetsCheck">
    <tdml:document>
      <tdml:documentPart type="text">0</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Runtime Schema Definition Error</tdml:error>
      <tdml:error>Prefixed length result</tdml:error>
      <tdml:error>after dfdl:prefixIncludesPrefixLength adjustment</tdml:error>
      <tdml:error>non-negative</tdml:error>
      <tdml:error>-1</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.4, Table 20**: when a runtime prefix length becomes negative after subtracting the prefix width (`dfdl:prefixIncludesPrefixLength="yes"`), it is a ***Processing Error*** (**not** a *Runtime Schema Definition Error*), allowing enclosing *Points of Uncertainty* to backtrack.

## 2. What Our Implementation Does Today

In [`crates/dfdl-parser/src/element/checks/prefix.rs`](../../../dfdl-parser/src/element/checks/prefix.rs#L1115-L1118), AI-DFDL returns `DFDLErrorKind::Parse`: *"Prefixed length result (0) after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L909-L917)) strictly checks the suite suffix (`section12/lengthKind/PrefixedTests.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The input byte `0` minus prefix length `1` yields `-1`. The upstream test asserts Apache Daffodil's implementation-specific *"Runtime Schema Definition Error"* instead of the *Processing Error* mandated by GFD.240 §12.3.4 Table 20.

**Verdict:** Apache Daffodil non-compliance (expects RSDE instead of GFD.240 §12.3.4 Table 20 Processing Error).
