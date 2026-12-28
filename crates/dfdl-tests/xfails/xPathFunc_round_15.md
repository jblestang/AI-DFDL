# `xPathFunc_round_15` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `xPathFunc_round_15` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6339-L6353) (lignes 6339–6353) |
| Classification | `UpstreamNegativeZeroRoundFixture` (Zéro négatif `-0.0` imposé par XPath 2.0) |
| Registre AI-DFDL | [`upstream_defects.rs:L1073-L1081`](../src/tdml/upstream_defects.rs#L1073-L1081) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="xPathFunc_round_15" root="round04"
    model="XPathFunctions" description="Section 23.5.2 - Standard XPath Functions - round - DFDL-23-097R">

    <tdml:document>
      <tdml:documentPart type="text">-0.0</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <round04>
          <val>-0.0</val>
          <roundval>0.0</roundval>
        </round04>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / F&O §6.4.4 (`fn:round`)** impose explicitement de préserver le signe négatif du zéro IEEE 754 : `fn:round(-0.0)` **doit** retourner **`-0.0`**.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente `fn:round` dans [`crates/dfdl-expression/src/functions/xpath/numeric.rs`](../../dfdl-expression/src/functions/xpath/numeric.rs#L265-L285), retournant conformément à XPath 2.0 `-0.0`. Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L765)) tolère uniquement l'équivalence `-0.0` / `0.0` sur ce champ en Pass 1 et Pass 2.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test amont attend `0.0` sans signe pour `fn:round(-0.0)`, contrevenant à la règle normative IEEE 754 / XPath 2.0 §6.4.4.

**Verdict :** Défaut avéré du test amont (attente `0.0` au lieu de `-0.0` selon XPath 2.0 §6.4.4).
