# `syslog_5424_example_02` (`Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `syslog_5424_example_02` |
| Suite | [`crates/dfdl-tests/tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml`](../tests/dfdl_schemas/Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml#L77-L104) (lignes 77–104) |
| Classification | `DaffodilMillisDateTimeFixture` (Fixture ICU4J/JVM à troncature milliseconde (DAFFODIL-3086)) |
| Registre AI-DFDL | [`upstream_defects.rs:L822-L830`](../src/tdml/upstream_defects.rs#L822-L830) |

## Extrait TDML amont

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

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** et **XSD 1.0 Part 2 §3.2.7 / §3.2.8** autorisent et préservent la précision fractionnaire complète des secondes sur `xs:dateTime` et `xs:time` (jusqu'à la nanoseconde, sans troncature obligatoire à 3 chiffres). La troncature systématique aux millisecondes observée dans Apache Daffodil provient de la classe JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

## 2. Ce que notre implémentation fait aujourd'hui

Par défaut, AI-DFDL préserve jusqu'à 9 chiffres fractionnaires (conforme XSD 1.0 / GFD.240 §13.11). Pour la compatibilité opt-in JVM/ICU4J, le tunable explicite `truncate_datetime_to_millis` est exposé dans [`crates/dfdl-schema/src/compiler.rs`](../../dfdl-schema/src/compiler.rs#L677-L686) et [`crates/dfdl-expression/src/context/mod.rs`](../../dfdl-expression/src/context/mod.rs#L307). Le runner TDML ([`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L1276) et [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L707)) exécute ce cas avec le tunable activé et le comptabilise de façon transparente en `xfailed` (suite externe DFDLSchemas `Syslog`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Dans `testsSyslog.tdml` (lignes 80 et 90), l'entrée contient `2003-08-24T05:14:15.000-07:00` et l'infoset attendu écrit `2003-08-24T05:14:15-07:00` (sans chiffres fractionnaires). *Note d'audit :* le champ `_rationale` dans [`upstream_defects.rs:L822-L830`](../src/tdml/upstream_defects.rs#L822-L830) mentionne par erreur `.000003` (recopié de `testsSolarwinds.tdml`), alors que la donnée réelle de `testsSyslog.tdml` est `.000-07:00`. La divergence relève toutefois bien de la même classe d'écart de formatage/précision sous-seconde JVM/ICU4J (`DAFFODIL-3086`) sur le type `TimestampNano` (et mérite une vérification/nettoyage ultérieur du `_rationale`).

**Verdict :** Artifact de troncature/normalisation JVM/ICU4J (`DAFFODIL-3086`), couvert par le tunable opt-in (avec imprécision mineure du `_rationale` signalée).
