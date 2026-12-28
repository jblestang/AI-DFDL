# `timeBinBCD2` (`section05/simple_types/SimpleTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `timeBinBCD2` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L2882-L2894) (lignes 2882–2894) |
| Classification | `DaffodilMillisDateTimeFixture` (Fixture ICU4J/JVM à troncature milliseconde (DAFFODIL-3086)) |
| Registre AI-DFDL | [`upstream_defects.rs:L777-L785`](../src/tdml/upstream_defects.rs#L777-L785) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="timeBinBCD2" root="timeBinBCD2"
    model="SimpleTypes-binary" description="Section 5 Schema types-dateTime - DFDL-5-016R"
    roundTrip="twoPass">

    <tdml:document>
      <tdml:documentPart type="byte">01 45 00 99 87</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <timeBinBCD2>01:45:00.998000</timeBinBCD2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** et **XSD 1.0 Part 2 §3.2.7 / §3.2.8** autorisent et préservent la précision fractionnaire complète des secondes sur `xs:dateTime` et `xs:time` (jusqu'à la nanoseconde, sans troncature obligatoire à 3 chiffres). La troncature systématique aux millisecondes observée dans Apache Daffodil provient de la classe JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

## 2. Ce que notre implémentation fait aujourd'hui

Par défaut, AI-DFDL préserve jusqu'à 9 chiffres fractionnaires (conforme XSD 1.0 / GFD.240 §13.11). Pour la compatibilité opt-in JVM/ICU4J, le tunable explicite `truncate_datetime_to_millis` est exposé dans [`crates/dfdl-schema/src/compiler.rs`](../../dfdl-schema/src/compiler.rs#L677-L686) et [`crates/dfdl-expression/src/context/mod.rs`](../../dfdl-expression/src/context/mod.rs#L307). Le runner TDML ([`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L1276) et [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L707)) exécute ce cas avec le tunable activé et le comptabilise de façon transparente en `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Raison enregistrée : Upstream SimpleTypes.tdml BCD xs:time fixture expects ICU4J 3-digit millisecond truncation ('.998000' from '.9987'). L'attente XML du test suppose la perte silencieuse des chiffres sous-milliseconde propre à ICU4J/`DAFFODIL-3086`, et non une règle normative DFDL 1.0.

**Verdict :** Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in.
