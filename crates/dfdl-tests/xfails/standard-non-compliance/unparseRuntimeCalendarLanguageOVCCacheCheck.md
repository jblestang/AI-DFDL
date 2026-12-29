# `unparseRuntimeCalendarLanguageOVCCacheCheck` (`section05/simple_types/RuntimeCalendarLanguage.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `unparseRuntimeCalendarLanguageOVCCacheCheck` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml`](../../tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml#L174-L190) (lines 174–190) |
| Classification | `UpstreamDelimiterEncodingMismatch` (Separator / element encoding mismatch in upstream fixture) |
| AI-DFDL Registry | [`upstream_defects.rs:L1084-L1092`](../../src/tdml/upstream_defects.rs#L1084-L1092) |

## Upstream TDML Excerpt

```xml
  <tdml:unparserTestCase name="unparseRuntimeCalendarLanguageOVCCacheCheck" root="r" model="s3" description="Section 13 Simple Types - calendarLanguage - DFDL-13-145R">

    <tdml:document><![CDATA[de,1996,Freitag März 2013,en,us  ,Friday March 2013,2013-03-01]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <tns:r>
          <lang>de</lang>
          <variant>1996</variant>
          <date>2013-03-01</date>
          <lang2>en</lang2>
          <variant2>us</variant2>
          <date2>2013-03-01</date2>
          <dateString>2013-03-01</dateString>
        </tns:r>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:unparserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** requires a sequence separator's encoding to match the encoding of its delimited child elements (asserted as an SDE by official test `namespaces.tdml::multi_encoding_05`).

## 2. What Our Implementation Does Today

AI-DFDL normally rejects this mixed encoding in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505). To keep executing this unparser test end-to-end, [`crates/dfdl-tests/src/tdml/schema_resolver.rs`](../../src/tdml/schema_resolver.rs#L1155) disables the delimiter-encoding SDE check only for this fixture.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Schema `s3` inherits `encoding="US-ASCII"` on `<xs:sequence dfdl:separator=",">` from `DFDLGeneralFormatBase`, while declaring `encoding="utf-8"` on delimited child `date2`.

**Verdict:** Non-conformant upstream schema per GFD.240 §12.3.1 (contradicts `multi_encoding_05`).
