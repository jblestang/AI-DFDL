# `infnanCaseInsensitive` (`section13/text_number_props/TextNumberProps.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `infnanCaseInsensitive` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L4050-L4068) (lignes 4050–4068) |
| Classification | `InvalidExpectedInfoset` (Infoset attendu invalide / contraire au standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L953-L961`](../src/tdml/upstream_defects.rs#L953-L961) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Unable to parse xs:double from text: 'Infinity'` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="infnanCaseInsensitive" root="infnanCaseInsensitive"
    model="textprops"
    description="Read infinity and not a number, ignoring case">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[Infinity|-iNfInItY|NOTaNumber]]]></tdml:documentPart>
    </tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <infnanCaseInsensitive>
          <posinf>INF</posinf>
          <neginf>-INF</neginf>
          <nan>NaN</nan>
        </infnanCaseInsensitive>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §8.1** (portée lexicale des propriétés) : les propriétés locales posées sur un élément parent complexe **ne s'héritent pas** sur ses éléments enfants simples (seules les annotations `<dfdl:format>` / `<dfdl:defineFormat>` ou les propriétés posées sur le conteneur de type approprié ont une portée lexicale).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL résout `ignoreCase="no"` depuis le `<dfdl:format>` englobant sur les enfants simples `posinf`/`neginf`/`nan` ([`crates/dfdl-parser/src/text/parse_scalar.rs`](../../dfdl-parser/src/text/parse_scalar.rs#L222)) et rejette `'Infinity'` en `DFDLErrorKind::Parse`. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L953-L961)) vérifie strictement la suite (`section13/text_number_props/TextNumberProps.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Unable to parse xs:double from text: 'Infinity'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`TextNumberProps.tdml:3511` place `dfdl:ignoreCase="yes"` uniquement sur l'élément parent complexe `infnanCaseInsensitive`. Selon GFD.240 §8.1, cette propriété ne descend pas jusqu'à l'enfant `posinf`.

**Verdict :** Défaut avéré du test amont (violation de la portée lexicale GFD.240 §8.1).
