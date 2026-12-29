# `syslog_5424_example_02` (`Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `syslog_5424_example_02` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`](../../tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml#L77-L104) (lines 77–104) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L822-L830`](../../src/tdml/upstream_defects.rs#L822-L830) |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** allow and preserve full fractional-second precision on `xs:dateTime` and `xs:time` (up to nanoseconds, with no mandatory truncation to 3 digits). Systematic truncation to milliseconds in Apache Daffodil comes from the JVM/ICU4J `XMLGregorianCalendar` class (**`DAFFODIL-3086`**).

## 2. What Our Implementation Does Today

By default, AI-DFDL preserves up to 9 fractional digits (XSD 1.0 / GFD.240 §13.11 compliant). For opt-in JVM/ICU4J compatibility, the explicit `truncate_datetime_to_millis` tunable is exposed in [`crates/dfdl-schema/src/compiler.rs`](../../../dfdl-schema/src/compiler.rs#L677-L686) and [`crates/dfdl-expression/src/context/mod.rs`](../../../dfdl-expression/src/context/mod.rs#L307). The TDML runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L1276) and [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L707)) executes this case with the tunable enabled and transparently accounts for it as `xfailed` (external DFDLSchemas `Syslog` suite).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

In `testsSyslog.tdml` (lines 80 and 90), the input contains `2003-08-24T05:14:15.000-07:00` and the expected infoset writes `2003-08-24T05:14:15-07:00` (with no fractional digits). *Audit note:* the `_rationale` field in [`upstream_defects.rs:L822-L830`](../../src/tdml/upstream_defects.rs#L822-L830) erroneously mentions `.000003` (copied from `testsSolarwinds.tdml`), whereas the actual input in `testsSyslog.tdml` is `.000-07:00`. The discrepancy still falls under the same JVM/ICU4J sub-second formatting/precision class (`DAFFODIL-3086`) on `TimestampNano` (and warrants cleaning up that `_rationale` comment later).

**Verdict:** Apache Daffodil JVM/ICU4J precision artifact (`DAFFODIL-3086`), gated by opt-in tunable (minor `_rationale` inaccuracy noted).
