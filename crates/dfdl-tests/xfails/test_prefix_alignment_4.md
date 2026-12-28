# `test_prefix_alignment_4` (`section12/aligned_data/Aligned_Data.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `test_prefix_alignment_4` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4486-L4503) (lignes 4486–4503) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L1276-L1284`](../src/tdml/upstream_defects.rs#L1276-L1284) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="test_prefix_alignment_4" root="elem4" model="s5" roundTrip="onePass">
    <tdml:document>
      <tdml:documentPart type="text">FOO:</tdml:documentPart>
      <tdml:documentPart type="byte">040000FFFF</tdml:documentPart>
    </tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:elem4 xmlns:ex="http://example.com">65535</ex:elem4>
      </tdml:dfdlInfoset>
    </tdml:infoset>

    <tdml:errors>
      <tdml:error>Nested</tdml:error>
      <tdml:error>prefixed</tdml:error>
      <tdml:error>not supported</tdml:error>
    </tdml:errors>
  </tdml:unparserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** autorise l'imbrication de `dfdl:lengthKind="prefixed"` (un `prefixLengthType` pouvant lui-même avoir une longueur préfixée), avec encadrement et alignement de chaque couche de préfixe.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL supporte les chaînes de préfixes imbriquées jusqu'à une profondeur bornée de 8 avec détection de cycles ([`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../dfdl-unparser/src/framing/prefix/mod.rs#L880)). À l'unparse, AI-DFDL émet normativement `'FOO:' + 0x04000000040000FFFF` (104 bits, incluant le préfixe externe `outerPrefixType` de 4 octets `0x00000004`) et effectue un aller-retour sans perte vers l'infoset attendu.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test amont attendait l'erreur *NYI* d'Apache Daffodil (*« Nested prefixed not supported »*) et son `<tdml:document>` stub omet délibérément les octets du préfixe imbriqué.

**Verdict :** Obsolète face à une implémentation conforme Niveau 3 (fixture stub + attente NYI Daffodil).
