# `dfdlULong_constructor_11` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dfdlULong_constructor_11` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14626-L14636) (lines 14626–14636) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6876-L6876) & [`dfdlULong11`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L7149-L7149) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L864-L872`](../../src/tdml/upstream_defects.rs#L864-L872) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` |

## Upstream TDML Excerpt

### Schema definition (`constructorSchema` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 6876–6876 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="dfdlULong11"> lines 7149–7149 -->
    <xs:element name="dfdlULong11" type="xs:unsignedLong" dfdl:inputValueCalc="{ dfdl:unsignedLong('xFFFFFFFFFFFFFFFG') }"/> <!-- invalid -->
```

### Test case (lines 14626–14636)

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

**XPath 2.0 / XSD 1.0 §3.3.21** (`xs:unsignedLong`): hexadecimal string `"FFFFFFFFFFFFFFFG"` (15 `'F'` + invalid `'G'`) must be rejected with a conversion error.

| Source | Hex Literal | Length |
| :--- | :--- | ---: |
| Schema `Functions.tdml:7149` | `FFFFFFFFFFFFFFFG` | 16 chars (15 `F` + `G`) |
| Upstream `<tdml:error>` | `FFFFFFG` *(truncated!)* | 7 chars (9 `F`s dropped) |

## 2. What Our Implementation Does Today

AI-DFDL raises `DFDLErrorKind::SchemaDefinition` quoting the complete invalid literal.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Evaluate `xs:unsignedLong(0xFFFFFFFFFFFFFFFG)` | Fails base-16 parse on `'G'` |
| 2 | SDE emission | `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` |

The TDML runner ([`upstream_defects.rs:L864-L872`](../../src/tdml/upstream_defects.rs#L864-L872)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Expectation | Actual Schema String |
| :--- | :--- | :--- |
| Quoted invalid string | `"FFFFFFG"` | `"FFFFFFFFFFFFFFFG"` |

**Minimal fix upstream:** update `<tdml:error>` to include all 15 `F`s.

**Verdict:** Truncated upstream TDML expectation (actual schema input is `FFFFFFFFFFFFFFFG`).
