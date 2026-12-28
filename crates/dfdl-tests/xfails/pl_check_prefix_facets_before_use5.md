# `pl_check_prefix_facets_before_use5` (`section12/lengthKind/PrefixedTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `pl_check_prefix_facets_before_use5` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L3038-L3051) (lignes 3038–3051) |
| Classification | `ExpectedParseError` (Erreur de parsing (classe/message différent de l'attente amont)) |
| Registre AI-DFDL | [`upstream_defects.rs:L909-L917`](../src/tdml/upstream_defects.rs#L909-L917) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="pl_check_prefix_facets_before_use5"
      root="field4"
      model="PrefixFacetsCheck">
    <tdml:document>
      <tdml:documentPart type="text">0</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Runtime Schema Definition Error</tdml:error>
      <tdml:error>Prefixed length result</tdml:error>
      <tdml:error>after dfdl:prefixIncludesPrefixLength adjustment</tdml:error>
      <tdml:error>non-negative</tdml:error>
      <tdml:error>-1</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.4, Table 20** : lorsqu'un préfixe lu dynamiquement dans le flux donne une longueur négative après soustraction de la taille du préfixe (`dfdl:prefixIncludesPrefixLength="yes"`), il s'agit d'une ***Processing Error*** (et **non** d'une *Runtime Schema Definition Error*), afin que les points de doute (*Points of Uncertainty*) englobants puissent effectuer un backtrack.

## 2. Ce que notre implémentation fait aujourd'hui

Dans [`crates/dfdl-parser/src/element/checks/prefix.rs`](../../dfdl-parser/src/element/checks/prefix.rs#L1115-L1118), AI-DFDL retourne `DFDLErrorKind::Parse` : *« Prefixed length result (0) after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L909-L917)) vérifie strictement la suite (`section12/lengthKind/PrefixedTests.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `after dfdl:prefixIncludesPrefixLength adjustment is negative (-1), must be non-negative` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

L'entrée binaire porte un octet préfixe `0` moins la longueur de préfixe `1`, ce qui donne `-1`. Le test amont attend la classe *« Runtime Schema Definition Error »* spécifique à Apache Daffodil au lieu de la *Processing Error* exigée par GFD.240 §12.3.4 Table 20.

**Verdict :** Divergence de classification Daffodil vs GFD.240 §12.3.4 Table 20 (Processing Error normative).
