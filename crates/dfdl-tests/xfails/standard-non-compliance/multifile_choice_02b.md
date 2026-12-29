# `multifile_choice_02b` (`section06/namespaces/namespaces.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `multifile_choice_02b` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L352-L359) (lines 352–359) |
| Schema | [`multi_base_01.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/section06/namespaces/multi_base_01.dfdl.xsd#L27-L29) & [`choice01`](../../tests/daffodil/section06/namespaces/multi_base_01.dfdl.xsd#L36-L45) |
| Classification | `EmptyExpectedInfoset` (Empty expected infoset (`<tdml:dfdlInfoset/>`)) |
| AI-DFDL Registry | [`upstream_defects.rs:L609-L617`](../../src/tdml/upstream_defects.rs#L609-L617) |

## Upstream TDML Excerpt

### Schema definition (`multi_base_01.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 27–29 -->
      <dfdl:format ref="bs:GeneralFormat" separator="" initiator="" terminator="" leadingSkip='0' textTrimKind="none" initiatedContent="no"
        ignoreCase="no" representation="text" textNumberRep="standard" lengthKind="delimited" encoding="ASCII"
        alignment="implicit" alignmentUnits="bytes" trailingSkip="0"/>

<!-- <xs:element name="choice01"> lines 36–45 -->
  <xs:element name="choice01"> 
    <xs:complexType> 
      <xs:choice>
         <xs:element name="local" type="xs:int" dfdl:initiator="local01:" dfdl:lengthKind="delimited"/> 
         <xs:element ref="a01:remote01"/> 
         <xs:element ref="b01:remote02"/> 
         <xs:element ref="a01:remote03"/> 
      </xs:choice>
    </xs:complexType> 
  </xs:element>
```

### Test case (lines 352–359)

```xml
  <tdml:parserTestCase name="multifile_choice_02b"
    root="choice01" model="multi_base_01.dfdl.xsd" description="import a schema - DFDL-6-007R">
    <tdml:document><![CDATA[remote01:123]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

A `<tdml:infoset>` assertion must contain the expected root element; an empty `<tdml:dfdlInfoset></tdml:dfdlInfoset>` container would make equality checks vacuous.

| Field | Input | Parsed Output | Upstream `<tdml:dfdlInfoset>` |
| :--- | :--- | :--- | :--- |
| `choice01` | `remote01:123` | `<choice01><remote01>123</remote01></choice01>` | ***(empty)*** |

## 2. What Our Implementation Does Today

AI-DFDL parses `remote01:123` cleanly; [`roundtrip.rs:L721`](../../src/tdml/roundtrip.rs#L721) refuses to treat an empty expected infoset as a silent pass.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse `remote01:123` | `<choice01><remote01>123</remote01></choice01>` |
| 2 | Check expected infoset emptiness | Empty — recorded as `xfailed` (`EmptyExpectedInfoset`) |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream `namespaces.tdml:352` | Requirement |
| :--- | :--- | :--- |
| `<tdml:dfdlInfoset>` | Empty (`0` elements) | Must specify `<choice01><remote01>123</remote01></choice01>` |

**Verdict:** Incomplete upstream TDML fixture (empty expected infoset).
