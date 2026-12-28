# `nonNeg_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `nonNeg_constructor_02a` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14689-L14701) (lignes 14689–14701) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L486-L494`](../src/tdml/upstream_defects.rs#L486-L494) |
| Override XML (vérifié) | `<nonNeg01><string>-50</string><string2>60</string2><nonNeg>10</nonNeg></nonNeg01>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="nonNeg_constructor_02a" root="nonNeg01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:nonNegativeInteger()  - DFDL-23-083R">

    <tdml:document>
      <tdml:documentPart type="text">-50,60</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>-50</tdml:error>
      <tdml:error>convert</tdml:error>
      <tdml:error>nonNegativeInteger</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / XSD 1.0 §3.3.20** (`xs:nonNegativeInteger`) : toute valeur entière `>= 0` est valide. `xs:int('-50') + xs:int('60') = 10`, qui est strictement positif et valide.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse `'-50,60'` et évalue `<nonNeg>10</nonNeg>`, exactement comme sur le test compagnon passant `nonNeg_constructor_02`. Le runner vérifie `override_expected_xml` via `find_upstream_positive_override` dans [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L486-L494).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`nonNeg_constructor_02a` réutilise **le même schéma, le même `root="nonNeg01"` et la même entrée `'-50,60'`** que le test officiel **passant** `nonNeg_constructor_02`, tout en s'attendant à une erreur de parsing.

**Verdict :** Défaut avéré du test amont (contradiction directe avec `nonNeg_constructor_02`).
