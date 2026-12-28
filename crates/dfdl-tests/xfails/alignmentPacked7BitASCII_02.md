# `alignmentPacked7BitASCII_02` (`section11/content_framing_properties/ContentFramingProps.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `alignmentPacked7BitASCII_02` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml`](../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L737-L747) (lignes 737–747) |
| Classification | `TruncatedTestInput` (Donnée d'entrée tronquée ou terminateur final manquant) |
| Registre AI-DFDL | [`upstream_defects.rs:L353-L361`](../src/tdml/upstream_defects.rs#L353-L361) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Consumed 13 bit(s)` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="alignmentPacked7BitASCII_02" root="e7"
    model="packed7BitASCII" roundTrip="true">
    <tdml:document bitOrder="LSBFirst">
      <tdml:documentPart type="bits" byteOrder="RTL">  0110010 0110100 01010</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e7>42</e7>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.1** (`leadingSkip`, `alignment`, `alignmentUnits="bits"`) : l'élément `e7` exige `5` bits de skip + `1` bit de remplissage (alignement à 6 bits) + `2 × 7 = 14` bits pour deux caractères ASCII 7 bits, soit **20 bits au total**.

## 2. Ce que notre implémentation fait aujourd'hui

Le parseur échoue proprement en `DFDLErrorKind::Parse` après consommation partielle (`Consumed 13 bit(s)`). Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L353-L361)) vérifie strictement la suite (`section11/content_framing_properties/ContentFramingProps.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Consumed 13 bit(s)` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le `<tdml:documentPart type="bits">` du test ne fournit que **19 bits** (`7 + 7 + 5`), soit 1 bit de moins que les 20 bits requis par le schéma.

**Verdict :** Donnée d'entrée tronquée dans la fixture amont (19 bits fournis pour 20 requis).
