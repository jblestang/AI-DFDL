# `exactly_one_06` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_06` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11108-L11127) (lines 11108–11127) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L553-L561`](../../src/tdml/upstream_defects.rs#L553-L561) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `cannot have the dfdl:inputValueCalc property` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §15.1** explicitly forbids placing `dfdl:inputValueCalc` directly on a branch element of an `<xs:choice>` (a choice branch must be able to parse or determine a representation in the data stream).

## 2. What Our Implementation Does Today

The group compiler ([`crates/dfdl-schema/src/compiler/groups.rs`](../../../dfdl-schema/src/compiler/groups.rs#L1098-L1106)) rejects any direct `<xs:choice>` branch carrying `dfdl:inputValueCalc` with `DFDLErrorKind::SchemaDefinition`: *"Branch of choice '…' cannot have the dfdl:inputValueCalc property (DFDL §15.1)"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L553-L561)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `cannot have the dfdl:inputValueCalc property` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`exactly_one_06` targets root `exactly-one03` in `Functions.tdml`, which places `dfdl:inputValueCalc` directly on choice branch `notEnough`. Passing official test `choice_with_inputvaluecalc` in `choice.tdml` explicitly verifies that this schema must raise an SDE.

**Verdict:** Confirmed upstream test defect (invalid schema per DFDL §15.1).
