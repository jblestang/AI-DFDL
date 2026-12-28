# `dateTimePattern02` (`section05/simple_types/SimpleTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `dateTimePattern02` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7544-L7554) (lignes 7544–7554) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L387-L395`](../src/tdml/upstream_defects.rs#L387-L395) |
| Override XML (vérifié) | `<dateTime03>2008-12-03T11:00:00</dateTime03>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="dateTimePattern02" root="dateTime03"
    model="dateTimeSchema" description="Section 13 Simple Types - calendarPatternKind - DFDL-13-138R"
    roundTrip="twoPass">

    <tdml:document><![CDATA[Twas a sunny Wednesday at 11 O'clock. The year was 2008, and it was the hottest December we had ever experienced.]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime03>2008-12-03T11:00:00+00:00</dateTime03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** : lorsque `dfdl:calendarTimeZone=""` (aucun fuseau horaire défini et aucun fuseau présent dans la donnée), la valeur `xs:dateTime` résultante dans l'infoset est *sans fuseau* (pas de suffixe `+00:00`).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL produit `<dateTime03>2008-12-03T11:00:00</dateTime03>` sans suffixe `+00:00`. Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552)) substitue `override_expected_xml` et exécute néanmoins la vérification complète d'infoset et de round-trip.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`dateTimeSchema` hérite de `GeneralFormat` avec `calendarTimeZone=""`. Tous les tests voisins (`dateTime01..dateTime09`, `dateTimePattern03`, `dateTimeCalendarDaysInFirstWeek`) omettent `+00:00`. Ce test est d'ailleurs commenté dans `TestSimpleTypes.scala` (`DAFFODIL-521`).

**Verdict :** Infoset attendu obsolète amont (`DAFFODIL-521`, commenté dans Daffodil).
