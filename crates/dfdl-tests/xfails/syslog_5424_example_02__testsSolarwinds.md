# `syslog_5424_example_02` (`Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `syslog_5424_example_02` |
| Suite | [`crates/dfdl-tests/tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml`](../tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml#L84-L122) (lignes 84–122) |
| Classification | `DaffodilMillisDateTimeFixture` (Fixture ICU4J/JVM à troncature milliseconde (DAFFODIL-3086)) |
| Registre AI-DFDL | [`upstream_defects.rs:L813-L821`](../src/tdml/upstream_defects.rs#L813-L821) |

## Extrait TDML amont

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

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** et **XSD 1.0 Part 2 §3.2.7 / §3.2.8** autorisent et préservent la précision fractionnaire complète des secondes sur `xs:dateTime` et `xs:time` (jusqu'à la nanoseconde, sans troncature obligatoire à 3 chiffres). La troncature systématique aux millisecondes observée dans Apache Daffodil provient de la classe JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

## 2. Ce que notre implémentation fait aujourd'hui

Par défaut, AI-DFDL préserve jusqu'à 9 chiffres fractionnaires (conforme XSD 1.0 / GFD.240 §13.11). Pour la compatibilité opt-in JVM/ICU4J, le tunable explicite `truncate_datetime_to_millis` est exposé dans [`crates/dfdl-schema/src/compiler.rs`](../../dfdl-schema/src/compiler.rs#L677-L686) et [`crates/dfdl-expression/src/context/mod.rs`](../../dfdl-expression/src/context/mod.rs#L307). Le runner TDML ([`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L1276) et [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L707)) exécute ce cas avec le tunable activé et le comptabilise de façon transparente en `xfailed` (suite externe DFDLSchemas `Syslog`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Raison enregistrée : Upstream Syslog-Solarwinds twoPass fixture uses '.SSS' pattern expecting DAFFODIL-3086 millisecond truncation of '.000003'. L'attente XML du test suppose la perte silencieuse des chiffres sous-milliseconde propre à ICU4J/`DAFFODIL-3086`, et non une règle normative DFDL 1.0.

**Verdict :** Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in.
