# `nonNeg_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `nonNeg_constructor_02a` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14689-L14701) (lines 14689–14701) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6876-L6876) & [`nonNeg01`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L7283-L7291) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L486-L494`](../../src/tdml/upstream_defects.rs#L486-L494) |
| XML Override (verified) | `<nonNeg01><string>-50</string><string2>60</string2><nonNeg>10</nonNeg></nonNeg01>` |

## Upstream TDML Excerpt

### Schema definition (`constructorSchema` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 6876–6876 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="nonNeg01"> lines 7283–7291 -->
    <xs:element name="nonNeg01">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="string" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element name="string2" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element name="nonNeg" type="xs:integer" dfdl:inputValueCalc="{ xs:nonNegativeInteger(xs:string(xs:int(../ex:string) + xs:int(../ex:string2))) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 14689–14701)

```xml
  <tdml:parserTestCase name="nonNeg_constructor_02a" root="nonNeg01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:nonNegativeInteger()  - DFDL-23-083R">

    <tdml:document>
      <tdml:documentPart type="text">-50,60</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>-50</tdml:error>
      <tdml:error>convert</tdml:error>
      <tdml:error>nonNegativeInteger</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / XSD 1.0 §3.3.20** (`xs:nonNegativeInteger`): any integer `>= 0` is valid. `xs:int('-50') + xs:int('60') = 10 >= 0`.

| Input | Expression | Value | Valid `xs:nonNegativeInteger`? |
| :--- | :--- | ---: | :--- |
| `'-50,60'` | `xs:nonNegativeInteger(xs:string(xs:int('-50') + xs:int('60')))` | `10` | **Yes** (`10 >= 0`) |

## 2. What Our Implementation Does Today

AI-DFDL parses `'-50,60'` to `<nonNeg>10</nonNeg>` and verifies `override_expected_xml` via `find_upstream_positive_override` ([`upstream_defects.rs:L486-L494`](../../src/tdml/upstream_defects.rs#L486-L494)).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse `-50` and `60` | `string=-50`, `string2=60` |
| 2 | Sum and construct `xs:nonNegativeInteger` | `<nonNeg>10</nonNeg>` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Schema / Root / Input | Expected Outcome | Status |
| :--- | :--- | :--- | :--- |
| [`nonNeg_constructor_02`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L9368-L9383) | `constructorSchema` / `nonNeg01` / `-50,60` | `<nonNeg>10</nonNeg>` | PASS |
| `nonNeg_constructor_02a` | **Identical** | `Parse Error` | **Direct contradiction** |

**Verdict:** Confirmed upstream test defect (direct contradiction with `nonNeg_constructor_02`).
