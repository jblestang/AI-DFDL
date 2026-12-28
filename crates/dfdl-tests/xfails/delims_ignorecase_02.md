# `delims_ignorecase_02` (`section12/delimiter_properties/DelimiterProperties.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `delims_ignorecase_02` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml`](../tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml#L864-L875) (lignes 864–875) |
| Classification | `RequiresTwoPassRoundTrip` (Aller-retour 1-pass mathématiquement impossible (twoPass requis)) |
| Registre AI-DFDL | [`upstream_defects.rs:L964-L972`](../src/tdml/upstream_defects.rs#L964-L972) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="delims_ignorecase_02" root="e2"
    model="ignoreCase" description="delimiters with ignore case">
    <tdml:document><![CDATA[iiXXaa1ssaa2SSaa3ssaa4YYtt]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e2> 
          <s1>1ssaa2</s1>
          <s1>3ssaa4</s1>
        </e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3** (`dfdl:ignoreCase="yes"`) : la comparaison insensible à la casse s'applique au parsing ; à l'unparsing, le moteur doit émettre les **délimiteurs littéraux canoniques définis dans le schéma** (`II`/`XX`/`AA`/`SS`/`YY`/`TT`), et non la casse minuscule de l'entrée.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse les délimiteurs minuscules (Pass 1 identique à l'attendu) et unparse les délimiteurs majuscules du schéma. Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L792)) vérifie l'équivalence par `twoPass`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

L'entrée utilise des délimiteurs en minuscules alors que le schéma déclare des littéraux en majuscules avec `roundTrip="true"` (`onePass` implicite), ce qui est impossible sous DFDL §12.3.

**Verdict :** Aller-retour `onePass` impossible (`twoPass` requis par GFD.240 §12.3).
