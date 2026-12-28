# `InputValueCalc_global_elem` (`section17/calc_value_properties/inputValueCalc.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `InputValueCalc_global_elem` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml`](../tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml#L1368-L1375) (lignes 1368–1375) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L1222-L1230`](../src/tdml/upstream_defects.rs#L1222-L1230) |
| Override XML (vérifié) | `<ivc_26>5.0</ivc_26>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="InputValueCalc_global_elem"
    root="ivc_26" model="inputValueCalc-Embedded.dfdl.xsd" description="DFDL-17-007R6">

    <tdml:document/>
    <tdml:errors>
      <tdml:error>Placeholder</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §17.1** : `dfdl:inputValueCalc` calcule la valeur logique d'un élément sans consommer de représentation binaire/texte. Apache Daffodil autorise lui-même `dfdl:inputValueCalc` sur les éléments globaux/racines dans plus de 400 tests officiels de sa suite TDML.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL évalue `root="ivc_26"` et retourne `<ivc_26>5.0</ivc_26>`. Le runner vérifie strictement cet infoset via `override_expected_xml`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test `inputValueCalc.tdml:1368` contient un stub inachevé `<tdml:error>Placeholder</tdml:error>` et est **désactivé dans le runner Scala d'Apache Daffodil**.

**Verdict :** Test amont désactivé / stub inachevé (`Placeholder`).
