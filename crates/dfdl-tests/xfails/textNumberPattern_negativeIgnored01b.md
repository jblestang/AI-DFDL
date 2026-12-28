# `textNumberPattern_negativeIgnored01b` (`section13/text_number_props/TextNumberProps.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `textNumberPattern_negativeIgnored01b` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L480-L490) (lignes 480–490) |
| Classification | `MissingRootElement` (Élément racine absent du schéma référencé) |
| Registre AI-DFDL | [`upstream_defects.rs:L598-L606`](../src/tdml/upstream_defects.rs#L598-L606) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `No global element found matching root 'tnp04b'` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="textNumberPattern_negativeIgnored01b" root="tnp04b" model="textNumberPattern"
    description="Section 13.6 - Number properties with Text Representation - DFDL-13-073R">

    <tdml:document>
      <tdml:documentPart type="text">(4030.00),+3000.00,(233.00),+1236.00,(06.00)</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Parse Error</tdml:error>
    </tdml:errors>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §5.2** : une racine TDML inexistante doit lever une *Schema Definition Error* et ne jamais retomber silencieusement sur un autre élément global.

## 2. Ce que notre implémentation fait aujourd'hui

Le compilateur ([`crates/dfdl-schema/src/compiler/lower/mod.rs`](../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) rejette `root="tnp04b"` avec `DFDLErrorKind::SchemaDefinition` : *« No global element found matching root 'tnp04b' »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L598-L606)) vérifie strictement la suite (`section13/text_number_props/TextNumberProps.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `No global element found matching root 'tnp04b'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Seuls `tnp01..tnp19` existent dans le schéma `textNumberPattern` (`tnp04` est utilisé par `textNumberPattern_negativeIgnored01`/`02`). Le test référence une racine `tnp04b` absente.

**Verdict :** Défaut avéré du test amont (racine globale `tnp04b` inexistante).
