# `base64GzipLayers1` (`layers/TestGzipFoldB64.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `base64GzipLayers1` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../tests/daffodil/layers/TestGzipFoldB64.tdml#L108-L157) (lignes 108–157) |
| Classification | `NonDeterministicCodecOutput` (Sortie compressée DEFLATE non déterministe (RFC 1951/1952)) |
| Registre AI-DFDL | [`upstream_defects.rs:L364-L372`](../src/tdml/upstream_defects.rs#L364-L372) |

## Extrait TDML amont

```xml
  <tdml:unparserTestCase name="base64GzipLayers1" root="file" model="exampleGzipLayer2.dfdl.xsd" roundTrip="true">
    <tdml:document>
      <!--
      This data is gzipped, then base64 encoded:

  last,first,middle,DOB
  smith,robert,brandon,1988-03-24
  johnson,john,henry,1986-01-23
  jones,arya,cat,1986-02-19

  We gzip that, and then we must prepend that with the length (as a binary 4-byte int) before we base64 encode.
    -->
      <tdml:documentPart type="text" replaceDFDLEntities="true"><![CDATA[AAAAcx+LCAAAAAAAAP8tyUEKgCAQheG94E1mIDWittG+M0xpaNQIo5tuX0Kb98P7LioVjiTf3sn7%CR;%LF;K8CyzlqVO9UIkrcgFTYh9pnBTOOInUPba3XmyOX7WiEGlqfxgJ1B6xpzKEDyEOxUf7JoJq1e/RI4%CR;%LF;wXIAAAA=--END--]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:file>
          <gzLength>115</gzLength>
          <data>
            <contents>
              <header>
                <title>last</title>
                <title>first</title>
                <title>middle</title>
                <title>DOB</title>
              </header>
              <record>
                <item>smith</item>
                <item>robert</item>
                <item>brandon</item>
                <item>1988-03-24</item>
              </record>
              <record>
                <item>johnson</item>
                <item>john</item>
                <item>henry</item>
                <item>1986-01-23</item>
              </record>
              <record>
                <item>jones</item>
                <item>arya</item>
                <item>cat</item>
                <item>1986-02-19</item>
              </record>
            </contents>
```

> *Extrait tronqué à 45 lignes — voir le bloc complet dans [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../tests/daffodil/layers/TestGzipFoldB64.tdml#L108-L157).*

## 1. Notre compréhension du standard

**RFC 1951 (DEFLATE)** et **RFC 1952 (GZIP)** autorisent plusieurs flux binaires compressés valides pour la même donnée non compressée (selon les heuristiques LZ77/Huffman et l'en-tête OS). L'identité bit-à-bit entre deux implémentations DEFLATE distinctes n'est pas requise par le standard.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL utilise son layer GZIP Rust pur ([`crates/dfdl-layers/src/gzip.rs`](../../dfdl-layers/src/gzip.rs)) basé sur `miniz_oxide`. Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L796) et [`roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L1000)) vérifie que la re-décompression du flux émis reproduit strictement le même infoset (`twoPass`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test exécute un unparse direct puis compare octet-à-octet le flux compressé à la sortie OpenJDK. Les octets produits par `miniz_oxide` diffèrent légitimement de ceux de `java.util.zip.GZIPOutputStream` (JDK) tout en étant des flux GZIP valides et sans perte.

**Verdict :** Non-déterminisme légitime de DEFLATE (vérification `twoPass` d'infoset réussie).
