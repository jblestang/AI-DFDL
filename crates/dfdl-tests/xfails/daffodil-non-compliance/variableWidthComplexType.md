# `variableWidthComplexType` (`section00/general/testUnparserGeneral.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `variableWidthComplexType` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/testUnparserGeneral.tdml`](../../tests/daffodil/section00/general/testUnparserGeneral.tdml#L250-L267) (lines 250–267) |
| Schema | [`testUnparserGeneral.tdml` (`dfdl:format`)](../../tests/daffodil/section00/general/testUnparserGeneral.tdml#L92-L92) & [`e2`](../../tests/daffodil/section00/general/testUnparserGeneral.tdml#L96-L102) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1287-L1295`](../../src/tdml/upstream_defects.rs#L1287-L1295) |

## Upstream TDML Excerpt

### Schema definition (`utf8Chars` in `testUnparserGeneral.tdml`)

```xml
<!-- <dfdl:format> lines 92–92 -->
    <dfdl:format ref="ex:GeneralFormat" encoding="utf-8"/>

<!-- <xs:element name="e2"> lines 96–102 -->
    <xs:element name="e2" dfdl:lengthUnits="characters" dfdl:lengthKind="explicit" dfdl:length="3">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="e" dfdl:lengthKind="delimited" type="xs:string"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 250–267)

```xml
  <tdml:unparserTestCase name="variableWidthComplexType" root="e2" model="utf8Chars">
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e2>
          <ex:e>&#xE001;&#xE002;&#xE003;</ex:e>
        </ex:e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>

    <tdml:errors>
      <tdml:error>Runtime Schema Definition Error</tdml:error>
      <tdml:error>Variable width character</tdml:error>
      <tdml:error>lengthKind 'explicit'</tdml:error>
      <tdml:error>lengthUnits 'characters'</tdml:error>
      <tdml:error>not supported</tdml:error>
      <tdml:error>complex types</tdml:error>
    </tdml:errors>
  </tdml:unparserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.3** permits `dfdl:lengthKind="explicit"` with `dfdl:lengthUnits="characters"` on a **complex** element in a variable-width encoding (UTF-8). Each PUA code point (`&#xE001;`, `&#xE002;`, `&#xE003;`) is **1 character** but **3 UTF-8 bytes** (`0xEE 0x80 0x81..0x83`), so 3 characters occupy **9 bytes** (72 bits).

| Code Point | UTF-8 Bytes | Char Count | Byte Count |
| :--- | :--- | ---: | ---: |
| `U+E001` | `EE 80 81` | 1 | 3 |
| `U+E002` | `EE 80 82` | 1 | 3 |
| `U+E003` | `EE 80 83` | 1 | 3 |
| **Total** | 9 bytes (72 bits) | **3 chars** | **9 bytes** |

## 2. What Our Implementation Does Today

AI-DFDL implements transactional scratch-buffer character counting for complex explicit variable-width lengths in [`crates/dfdl-unparser/src/element/complex.rs`](../../../dfdl-unparser/src/element/complex.rs#L60-L277).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Unparse body into scratch writer | Emits 9 UTF-8 bytes (`U+E001`, `U+E002`, `U+E003`) |
| 2 | Count decoded UTF-8 characters | Verifies `3 chars == explicit length 3` |
| 3 | Commit scratch output & re-parse | Losslessly round-trips to `<ex:e2><ex:e>&#xE001;&#xE002;&#xE003;</ex:e></ex:e2>` |

The TDML runner ([`upstream_defects.rs:L1287-L1295`](../../src/tdml/upstream_defects.rs#L1287-L1295)) strictly checks suite suffix `section00/general/testUnparserGeneral.tdml` and lossless round-trip verification so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.3 / AI-DFDL |
| :--- | :--- | :--- |
| Unparse result | RSDE: *"Variable width character lengthKind 'explicit' lengthUnits 'characters' not supported for complex types"* | Succeeds and round-trips losslessly |
| Preceding test | `parserTestCase` (`L240-L248`) already parses `&#xE001;&#xE002;&#xE003;` | Symmetric parse + unparse under GFD.240 §12.3.3 |

**Verdict:** Apache Daffodil NYI stub (AI-DFDL implements GFD.240 §12.3.3).
