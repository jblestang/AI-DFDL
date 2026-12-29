# `unparseRuntimeCalendarLanguageOVCCacheCheck` (`section05/simple_types/RuntimeCalendarLanguage.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `unparseRuntimeCalendarLanguageOVCCacheCheck` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml`](../../tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml#L174-L190) (lines 174–190) |
| Schema | [`RuntimeCalendarLanguage.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml#L142-L142) & [`r`](../../tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml#L144-L165) |
| Classification | `UpstreamDelimiterEncodingMismatch` (Separator / element encoding mismatch in upstream fixture) |
| AI-DFDL Registry | [`upstream_defects.rs:L1084-L1092`](../../src/tdml/upstream_defects.rs#L1084-L1092) |

## Upstream TDML Excerpt

### Schema definition (`s3` in `RuntimeCalendarLanguage.tdml`)

```xml
<!-- <dfdl:format> lines 142–142 -->
    <dfdl:format ref="ex:GeneralFormat" calendarPatternKind="explicit"/>

<!-- <xs:element name="r"> lines 144–165 -->
     <xs:element name="r">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="lang" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
          <xs:element name="variant" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"
            dfdl:textPadKind="padChar" dfdl:textTrimKind="padChar" />
          <xs:element name="date" type="xs:date" dfdl:calendarPattern="EEEE MMMM yyyy" 
          dfdl:calendarLanguage="{ fn:concat(../lang, '-', ../variant) }" 
          dfdl:lengthKind="delimited" dfdl:encoding="utf-8" 
          dfdl:outputValueCalc="{ xs:date(../dateString) }"/>
          <xs:element name="lang2" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
          <xs:element name="variant2" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"
            dfdl:textPadKind="padChar" dfdl:textTrimKind="padChar" />
          <xs:element name="date2" type="xs:date" dfdl:calendarPattern="EEEE MMMM yyyy" 
          dfdl:calendarLanguage="{ fn:concat(../lang2, '-', ../variant2) }" 
          dfdl:lengthKind="delimited" dfdl:encoding="utf-8"/>
          <xs:element name="dateString" type="xs:string" dfdl:lengthKind="delimited"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>

  </tdml:defineSchema>
```

### Test case (lines 174–190)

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

**OGF GFD.240 (DFDL 1.0) §12.3.1** requires a sequence separator's encoding to match the encoding of delimited child elements.

| Component | `dfdl:encoding` | Delimiter / Role | Conflict |
| :--- | :--- | :--- | :--- |
| Sequence (`s3`) | `US-ASCII` *(inherited)* | `dfdl:separator=","` | ASCII separator |
| Child `date2` | **`utf-8`** | `lengthKind="delimited"` | **Mixed encoding (SDE per §12.3.1)** |

## 2. What Our Implementation Does Today

Normally rejected in [`groups.rs:L2495-L2505`](../../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505); for this legacy unparser fixture, [`schema_resolver.rs:L1155`](../../src/tdml/schema_resolver.rs#L1155) disables only the delimiter-encoding check (`UpstreamDelimiterEncodingMismatch`) so the unparse cache test still executes end-to-end.

| Step | Mode | Result |
| :--- | :--- | :--- |
| 1 | Standard compilation | Would emit §12.3.1 SDE |
| 2 | Legacy TDML accommodation | Check suppressed solely for this fixture; unparse/round-trip passes |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Mixed Encodings | Expected Outcome | Status |
| :--- | :--- | :--- | :--- |
| [`multi_encoding_05`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L1239-L1251) | `US-ASCII` separator + `utf-8` child | **SDE** | PASS |
| `unparseRuntimeCalendarLanguageOVCCacheCheck` | `US-ASCII` separator + `utf-8` child | Unparse | **Contradicts `multi_encoding_05`** |

**Minimal fix upstream:** set `dfdl:encoding="utf-8"` on the enclosing sequence (matching `date2`).

**Verdict:** Non-conformant upstream schema per GFD.240 §12.3.1 (contradicts `multi_encoding_05`).
