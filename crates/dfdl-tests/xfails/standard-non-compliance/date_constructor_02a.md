# `date_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `date_constructor_02a` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12449-L12463) (lines 12449–12463) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6876-L6876) & [`date01`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L7014-L7021) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L442-L450`](../../src/tdml/upstream_defects.rs#L442-L450) |
| XML Override (verified) | `<date01><string>1991-03-04</string><date>1991-03-04</date></date01>` |

## Upstream TDML Excerpt

### Schema definition (`constructorSchema` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 6876–6876 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="date01"> lines 7014–7021 -->
    <xs:element name="date01">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="string" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element name="date" type="xs:date" dfdl:inputValueCalc="{ xs:date(../ex:string) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 12449–12463)

```xml
  <tdml:parserTestCase name="date_constructor_02a" root="date01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:date()  - DFDL-23-076R">

    <tdml:document>
      <tdml:documentPart type="text">1991-03-04</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <date01>
          <string>1991-03-04</string>
          <date>1991-03-04+00:00</date>
        </date01>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / XSD 1.0 §3.2.9**: `xs:date('1991-03-04')` on a zoneless lexical string returns a **zoneless** `xs:date` (`1991-03-04`), never `1991-03-04+00:00`.

| Input | Constructor | Normative Result | Upstream Expected |
| :--- | :--- | :--- | :--- |
| `'1991-03-04'` | `xs:date(...)` | `1991-03-04` | `1991-03-04+00:00` *(spurious)* |

## 2. What Our Implementation Does Today

AI-DFDL returns `<date>1991-03-04</date>` and verifies `override_expected_xml` in round-trip via [`roundtrip.rs:L547-L552`](../../src/tdml/roundtrip.rs#L547-L552).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse `'1991-03-04'` and apply `xs:date(...)` | `<date>1991-03-04</date>` |
| 2 | Verify `override_expected_xml` + round-trip | Exact match |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Schema / Root / Input | Expected `<date>` | Status |
| :--- | :--- | :--- | :--- |
| [`date_constructor_02`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L9123-L9137) | `constructorSchema` / `date01` / `1991-03-04` | `1991-03-04` | PASS |
| `date_constructor_02a` | **Identical** | `1991-03-04+00:00` | **Direct contradiction** |

**Verdict:** Confirmed upstream test defect (direct contradiction with `date_constructor_02`).
