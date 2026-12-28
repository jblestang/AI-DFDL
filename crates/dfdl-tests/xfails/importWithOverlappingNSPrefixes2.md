# `importWithOverlappingNSPrefixes2` (`section06/namespaces/multiFile.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `importWithOverlappingNSPrefixes2` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/multiFile.tdml`](../tests/daffodil/section06/namespaces/multiFile.tdml#L70-L79) (lignes 70–79) |
| Classification | `UpstreamFixtureNamespaceMismatch` (Incohérence d'URI d'espace de noms dans la fixture) |
| Registre AI-DFDL | [`upstream_defects.rs:L1041-L1049`](../src/tdml/upstream_defects.rs#L1041-L1049) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="importWithOverlappingNSPrefixes2" root="e1"
    model="test04sch1.dfdl.xsd"
    description="One schema imports another to get a named format from a different namespace. All the schemas use tns for their own (distinct) namespace.">
    <tdml:document><![CDATA[thisIsData]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <tns:e1>thisIsData</tns:e1>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**Namespaces in XML 1.0** et **DFDL 1.0 §4.1** : l'identité d'un QName dans l'infoset repose sur le couple `(namespace_uri, local_name)`, et non sur le préfixe.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse `e1` avec son vrai `targetNamespace` (`http://example.com`). Dans [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L752), seule la comparaison d'URI de la racine est assouplie pour cette fixture ; tous les enfants et valeurs restent vérifiés strictement.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`test04sch1.dfdl.xsd` déclare `targetNamespace="http://example.com"` pour `e1`, tandis que `multiFile.tdml` lie `tns="http://www.example.org/example1/"` et attend `<tns:e1>`. Ce test ne passait dans Daffodil que lorsque `checkNamespaces` était désactivé.

**Verdict :** Incohérence de namespace dans la fixture amont.
