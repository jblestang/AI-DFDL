# `unparseRuntimeCalendarLanguageOVCCacheCheck` (`section05/simple_types/RuntimeCalendarLanguage.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `unparseRuntimeCalendarLanguageOVCCacheCheck` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml`](../tests/daffodil/section05/simple_types/RuntimeCalendarLanguage.tdml#L174-L190) (lignes 174–190) |
| Classification | `UpstreamDelimiterEncodingMismatch` (Incohérence d'encodage séparateur / élément dans la fixture) |
| Registre AI-DFDL | [`upstream_defects.rs:L1084-L1092`](../src/tdml/upstream_defects.rs#L1084-L1092) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="unparseRuntimeCalendarLanguageOVCCacheCheck" root="r" model="s3" description="Section 13 Simple Types - calendarLanguage - DFDL-13-145R">

    <tdml:document><![CDATA[de,1996,Freitag März 2013,en,us  ,Friday March 2013,2013-03-01]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <tns:r>
          <lang>de</lang>
          <variant>1996</variant>
          <date>2013-03-01</date>
          <lang2>en</lang2>
          <variant2>us</variant2>
          <date2>2013-03-01</date2>
          <dateString>2013-03-01</dateString>
        </tns:r>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:unparserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** exige que l'encodage du séparateur de séquence corresponde à l'encodage des éléments délimités contenus (règle vérifiée comme SDE par le test officiel `namespaces.tdml::multi_encoding_05`).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL rejette normalement ce mélange d'encodages dans [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505). Pour continuer d'exécuter ce test d'unparse de bout en bout, [`crates/dfdl-tests/src/tdml/schema_resolver.rs`](../../dfdl-tests/src/tdml/schema_resolver.rs#L1155) désactive la garde d'encodage de délimiteur uniquement sur cette fixture.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le schéma `s3` hérite de `encoding="US-ASCII"` sur `<xs:sequence dfdl:separator=",">` depuis `DFDLGeneralFormatBase`, tout en déclarant `encoding="utf-8"` sur l'enfant délimité `date2`.

**Verdict :** Schéma amont non conforme à GFD.240 §12.3.1 (contradiction avec `multi_encoding_05`).
