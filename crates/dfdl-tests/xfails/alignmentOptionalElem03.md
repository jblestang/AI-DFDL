# `alignmentOptionalElem03` (`section12/aligned_data/Aligned_Data.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `alignmentOptionalElem03` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L2527-L2540) (lignes 2527–2540) |
| Classification | `UpstreamTypo` (Faute de frappe ou troncature dans l'attente TDML) |
| Registre AI-DFDL | [`upstream_defects.rs:L886-L894`](../src/tdml/upstream_defects.rs#L886-L894) |
| Sous-chaîne vérifiée | `Schema Definition Warning` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="alignmentOptionalElem03" root="e10b"
    model="alignmentSchema" description="Section 12.1 Aligned Data - Avoid Ambiguity when parsing - DFDL-12-011R">

  <tdml:document>
    <tdml:documentPart type="bits">00001011 00000100 00001110 00001001 00001011 00001011</tdml:documentPart>
  </tdml:document>
  <tdml:infoset>
    <tdml:dfdlInfoset><e10b><varArr><e>11</e><e>4</e><e>14</e><e>9</e><e>11</e></varArr><one>11</one></e10b>
  </tdml:dfdlInfoset>
  </tdml:infoset>
  <tdml:warnings>
    <tdml:warning>Schema Definition Warning Palceholder</tdml:warning>
  </tdml:warnings>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.1** : l'alignement d'un élément optionnel ou d'un tableau variable peut émettre un *Schema Definition Warning*.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL émet correctement un `Schema Definition Warning` et le runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L384)) vérifie la présence effective de la sous-chaîne `Schema Definition Warning`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

L'attente TDML contient littéralement la faute de frappe **`Schema Definition Warning Palceholder`** (`Palceholder`).

**Verdict :** Faute de frappe avérée dans l'attente TDML (`Palceholder`).
