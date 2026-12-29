# `syslog_5424_example_02` (`Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `syslog_5424_example_02` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`](../../tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml#L77-L104) (lines 77–104) |
| Schema | [`syslog.dfdl.xsd` (`dfdl:format`)](../../tests/dfdl_schemas/Syslog/src/main/resources/com/owlcyberdefense/syslog/xsd/syslog.dfdl.xsd#L49-L49) & [`Syslog`](../../tests/dfdl_schemas/Syslog/src/main/resources/com/owlcyberdefense/syslog/xsd/syslog.dfdl.xsd#L53-L65) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L822-L830`](../../src/tdml/upstream_defects.rs#L822-L830) |

## Upstream TDML Excerpt

### Schema definition (`com/owlcyberdefense/syslog/xsd/syslog.dfdl.xsd` in `syslog.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 49–49 -->
      <dfdl:format ref="sl:common" />

<!-- <xs:element name="Syslog"> lines 53–65 -->
  <xs:element name="Syslog">
    <xs:annotation>
      <xs:documentation>
        Defines a root element that supports all variants of syslog of messages.
      </xs:documentation>
    </xs:annotation>
    <xs:complexType>
      <xs:sequence>
        <xs:group ref="sl:PriorityValue" />
        <xs:group ref="sl:AllVariants" />
      </xs:sequence>
    </xs:complexType>
  </xs:element>
```

### Test case (lines 77–104)

```xml
  <tdml:parserTestCase name="syslog_5424_example_02" root="Syslog"
                       model="com/owlcyberdefense/syslog/xsd/syslog.dfdl.xsd" description="example from rfc-5424">
    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[<165>1 2003-08-24T05:14:15.000-07:00 192.0.2.1 myproc 8710 - - %% It's time to make the do-nuts.]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <sl:Syslog>
          <Facility>20</Facility>
          <Severity>5</Severity>
          <RFC5424>
            <Header>
              <Version>1</Version>
              <TimestampNano xsi:type="xs:dateTime">2003-08-24T05:14:15-07:00</TimestampNano>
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
        </sl:Syslog>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `Syslog` | `2003-08-24T05:14:15.000-07:00` | `.000` (3 trailing zeros) | `2003-08-24T05:14:15-07:00` (zeros stripped) | *Audit note:* `_rationale` in `upstream_defects.rs` erroneously copied `.000003` from `testsSolarwinds.tdml`; real input here is `.000-07:00` |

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
| Fractional digits | `2003-08-24T05:14:15-07:00` (zeros stripped) | `.000` (3 trailing zeros) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

**Audit follow-up:** clean up `_rationale` in [`upstream_defects.rs:L822-L830`](../../src/tdml/upstream_defects.rs#L822-L830) so it cites `.000-07:00` instead of `.000003`.

**Verdict:** Apache Daffodil JVM/ICU4J precision artifact (`DAFFODIL-3086`), gated by opt-in tunable (minor `_rationale` inaccuracy noted).
