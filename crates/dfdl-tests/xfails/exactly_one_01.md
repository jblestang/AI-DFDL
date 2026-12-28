# `exactly_one_01` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `exactly_one_01` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L10998-L11014) (lignes 10998–11014) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L475-L483`](../src/tdml/upstream_defects.rs#L475-L483) |
| Override XML (vérifié) | `<exactly-one01><seq><item>1</item></seq><exactly-one>true</exactly-one></exactly-one01>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="exactly_one_01" root="exactly-one01"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">1</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <exactly-one01>
          <seq>
            <item>1</item>
          </seq>
          <exactly-one>1</exactly-one>
        </exactly-one01>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 §17.1** (`dfdl:inputValueCalc`) et **XSD 1.0 §3.2.2** (`xs:boolean`) : le résultat d'un `dfdl:inputValueCalc` est converti dans le type XSD déclaré de l'élément cible. La forme lexicale canonique de `xs:boolean` pour `1` / vrai est `true`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL convertit le résultat `Int(1)` de `fn:exactly-one(...)` vers `xs:boolean` (`true`) et émet `<exactly-one>true</exactly-one>`, revérifié en round-trip via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Dans `Functions.tdml`, l'élément `exactly-one` est explicitement déclaré `type="xs:boolean"`, et le commentaire du TDML écrit même *« the function returns true »*. L'infoset attendu contient par erreur le littéral `1` au lieu de `true`.

**Verdict :** Défaut avéré du test amont (`1` écrit au lieu de `true` pour `xs:boolean`).
