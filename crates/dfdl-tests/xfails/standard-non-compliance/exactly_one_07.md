# `exactly_one_07` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_07` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11136-L11155) (lines 11136–11155) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L575-L583`](../../src/tdml/upstream_defects.rs#L575-L583) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `does not have a simple value` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="exactly_one_07" root="exactly-one04"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">first:Larry,last:Smith|</tdml:documentPart>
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

**OGF GFD.240 (DFDL 1.0) §23.2 / XPath 2.0** forbids extracting a scalar value (atomization inside a scalar `dfdl:inputValueCalc` via `fn:exactly-one(...)`) from a complex element that has no simple value.

## 2. What Our Implementation Does Today

During expression evaluation ([`crates/dfdl-expression/src/lib.rs`](../../../dfdl-expression/src/lib.rs#L1130-L1137) and [`crates/dfdl-expression/src/navigation/mod.rs`](../../../dfdl-expression/src/navigation/mod.rs#L755-L820)), AI-DFDL rejects the simple-value read on complex element `ex:seq` with `DFDLErrorKind::SchemaDefinition` (*"Complex element '…' does not have a simple value"*). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L575-L583)) strictly checks the suite suffix (`section23/dfdl_functions/Functions.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `does not have a simple value` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`exactly_one_07` targets `root="exactly-one04"` (whose IVC calls `fn:exactly-one` on complex element `ex:seq`), yet expects a copy-pasted `<tdml:infoset><ex:exactly-one03><seq><name>Larry</name>…</seq></ex:exactly-one03>` from another test: neither the root name (`exactly-one03` ≠ `exactly-one04`) nor the child names (`first`/`last`) match the schema.

**Verdict:** Confirmed upstream test defect (copy-pasted TDML fixture and invalid IVC).
