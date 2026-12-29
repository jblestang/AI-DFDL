# `exactly_one_06` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_06` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11108-L11127) (lines 11108–11127) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4369-L4369) & [`exactly-one03`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4980-L5006) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L553-L561`](../../src/tdml/upstream_defects.rs#L553-L561) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `cannot have the dfdl:inputValueCalc property` |

## Upstream TDML Excerpt

### Schema definition (`XPathFunctions` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 4369–4369 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="exactly-one03"> lines 4980–5006 -->
    <xs:element name="exactly-one03">
      <xs:complexType>
        <xs:sequence dfdl:separator="|">
          <xs:element name="seq">
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="name" type="xs:string" dfdl:lengthKind="delimited" minOccurs="0" maxOccurs="5" dfdl:initiator="name:"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="choice">
            <xs:complexType>
              <xs:choice>
                <xs:element name="notEnough" type="xs:string" dfdl:inputValueCalc="{ 'not enough info' }">
                  <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:discriminator><![CDATA[{ fn:exactly-one(/ex:exactly-one03/ex:seq/ex:name) }]]></dfdl:discriminator>
                    </xs:appinfo>
                  </xs:annotation>
                </xs:element>
                <xs:element name="enough" type="xs:string" dfdl:inputValueCalc="{ 'enough' }"/> 
              </xs:choice>
            </xs:complexType>
          </xs:element>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 11108–11127)

```xml
  <tdml:parserTestCase name="exactly_one_06" root="exactly-one03"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">name:Larry,name:Smith|</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <exactly-one03>
          <seq>
            <name>Larry</name>
            <name>Smith</name>
          </seq>
          <choice>
            <enough>enough</enough>
          </choice>
        </exactly-one03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §15.1** explicitly forbids placing `dfdl:inputValueCalc` directly on an element branch of `<xs:choice>` (each choice branch must participate in representation selection).

| Component | Placement | Normative §15.1 Rule | Status |
| :--- | :--- | :--- | :--- |
| Branch `notEnough` inside `<xs:choice>` | `dfdl:inputValueCalc="..."` directly on branch | Prohibited on direct choice branch | **SDE** |

## 2. What Our Implementation Does Today

The group compiler ([`crates/dfdl-schema/src/compiler/groups.rs`](../../../dfdl-schema/src/compiler/groups.rs#L1098-L1106)) rejects this schema immediately.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Choice validation | Scans direct branches of `exactly-one03` | Detects `dfdl:inputValueCalc` on `notEnough` |
| 2 | SDE emission | Raises `DFDLErrorKind::SchemaDefinition` | `Branch of choice 'notEnough' cannot have the dfdl:inputValueCalc property (DFDL §15.1)` |

The TDML runner ([`upstream_defects.rs:L553-L561`](../../src/tdml/upstream_defects.rs#L553-L561)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `cannot have the dfdl:inputValueCalc property` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `root` | Expected Outcome | Validity |
| :--- | :--- | :--- | :--- |
| [`choice_with_inputvaluecalc`](../../tests/daffodil/section15/choice_groups/choice.tdml#L1554-L1564) | `ch1` | **SDE** | PASS (normative §15.1) |
| `exactly_one_06` | `exactly-one03` | Infoset / non-SDE error | **Invalid schema per §15.1** |

**Minimal fix upstream:** wrap the IVC element inside an inner `<xs:sequence>` branch or expect the §15.1 SDE.

**Verdict:** Confirmed upstream test defect (invalid schema per DFDL §15.1).
