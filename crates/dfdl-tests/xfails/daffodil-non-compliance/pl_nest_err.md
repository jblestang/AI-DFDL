# `pl_nest_err` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_nest_err` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2140-L2162) (lines 2140–2162) |
| Schema | [`PrefixedTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L438-L439) & [`pl_nest`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L535-L536) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1255-L1263`](../../src/tdml/upstream_defects.rs#L1255-L1263) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` |

## Upstream TDML Excerpt

### Schema definition (`lengthKindPrefixed-sde.dfdl.xsd` in `PrefixedTests.tdml`)

```xml
<!-- <dfdl:format> lines 438–439 -->
    <dfdl:format ref="ex:GeneralFormat"
      prefixIncludesPrefixLength="no" />

<!-- <xs:element name="pl_nest"> lines 535–536 -->
    <xs:element name="pl_nest" type="xs:string" dfdl:lengthKind="prefixed"
      dfdl:prefixLengthType="ex:prefixLengthNest1" />
```

### Test case (lines 2140–2162)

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

**OGF GFD.240 (DFDL 1.0) §12.3.4** allows a `prefixLengthType` simple type to itself use `dfdl:lengthKind="prefixed"` (nested prefixes). When input data is empty (`""`) and the outer prefix requires 16 bits, reading the prefix fails with a ***Processing Error*** (EOF / insufficient bits).

| Component | Nesting Depth | Required Input | Supplied Input | Expected Behavior |
| :--- | ---: | :--- | :--- | :--- |
| Outer prefix chain | Depth 3 (limit = 8 in AI-DFDL) | 16-bit prefix | `0` bits (`""`) | `Parse Error`: insufficient bits (0 < 16) |

## 2. What Our Implementation Does Today

AI-DFDL supports nested prefix chains up to depth **8** with cycle detection ([`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Compilation | Validates depth-3 `prefixLengthType` chain (`3 ≤ 8`, no cycles) | Compiles cleanly |
| 2 | Parse | Attempts to read outer 16-bit prefix from empty input (`0` bits) | Fails with `DFDLErrorKind::Parse`: `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` |

The TDML runner ([`upstream_defects.rs:L1255-L1263`](../../src/tdml/upstream_defects.rs#L1255-L1263)) strictly checks suite suffix `section12/lengthKind/PrefixedTests.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.4 / AI-DFDL |
| :--- | :--- | :--- |
| Compile | NYI SDE: *"Nested dfdl:lengthKind='prefixed' not supported"* | Compiles cleanly (depth 3 ≤ cap 8) |
| Runtime on `""` | Never reached | `Parse Error` (needed 16 bits, found 0) |

Note: the upstream TDML comment explicitly admits the test only checks NYI until nested prefix suspensions are implemented.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL returns normative EOF Parse Error).
