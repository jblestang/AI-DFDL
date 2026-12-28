# `datetimemicroseconds_02` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `datetimemicroseconds_02` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14790-L14801) (lignes 14790–14801) |
| Classification | `DaffodilMillisDateTimeFixture` (Fixture ICU4J/JVM à troncature milliseconde (DAFFODIL-3086)) |
| Registre AI-DFDL | [`upstream_defects.rs:L768-L776`](../src/tdml/upstream_defects.rs#L768-L776) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="datetimemicroseconds_02" root="timestampNano"
                       model="MicrosecondsDateTime"
                       description="Microsecond dateTime round-trips under twoPass;
                       runner ignores fractional microseconds in comparison"
                       roundTrip="twoPass">
    <tdml:document>2003-08-24T05:14:15.000003-07:00</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:timestampNano>2003-08-24T05:14:15.000003-07:00</ex:timestampNano>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** et **XSD 1.0 Part 2 §3.2.7 / §3.2.8** autorisent et préservent la précision fractionnaire complète des secondes sur `xs:dateTime` et `xs:time` (jusqu'à la nanoseconde, sans troncature obligatoire à 3 chiffres). La troncature systématique aux millisecondes observée dans Apache Daffodil provient de la classe JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

## 2. Ce que notre implémentation fait aujourd'hui

Par défaut, AI-DFDL préserve jusqu'à 9 chiffres fractionnaires (conforme XSD 1.0 / GFD.240 §13.11). Pour la compatibilité opt-in JVM/ICU4J, le tunable explicite `truncate_datetime_to_millis` est exposé dans [`crates/dfdl-schema/src/compiler.rs`](../../dfdl-schema/src/compiler.rs#L677-L686) et [`crates/dfdl-expression/src/context/mod.rs`](../../dfdl-expression/src/context/mod.rs#L307). Le runner TDML ([`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L1276) et [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L707)) exécute ce cas avec le tunable activé et le comptabilise de façon transparente en `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Raison enregistrée : Upstream DAFFODIL-3086 twoPass fixture expects millisecond-truncated output against '.000003' expected XML. L'attente XML du test suppose la perte silencieuse des chiffres sous-milliseconde propre à ICU4J/`DAFFODIL-3086`, et non une règle normative DFDL 1.0.

**Verdict :** Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in.
