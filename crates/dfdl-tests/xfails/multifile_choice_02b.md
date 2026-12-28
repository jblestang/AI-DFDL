# `multifile_choice_02b` (`section06/namespaces/namespaces.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `multifile_choice_02b` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../tests/daffodil/section06/namespaces/namespaces.tdml#L352-L359) (lignes 352–359) |
| Classification | `EmptyExpectedInfoset` (Infoset attendu vide (`<tdml:dfdlInfoset/>`)) |
| Registre AI-DFDL | [`upstream_defects.rs:L609-L617`](../src/tdml/upstream_defects.rs#L609-L617) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="multifile_choice_02b"
    root="choice01" model="multi_base_01.dfdl.xsd" description="import a schema - DFDL-6-007R">
    <tdml:document><![CDATA[remote01:123]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

Une vérification `<tdml:infoset>` doit contenir l'élément racine attendu ; un conteneur vide `<tdml:dfdlInfoset></tdml:dfdlInfoset>` rendrait la comparaison vacue.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse `remote01:123` sans erreur ; [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L721) détecte l'infoset attendu vide et refuse de le comptabiliser comme succès silencieux (`xfailed`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`namespaces.tdml:352` déclare littéralement `<tdml:infoset><tdml:dfdlInfoset></tdml:dfdlInfoset></tdml:infoset>` sans aucun élément attendu.

**Verdict :** Fixture TDML incomplète (infoset attendu vide).
