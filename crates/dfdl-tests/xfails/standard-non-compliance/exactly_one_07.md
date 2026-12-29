# `exactly_one_07` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_07` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11136-L11155) (lines 11136–11155) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4369-L4369) & [`exactly-one04`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L5008-L5022) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L575-L583`](../../src/tdml/upstream_defects.rs#L575-L583) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `does not have a simple value` |

## Upstream TDML Excerpt

### Schema definition (`XPathFunctions` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 4369–4369 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="exactly-one04"> lines 5008–5022 -->
    <xs:element name="exactly-one04">
      <xs:complexType>
        <xs:sequence dfdl:separator="|">
          <xs:element name="seq">
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="first" type="xs:string" dfdl:lengthKind="delimited" minOccurs="0" maxOccurs="1" dfdl:initiator="first:"/>
                <xs:element name="last" type="xs:string" dfdl:lengthKind="delimited" minOccurs="0" maxOccurs="1" dfdl:initiator="last:"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="exacOne" type="xs:boolean" dfdl:inputValueCalc="{ fn:exactly-one(/ex:exactly-one04/ex:seq) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 11136–11155)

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

**OGF GFD.240 (DFDL 1.0) §23.2 / XPath 2.0** prohibits atomizing a complex element (no simple value) inside a scalar `dfdl:inputValueCalc` expression such as `fn:exactly-one(../ex:seq)`.

| Component | Declared in Schema | Expected in TDML | Issue |
| :--- | :--- | :--- | :--- |
| Root element | `exactly-one04` | `<ex:exactly-one03>` | **Wrong root name** |
| Argument to `fn:exactly-one` | Complex `ex:seq` (`first`/`last`) | `<seq><name>Larry</name>…</seq>` | **No simple value + wrong child names** |

## 2. What Our Implementation Does Today

AI-DFDL rejects reading a simple value from complex element `ex:seq` ([`dfdl-expression/src/lib.rs:L1130-L1137`](../../../dfdl-expression/src/lib.rs#L1130-L1137), [`navigation/mod.rs:L755-L820`](../../../dfdl-expression/src/navigation/mod.rs#L755-L820)).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Evaluate scalar IVC calling `fn:exactly-one` on complex `ex:seq` | Complex element has no simple value |
| 2 | Raise SDE | `DFDLErrorKind::SchemaDefinition`: `Complex element '…' does not have a simple value` |

The TDML runner ([`upstream_defects.rs:L575-L583`](../../src/tdml/upstream_defects.rs#L575-L583)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `does not have a simple value` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Declared (`root="exactly-one04"`) | Copy-Pasted `<tdml:infoset>` |
| :--- | :--- | :--- |
| Root name | `exactly-one04` | `exactly-one03` |
| Child elements | `first`, `last` | `name` |
| Normative outcome | **SDE** (complex element has no simple value) | Positive parse |

**Minimal fix upstream:** replace the copy-pasted `<tdml:infoset>` with `<tdml:errors>` expecting the simple-value SDE.

**Verdict:** Confirmed upstream test defect (copy-pasted TDML fixture and invalid IVC).
