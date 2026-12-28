# `variableWidthComplexType` (`section00/general/testUnparserGeneral.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `variableWidthComplexType` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/testUnparserGeneral.tdml`](../tests/daffodil/section00/general/testUnparserGeneral.tdml#L250-L267) (lignes 250–267) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L1287-L1295`](../src/tdml/upstream_defects.rs#L1287-L1295) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="variableWidthComplexType" root="e2" model="utf8Chars">
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e2>
          <ex:e>&#xE001;&#xE002;&#xE003;</ex:e>
        </ex:e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>

    <tdml:errors>
      <tdml:error>Runtime Schema Definition Error</tdml:error>
      <tdml:error>Variable width character</tdml:error>
      <tdml:error>lengthKind 'explicit'</tdml:error>
      <tdml:error>lengthUnits 'characters'</tdml:error>
      <tdml:error>not supported</tdml:error>
      <tdml:error>complex types</tdml:error>
    </tdml:errors>
  </tdml:unparserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.3** autorise `dfdl:lengthKind="explicit"` avec `dfdl:lengthUnits="characters"` sur un élément complexe en encodage à largeur variable (UTF-8).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente le comptage de caractères sur tampon temporaire transactionnel dans [`crates/dfdl-unparser/src/element/complex.rs`](../../dfdl-unparser/src/element/complex.rs#L60-L277) et réalise l'aller-retour complet sans perte vers l'infoset attendu.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test `testUnparserGeneral.tdml:250` attendait la RSDE *NYI* d'Apache Daffodil pour un élément complexe explicite en caractères UTF-8. AI-DFDL implémentant la fonctionnalité conformément à GFD.240 §12.3.3, ce test réussit désormais normativement.

**Verdict :** Obsolète face à une implémentation conforme Niveau 3 (attente d'une RSDE NYI Daffodil).
