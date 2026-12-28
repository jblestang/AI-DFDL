# `xsDateTime_constructor_03` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `xsDateTime_constructor_03` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L8739-L8753) (lignes 8739–8753) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L453-L461`](../src/tdml/upstream_defects.rs#L453-L461) |
| Override XML (vérifié) | `<dateTime04><string>1998-03-04T12:30:34.123456+00:00</string><dateTime>1998-03-04T12:30:34.123456+00:00</dateTime></dateTime04>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="xsDateTime_constructor_03" root="dateTime04" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:dateTime()  - DFDL-23-074R">

    <tdml:document>
      <tdml:documentPart type="text">1998-03-04T12:30:34.123456+00:00</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime04>
          <string>1998-03-04T12:30:34.123456</string>
          <dateTime>1998-03-04T12:30:34.123456</dateTime>
        </dateTime04>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 §13.11** et **XSD 1.0 §3.2.7** : un élément `xs:string` non délimité consomme le texte intégral (y compris `+00:00`) et le constructeur `xs:dateTime(...)` préserve à la fois le fuseau `+00:00` et les chiffres fractionnaires complets `.123456`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL produit `<string>1998-03-04T12:30:34.123456+00:00</string>` et `<dateTime>1998-03-04T12:30:34.123456+00:00</dateTime>`, puis vérifie le round-trip avec `override_expected_xml` dans [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le document d'entrée contient littéralement `1998-03-04T12:30:34.123456+00:00` sans délimiteur ; l'infoset attendu supprime à tort `+00:00` (y compris sur le champ `<string>` brut) et suppose en plus la troncature milliseconde JVM (`AUD-H19`).

**Verdict :** Infoset attendu obsolète amont (perte du `+00:00` présent dans l'entrée).
