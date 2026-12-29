# `local_name_07` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `local_name_07` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12013-L12033) (lines 12013–12033) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4369-L4369) & [`local-name07`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L5376-L5396) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L564-L572`](../../src/tdml/upstream_defects.rs#L564-L572) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `hiddenGroupRef as its model group` |

## Upstream TDML Excerpt

### Schema definition (`XPathFunctions` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 4369–4369 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="local-name07"> lines 5376–5396 -->
    <xs:element name="local-name07">
      <xs:complexType>
        <xs:sequence dfdl:separator="^">
           <xs:element name="info">
              <xs:complexType>
                <xs:sequence dfdl:separator=",">
                  <xs:element name="name" type="xs:string" dfdl:lengthKind="delimited"/>
                  <xs:element name="data">
                    <xs:complexType>
                      <xs:sequence dfdl:hiddenGroupRef="ex:hiddenData"/>
                    </xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="provided1" type="xs:string" dfdl:inputValueCalc="{ fn:local-name(/ex:local-name07/ex:info/ex:data/ex:password) }"/>
            <xs:element name="provided2" type="xs:string" dfdl:inputValueCalc="{ fn:local-name(/ex:local-name07/ex:info/ex:data/ex:dob) }"/>
            <xs:element name="provided3" type="xs:string" dfdl:inputValueCalc="{ fn:local-name(/ex:local-name07/ex:info/ex:data/ex:ssn) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 12013–12033)

```xml
  <tdml:parserTestCase name="local_name_07" root="local-name07"
    model="XPathFunctions" description="Section 23 - Functions - fn:local-name - DFDL-23-125R">

    <tdml:document>
      <tdml:documentPart type="text">Dan,ssn:313-42-1999|dob:04/14/195|pw:Pa55w0rd</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <local-name07>
          <info>
            <name>Dan</name>
            <data/>
          </info>
          <provided1>password</provided1>
          <provided2>dob</provided2>
          <provided3>ssn</provided3>
        </local-name07>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §14.2** forbids an `<xs:complexType>` from declaring `<xs:sequence dfdl:hiddenGroupRef="…"/>` directly as its sole model group.

| Schema Pattern | GFD.240 §14.2 Validity | Required Outcome |
| :--- | :--- | :--- |
| `<xs:complexType><xs:sequence dfdl:hiddenGroupRef="ex:hiddenData"/></xs:complexType>` | **Invalid** | Compile-time SDE |

## 2. What Our Implementation Does Today

Complex-type lowering ([`complex_type.rs:L125-L132`](../../../dfdl-schema/src/compiler/lower/element/complex_type.rs#L125-L132)) rejects this declaration.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Complex-type lowering | Checks root model group of `local-name07` | Sees direct `sequence` with `hiddenGroupRef` |
| 2 | SDE emission | Raises `DFDLErrorKind::SchemaDefinition` | `A complex type cannot have a sequence with a hiddenGroupRef as its model group` |

The TDML runner ([`upstream_defects.rs:L564-L572`](../../src/tdml/upstream_defects.rs#L564-L572)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `hiddenGroupRef as its model group` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Suite | Expected Outcome | Status |
| :--- | :--- | :--- | :--- |
| [`ComplexTypeWithHiddenGroupRefSequence1`](../../tests/daffodil/section14/sequence_groups/HiddenSequences.tdml#L302-L311) | `HiddenSequences.tdml` | **SDE** | PASS |
| `local_name_07` | `Functions.tdml` | Positive parse | **Contradicts `HiddenSequences.tdml`** |

**Minimal fix upstream:** wrap `<xs:sequence dfdl:hiddenGroupRef="…"/>` inside an outer `<xs:sequence>`.

**Verdict:** Confirmed upstream test defect (contradicts `HiddenSequences.tdml`).
