# `epochFillIn3` (`section05/simple_types/SimpleTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `epochFillIn3` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7525-L7533) (lignes 7525–7533) |
| Classification | `UpstreamTypo` (Faute de frappe ou troncature dans l'attente TDML) |
| Registre AI-DFDL | [`upstream_defects.rs:L853-L861`](../src/tdml/upstream_defects.rs#L853-L861) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `dfdl:calendarPattern contains no pattern letters` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="epochFillIn3" root="time24"
    model="dateTimeSchema" description="Section 13 Simple Types - Patterns with ommitted components - DFDL-13-164R">

    <tdml:document><![CDATA[.]]></tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>dfdl:calendarPatttern contains no pattern letters</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.11** impose qu'un `dfdl:calendarPattern` explicite contienne au moins une lettre de motif calendrier valide.

## 2. Ce que notre implémentation fait aujourd'hui

La résolution calendrier ([`crates/dfdl-hir/src/properties/resolution/calendar.rs`](../../dfdl-hir/src/properties/resolution/calendar.rs#L178-L183)) émet la bonne `DFDLErrorKind::SchemaDefinition` : *« dfdl:calendarPattern contains no pattern letters »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L853-L861)) vérifie strictement la suite (`section05/simple_types/SimpleTypes.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `dfdl:calendarPattern contains no pattern letters` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test réussit sémantiquement : il échoue uniquement sur la comparaison littérale stricte parce que le TDML amont orthographie **`dfdl:calendarPatttern`** avec **trois `t`**.

**Verdict :** Faute de frappe avérée dans l'attente TDML (`calendarPatttern`).
