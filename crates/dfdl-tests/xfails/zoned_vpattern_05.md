# `zoned_vpattern_05` (`section13/zoned/pv.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `zoned_vpattern_05` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/zoned/pv.tdml`](../tests/daffodil/section13/zoned/pv.tdml#L390-L397) (lignes 390–397) |
| Classification | `RequiresTwoPassRoundTrip` (Aller-retour 1-pass mathématiquement impossible (twoPass requis)) |
| Registre AI-DFDL | [`upstream_defects.rs:L942-L950`](../src/tdml/upstream_defects.rs#L942-L950) |

## Extrait TDML amont

```xml
  <parserTestCase name="zoned_vpattern_05" root="money2" model="zoned1">
    <document>99y</document>
    <infoset>
      <dfdlInfoset>
        <ex:money2>-9.99</ex:money2>
      </dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textNumberRep="zoned"`) : le motif `0000000V00+` impose **7 chiffres entiers obligatoires `0`** avant la virgule virtuelle `V`, donc une forme canonique à l'unparse (`000000999p`) plus large que l'entrée courte `'99y'`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse correctement l'entrée (Pass 1 conforme) et unparse selon la largeur canonique du motif ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../dfdl-unparser/src/element/text/mod.rs#L116)). Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L792)) rétrograde `onePass` en `twoPass` et vérifie l'identité de l'infoset après re-parsing.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Un aller-retour octet-à-octet `onePass` est mathématiquement impossible lorsque l'entrée (`'99y'`, 3 caractères) est plus courte que le nombre minimal de `'0'` imposés par `0000000V00+`.

**Verdict :** Aller-retour `onePass` impossible par construction (`twoPass` conforme à GFD.240 §13.6).
