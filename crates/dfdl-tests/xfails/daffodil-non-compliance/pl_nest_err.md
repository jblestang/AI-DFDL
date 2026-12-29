# `pl_nest_err` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_nest_err` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2140-L2162) (lines 2140–2162) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1255-L1263`](../../src/tdml/upstream_defects.rs#L1255-L1263) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="pl_nest_err"
    root="pl_nest"
    model="lengthKindPrefixed-sde.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="text"></tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
<!--
      <tdml:error>dfdl:prefixLengthType</tdml:error>
      <tdml:error>Nesting level</tdml:error>
      <tdml:error>prefixLengthNest1</tdml:error>
      <tdml:error>prefixLengthNest2</tdml:error>
      <tdml:error>prefixLengthNest3</tdml:error>

      The above errors should be correct due to excessive nesting
      when support for nested suspensions is implemented,
-->
      <tdml:error>Nested</tdml:error>
      <tdml:error>dfdl:lengthKind="prefixed"</tdml:error>
      <tdml:error>not supported</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** allows nested prefixed lengths; absent a low depth cap (depth 3), an empty input `''` for a 16-bit binary prefix is a *Processing Error* (EOF / insufficient data).

## 2. What Our Implementation Does Today

AI-DFDL compiles the depth-3 prefix chain (safety limit is 8, [`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880)), and raises `DFDLErrorKind::Parse` at parse time: *"Insufficient bits in data. Needed 16 bit(s) but found only 0 available"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1255-L1263)) strictly checks the suite suffix (`section12/lengthKind/PrefixedTests.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`PrefixedTests.tdml:2140` provides empty input `''` expecting Apache Daffodil's *NYI* error (*"Nested dfdl:lengthKind=\"prefixed\" not supported"*). Because AI-DFDL supports bounded nesting (≤ 8), the EOF parse error is the normative outcome.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL returns normative EOF Parse Error).
