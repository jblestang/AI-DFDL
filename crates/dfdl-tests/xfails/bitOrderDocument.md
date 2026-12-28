# `bitOrderDocument` (`section05/simple_types/BitOrder.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `bitOrderDocument` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/BitOrder.tdml`](../tests/daffodil/section05/simple_types/BitOrder.tdml#L488-L504) (lignes 488–504) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L398-L406`](../src/tdml/upstream_defects.rs#L398-L406) |
| Override XML (vérifié) | `<noBitOrder><A>2</A><B>11</B><C>5</C><D>1</D></noBitOrder>` |

## Extrait TDML amont

```xml
 <tdml:parserTestCase name="bitOrderDocument"
    root="noBitOrder" model="s6" description="Tests specifying the bitOrder on the document.">
    <document xmlns="http://www.ibm.com/xmlns/dfdl/testData" bitOrder="LSBFirst">
      <documentPart type="bits" >01001|011 00|010101</documentPart>
    </document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns="http://example.com">
        <noBitOrder>
          <A>3</A>
          <B>9</B>
          <C>21</C>
          <D>0</D>
        </noBitOrder>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §11.1 / §12.1** et la spécification **Apache Daffodil TDML** : l'attribut `@bitOrder` sur `<tdml:document>` contrôle exclusivement la sérialisation des `<tdml:documentPart type="bits">` lors de l'assemblage du flux binaire de test. Il ne modifie **jamais** la propriété de schéma `dfdl:bitOrder` utilisée par le parseur.

## 2. Ce que notre implémentation fait aujourd'hui

Le schéma `s6` (`noBitOrder`) hérite de `dfdl:bitOrder="mostSignificantBitFirst"` via `GeneralFormat`. AI-DFDL parse donc le flux en MSBF et vérifie l'infoset corrigé `<noBitOrder><A>2</A><B>11</B><C>5</C><D>1</D></noBitOrder>` ainsi que le round-trip complet via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test suppose à tort que `@bitOrder` au niveau du document TDML s'impose au schéma (`DFDL-1001`), produisant des valeurs décodées en `LSBFirst` incompatibles avec le schéma MSBF déclaré.

**Verdict :** Infoset attendu obsolète amont (`DFDL-1001`).
