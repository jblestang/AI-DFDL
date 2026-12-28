# `test_prefix_alignment_3` (`section12/aligned_data/Aligned_Data.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `test_prefix_alignment_3` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4464-L4484) (lignes 4464–4484) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L1267-L1275`](../src/tdml/upstream_defects.rs#L1267-L1275) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="test_prefix_alignment_3" root="prefixed_element_nested" model="s3" roundTrip="onePass">
    <tdml:document>cc16aabb</tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:prefixed_element_nested xmlns:ex="http://example.com">
          <e1>
            <c>cc</c>
            <a>aa</a>
            <b>bb</b>
          </e1>
        </ex:prefixed_element_nested>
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

AI-DFDL supporte les chaînes de préfixes imbriquées jusqu'à une profondeur bornée de 8 avec détection de cycles ([`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../dfdl-unparser/src/framing/prefix/mod.rs#L880)). À l'unparse, AI-DFDL émet normativement `'cc2 16aabb'` (80 bits, incluant le préfixe interne `prefixType_bits` de 2 octets) et effectue un aller-retour sans perte vers l'infoset attendu.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test amont attendait l'erreur *NYI* d'Apache Daffodil (*« Nested prefixed not supported »*) et son `<tdml:document>` stub omet délibérément les octets du préfixe imbriqué.

**Verdict :** Obsolète face à une implémentation conforme Niveau 3 (fixture stub + attente NYI Daffodil).
