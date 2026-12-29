# `pl_check_prefix_facets_before_use5` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_check_prefix_facets_before_use5` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L3038-L3051) (lines 3038–3051) |
| Schema | [`PrefixedTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2952-L2954) & [`field4`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2977-L2978) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L909-L917`](../../src/tdml/upstream_defects.rs#L909-L917) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` |

## Upstream TDML Excerpt

### Schema definition (`PrefixFacetsCheck` in `PrefixedTests.tdml`)

```xml
<!-- <dfdl:format> lines 2952–2954 -->
    <dfdl:format ref="GeneralFormat"
                 lengthKind="explicit"
                 lengthUnits="bytes" />

<!-- <xs:element name="field4"> lines 2977–2978 -->
    <xs:element name="field4" type="xs:string"
        dfdl:lengthKind="prefixed" dfdl:prefixLengthType="prefix3" dfdl:prefixIncludesPrefixLength="yes"/>
```

### Test case (lines 3038–3051)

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

**OGF GFD.240 (DFDL 1.0) §12.3.4, Table 20** (*Error conditions for `dfdl:lengthKind="prefixed"`*): when a **runtime** prefix length decoded from input data becomes negative after subtracting the prefix width (`dfdl:prefixIncludesPrefixLength="yes"`), it is a ***Processing Error*** — **not** a *Runtime Schema Definition Error* — so enclosing Points of Uncertainty can backtrack.

| Component | Value | Calculation | Result |
| :--- | :--- | :--- | :--- |
| Input text prefix | `"0"` (1 byte) | Decoded unsigned integer | `0` |
| Prefix width (`prefixIncludesPrefixLength="yes"`) | `1` byte | Subtract from decoded prefix | `0 - 1 = -1` |
| Negative content length check | `-1 < 0` | GFD.240 §12.3.4 Table 20 | **`Processing Error` (`Parse`)** |

## 2. What Our Implementation Does Today

In [`crates/dfdl-parser/src/element/checks/prefix.rs`](../../../dfdl-parser/src/element/checks/prefix.rs#L1115-L1118), AI-DFDL computes `len - prefix_len` using signed arithmetic and emits `DFDLErrorKind::Parse`.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Read 1-byte text prefix `"0"` | `len = 0` |
| 2 | Adjust for `prefixIncludesPrefixLength="yes"` | `diff = 0 - 1 = -1` |
| 3 | Reject negative length | `DFDLErrorKind::Parse`: `Prefixed length result (0) after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` |

The TDML runner ([`upstream_defects.rs:L909-L917`](../../src/tdml/upstream_defects.rs#L909-L917)) strictly checks suite suffix `section12/lengthKind/PrefixedTests.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | GFD.240 §12.3.4 Table 20 / AI-DFDL |
| :--- | :--- | :--- |
| Message body | `Prefixed length result … after dfdl:prefixIncludesPrefixLength adjustment … non-negative … -1` | Identical |
| Error class | `Runtime Schema Definition Error` *(non-backtrackable)* | **`Parse` (Processing Error, backtrackable)** |

The diagnostic text matches; only Apache Daffodil's error classification diverges from Table 20.

**Verdict:** Apache Daffodil non-compliance (expects RSDE instead of GFD.240 §12.3.4 Table 20 Processing Error).
