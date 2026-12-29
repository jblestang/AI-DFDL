# `local_name_07` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `local_name_07` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12013-L12033) (lines 12013–12033) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L564-L572`](../../src/tdml/upstream_defects.rs#L564-L572) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `hiddenGroupRef as its model group` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §14.2** prohibits an `<xs:complexType>` from using `<xs:sequence dfdl:hiddenGroupRef="…"/>` directly as its sole model group (a hidden group reference must appear as a member inside an enclosing sequence).

## 2. What Our Implementation Does Today

Complex-type lowering ([`crates/dfdl-schema/src/compiler/lower/element/complex_type.rs`](../../../dfdl-schema/src/compiler/lower/element/complex_type.rs#L125-L132)) rejects this pattern with `DFDLErrorKind::SchemaDefinition`: *"A complex type cannot have a sequence with a hiddenGroupRef as its model group"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L564-L572)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `hiddenGroupRef as its model group` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Element `local-name07` in `Functions.tdml` declares `<xs:complexType><xs:sequence dfdl:hiddenGroupRef="ex:hiddenData"/></xs:complexType>`. Passing official test `ComplexTypeWithHiddenGroupRefSequence1` in `HiddenSequences.tdml` requires this exact SDE.

**Verdict:** Confirmed upstream test defect (contradicts `HiddenSequences.tdml`).
