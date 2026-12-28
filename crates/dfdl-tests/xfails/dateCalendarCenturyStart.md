# `dateCalendarCenturyStart` (`section05/simple_types/SimpleTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `dateCalendarCenturyStart` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5875-L5884) (lignes 5875–5884) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L1117-L1125`](../src/tdml/upstream_defects.rs#L1117-L1125) |
| Override XML (vérifié) | `<date22>2045-03-22</date22>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="dateCalendarCenturyStart" root="date22"
    model="dateTimeSchema" description="Section 13 Simple Types - calendarCentury - DFDL-13-144R">

    <tdml:document><![CDATA[03 22 45]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <date22>1945-03-22</date22>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** (`dfdl:calendarCenturyStart`) définit une fenêtre glissante de 100 ans ancrée sur l'année courante (ou `reference_year` explicite) pour résoudre les années sur 2 chiffres (`yy`). Avec `centuryStart="20"`, la fenêtre est `1920..=2019` avant 2020, mais devient **`2020..=2119`** à partir de 2020 (donc en 2026).

## 2. Ce que notre implémentation fait aujourd'hui

La résolution du siècle est implémentée dans [`crates/dfdl-kernel/src/shared/calendar/mod.rs`](../../dfdl-kernel/src/shared/calendar/mod.rs#L103) et appelée par [`crates/dfdl-parser/src/calendar/parse/pattern_scan.rs`](../../dfdl-parser/src/calendar/parse/pattern_scan.rs#L485). Avec `reference_year = 2026` et `century_start = 20`, `45` est résolu en **`2045-03-22`**. L'API permet aussi de fixer un `reference_year` déterministe (ex. `2013` → `1945`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test `SimpleTypes.tdml:5870` a été écrit avant 2020 en supposant une année courante dans `1920..=2019`, et fige `<date22>1945-03-22</date22>`. Exécuté en 2026 conformément à la fenêtre glissante de GFD.240 §13.11, la valeur normative est `2045-03-22` (`AUD-F10b`).

**Verdict :** Infoset attendu obsolète (fenêtre glissante GFD.240 §13.11 dépendante de l'année d'exécution).
