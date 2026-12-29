# `syslog_5424_example_02` (`Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `syslog_5424_example_02` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml`](../../tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml#L84-L122) (lines 84–122) |
| Schema | [`syslog-solarwinds.dfdl.xsd` (`dfdl:format`)](../../tests/dfdl_schemas/Syslog/src/main/resources/com/owlcyberdefense/syslog/xsd/syslog-solarwinds.dfdl.xsd#L46-L46) & [`SolarwindsSyslog`](../../tests/dfdl_schemas/Syslog/src/main/resources/com/owlcyberdefense/syslog/xsd/syslog-solarwinds.dfdl.xsd#L50-L66) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L813-L821`](../../src/tdml/upstream_defects.rs#L813-L821) |

## Upstream TDML Excerpt

### Schema definition (`com/owlcyberdefense/syslog/xsd/syslog-solarwinds.dfdl.xsd` in `syslog-solarwinds.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 46–46 -->
      <dfdl:format ref="sl:common" />

<!-- <xs:element name="SolarwindsSyslog"> lines 50–66 -->
  <xs:element name="SolarwindsSyslog">
    <xs:annotation>
      <xs:documentation>
        Defines a root element that supports all variants of syslog of messages
        sent from a Solarwinds log forwarder. This is the same as the Sylog root
        element, but has an additional "OriginalAddress" between the Pival field
        and the syslog message.
      </xs:documentation>
    </xs:annotation>
    <xs:complexType>
      <xs:sequence>
        <xs:group ref="sl:PriorityValue" />
        <xs:group ref="sl:OriginalAddress" />
        <xs:group ref="sl:AllVariants" />
      </xs:sequence>
    </xs:complexType>
  </xs:element>
```

### Test case (lines 84–122)

```xml
  <tdml:parserTestCase name="syslog_5424_example_02" root="SolarwindsSyslog"
    model="com/owlcyberdefense/syslog/xsd/syslog-solarwinds.dfdl.xsd" description="example from rfc-5424"
    roundTrip="twoPass">
    <!--
    twoPass because data contains 14:15.000003, but ICU library precision drops the final 3 digit
    so that the unparsed data is 14:15.000000
    -->
    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[<165>Original Address=192.168.1.1 1 2003-08-24T05:14:15.000003-07:00 192.0.2.1 myproc 8710 - - %% It's time to make the do-nuts.]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <sl:SolarwindsSyslog>
          <Facility>20</Facility>
          <Severity>5</Severity>
          <OriginalAddress>
            <Octet>192</Octet>
            <Octet>168</Octet>
            <Octet>1</Octet>
            <Octet>1</Octet>
          </OriginalAddress>
          <RFC5424>
            <Header>
              <Version>1</Version>
              <TimestampNano xsi:type="xs:dateTime">2003-08-24T05:14:15.000003-07:00</TimestampNano>
              <Hostname>192.0.2.1</Hostname>
              <AppName>myproc</AppName>
              <ProcID>8710</ProcID>
              <MsgID xsi:nil="true" />
            </Header>
            <NoStructuredData>-</NoStructuredData>
            <Message>
              <Any>%% It's time to make the do-nuts.</Any>
            </Message>
          </RFC5424>
        </sl:SolarwindsSyslog>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `SolarwindsSyslog` | `2003-08-24T05:14:15.000003-07:00` | `.000003` (6 digits) | `.000000` on unparse | TDML comment explicitly notes ICU drops final 3 digits (`DAFFODIL-3086`) |

## 2. What Our Implementation Does Today

AI-DFDL preserves up to 9 fractional digits by default and exposes the opt-in `truncate_datetime_to_millis` tunable ([`compiler.rs:L677-L686`](../../../dfdl-schema/src/compiler.rs#L677-L686), [`context/mod.rs:L307`](../../../dfdl-expression/src/context/mod.rs#L307)).

| Step | Runner Mode | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Default engine | Preserves full sub-millisecond digits (up to 9) | Normative XSD 1.0 / GFD.240 §13.11 behavior |
| 2 | TDML runner | Enables `truncate_datetime_to_millis = true` ([`runner.rs:L1276`](../../src/tdml/runner.rs#L1276), [`roundtrip.rs:L707`](../../src/tdml/roundtrip.rs#L707)) | Matches upstream expectation under explicit compat tunable |
| 3 | Accounting | Records `CaseOutcome::Xfailed` | Transparently tracked (not hidden in `passed`) |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil / ICU4J | Normative XSD 1.0 / AI-DFDL Default |
| :--- | :--- | :--- |
| Fractional digits | `.000000` on unparse | `.000003` (6 digits) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

Users needing exact Apache Daffodil/ICU4J truncation can opt into `with_truncate_datetime_to_millis(true)`.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.
