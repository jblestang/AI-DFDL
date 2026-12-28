# `date_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `date_constructor_02a` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12449-L12463) (lignes 12449–12463) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L442-L450`](../src/tdml/upstream_defects.rs#L442-L450) |
| Override XML (vérifié) | `<date01><string>1991-03-04</string><date>1991-03-04</date></date01>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="date_constructor_02a" root="date01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:date()  - DFDL-23-076R">

    <tdml:document>
      <tdml:documentPart type="text">1991-03-04</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <date01>
          <string>1991-03-04</string>
          <date>1991-03-04+00:00</date>
        </date01>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / XSD 1.0 §3.2.9** : le constructeur `xs:date('1991-03-04')` sur une chaîne sans suffixe de fuseau horaire retourne un `xs:date` *sans fuseau* (`1991-03-04`), jamais `1991-03-04+00:00`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL retourne `<date>1991-03-04</date>` et vérifie l'infoset corrigé en round-trip dans [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`date_constructor_02a` utilise **exactement** le même schéma, le même `root="date01"` et la même entrée (`1991-03-04`) que le test officiel **passant** `date_constructor_02`, tout en ajoutant un `+00:00` injustifié.

**Verdict :** Défaut avéré du test amont (contradiction directe avec `date_constructor_02`).
