# `bitOrderTypeByte` (`section05/simple_types/BitOrder.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `bitOrderTypeByte` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/BitOrder.tdml`](../../tests/daffodil/section05/simple_types/BitOrder.tdml#L537-L553) (lines 537–553) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L420-L428`](../../src/tdml/upstream_defects.rs#L420-L428) |
| XML Override (verified) | `<noBitOrder><A>6</A><B>6</B><C>40</C><D>2</D></noBitOrder>` |

## Upstream TDML Excerpt

```xml
 <tdml:parserTestCase name="bitOrderTypeByte"
    root="noBitOrder" model="s6" description="Tests specifying the bitOrder on the document when the type is 'byte'.">
    <document xmlns="http://www.ibm.com/xmlns/dfdl/testData" bitOrder="LSBFirst">
      <documentPart type="byte" >C6 A2</documentPart>
    </document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns="http://example.com">
        <noBitOrder>
          <A>6</A>
          <B>24</B>
          <C>34</C>
          <D>2</D>
        </noBitOrder>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §11.1 / §12.1** and the **Apache Daffodil TDML** specification: `@bitOrder` on `<tdml:document>` governs only how `<tdml:documentPart type="bits">` entries are assembled into the test input stream. It **never** overrides the schema's `dfdl:bitOrder` property used during parsing.

## 2. What Our Implementation Does Today

Schema `s6` (`noBitOrder`) inherits `dfdl:bitOrder="mostSignificantBitFirst"` from `GeneralFormat`. AI-DFDL parses the stream in MSBF and verifies the corrected infoset `<noBitOrder><A>6</A><B>6</B><C>40</C><D>2</D></noBitOrder>` plus full round-trip via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test erroneously assumes that document-level TDML `@bitOrder` propagates into the schema (`DFDL-1001`), producing `LSBFirst`-decoded values that contradict the declared MSBF schema.

**Verdict:** Stale upstream expected infoset (`DFDL-1001`).
