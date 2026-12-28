# `non_base_10_unparse_out_of_range` (`section13/text_number_props/TextStandardBase.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `non_base_10_unparse_out_of_range` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextStandardBase.tdml`](../tests/daffodil/section13/text_number_props/TextStandardBase.tdml#L1288-L1297) (lignes 1288–1297) |
| Classification | `UnparsableOutOfRangeFixture` (Fixture d'unparse volontairement hors bornes XSD) |
| Registre AI-DFDL | [`upstream_defects.rs:L1019-L1027`](../src/tdml/upstream_defects.rs#L1019-L1027) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="non_base_10_unparse_out_of_range" root="base16_byte" model="textStandardBase">
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <base16_byte>9223372036854775807</base16_byte>
      </tdml:dfdlInfoset>
    </tdml:infoset>
    <tdml:document>
      <tdml:documentPart type="text">7fffffffffffffff</tdml:documentPart>
    </tdml:document>
  </tdml:unparserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textStandardBase="16"`) : un élément `xs:byte` a un domaine normatif `[-128, 127]`. Une valeur `i64::MAX` (`9223372036854775807`) sérialisée en hexadécimal (`7fffffffffffffff`) ne peut par définition pas être re-parsée comme un `xs:byte` valide.

## 2. Ce que notre implémentation fait aujourd'hui

En Pass 1, AI-DFDL reproduit bit-à-bit la sortie hexadécimale attendue `'7fffffffffffffff'` ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../dfdl-unparser/src/element/text/mod.rs#L804)). Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L1028)) ignore uniquement la phase de re-parse (`Pass 2`) qui est impossible par conception.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test hérite de `roundTrip="onePass"` tout en fournissant volontairement `i64::MAX` pour un élément `xs:byte` afin de tester l'unparse hexadécimal.

**Verdict :** Fixture volontairement hors bornes XSD (Pass 1 conforme, Pass 2 impossible par design).
