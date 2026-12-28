# `whiteSpaceDuringLengthExceededShort` (`section05/simple_types/SimpleTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `whiteSpaceDuringLengthExceededShort` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L1198-L1205) (lignes 1198–1205) |
| Classification | `ExpectedParseError` (Erreur de parsing (classe/message différent de l'attente amont)) |
| Registre AI-DFDL | [`upstream_defects.rs:L898-L906`](../src/tdml/upstream_defects.rs#L898-L906) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Unable to parse xs:short from text: 11 11` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="whiteSpaceDuringLengthExceededShort"
    root="s_1" model="SimpleTypes-Embedded.dfdl.xsd"
    description="Test parsing when encountering a whitespace character during a valid invalid short - DFDL-5-014R">
    <tdml:document><![CDATA[11 111]]></tdml:document>
    <tdml:errors>
      <tdml:error>Left over data</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.3 / §13.6** : pour un élément texte `xs:short` de longueur explicite `dfdl:length="5"`, le parseur extrait d'abord le champ de 5 octets (`"11 11"`) puis tente la conversion numérique. L'espace interne interdit déclenche une *Processing Error* (`Unable to parse`) avant que le 6ᵉ octet ne soit examiné.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL échoue immédiatement en `DFDLErrorKind::Parse` : *« Unable to parse xs:short from text: 11 11 »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L898-L906)) vérifie strictement la suite (`section05/simple_types/SimpleTypes.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Unable to parse xs:short from text: 11 11` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`SimpleTypes.tdml:1198` attend *« Left over data »* (copié-collé depuis `whiteSpaceAfterLengthExceededShort` à la ligne 1180). Tous les autres tests frères `whiteSpaceDuringLengthExceeded*` (`Int`, `Integer`, `Long`, `Byte`, `Unsigned*`) attendent bien *« Unable to parse »*.

**Verdict :** Défaut avéré du test amont (sous-chaîne `Left over data` copiée-collée).
