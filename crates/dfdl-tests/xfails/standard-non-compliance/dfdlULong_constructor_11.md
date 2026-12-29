# `dfdlULong_constructor_11` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dfdlULong_constructor_11` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14626-L14636) (lines 14626–14636) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L864-L872`](../../src/tdml/upstream_defects.rs#L864-L872) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="dfdlULong_constructor_11" root="dfdlULong11" model="constructorSchema"
    description="Section 23 - Constructor Functions - dfdl:unsignedLong()  - DFDL-23-077R">

    <tdml:document>
      <tdml:documentPart type="text"></tdml:documentPart>
    </tdml:document>
    <tdml:errors>
    	<tdml:error>Schema Definition Error</tdml:error>
    	<tdml:error>Cannot convert to type unsignedLong: For input string: "FFFFFFG"</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / XSD 1.0 §3.3.21** (`xs:unsignedLong`): the invalid hexadecimal string `"FFFFFFFFFFFFFFFG"` (`G` is not a hex digit) must be rejected with a conversion error.

## 2. What Our Implementation Does Today

AI-DFDL raises `DFDLErrorKind::SchemaDefinition` quoting the complete, exact input string from the schema: *"Cannot convert to type unsignedLong: For input string: \"FFFFFFFFFFFFFFFG\""*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L864-L872)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`Functions.tdml:7149` literally passes `'xFFFFFFFFFFFFFFFG'` (15 `F`s + `G`), whereas `<tdml:error>` truncates the expected substring to `'FFFFFFG'` (missing 9 `F`s).

**Verdict:** Truncated upstream TDML expectation (actual schema input is `FFFFFFFFFFFFFFFG`).
