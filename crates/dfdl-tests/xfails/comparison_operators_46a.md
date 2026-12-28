# `comparison_operators_46a` (`section23/dfdl_expressions/expressions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `comparison_operators_46a` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L6459-L6473) (lignes 6459–6473) |
| Classification | `StaleExpectedInfoset` (Infoset attendu obsolète / incohérent) |
| Registre AI-DFDL | [`upstream_defects.rs:L431-L439`](../src/tdml/upstream_defects.rs#L431-L439) |
| Override XML (vérifié) | `<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="comparison_operators_46a" root="e35a"
    model="comparisonOperators" description="Section 23 - DFDL Expressions - DFDL-23-068R1"
    roundTrip="twoPass">

    <tdml:document><![CDATA[2000-01-01T12:00:00,1999-12-31T23:00:00+00:00]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e35a>
          <dateTime1>2000-01-01T12:00:00</dateTime1>
          <dateTime2>1999-12-31T23:00:00+00:00</dateTime2>
          <oneLTtwo>true</oneLTtwo>
        </e35a>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XSD 1.0 Part 2 §3.2.7.4** (ordre partiel `xs:dateTime`) et **XPath 2.0 F&O §10.4.6** : comparer un `xs:dateTime` sans fuseau horaire (`2000-01-01T12:00:00`) à un `xs:dateTime` en UTC (`1999-12-31T23:00:00+00:00`) est indéterminé en XSD et se résout via le fuseau implicite UTC en XPath 2.0 : `2000-01-01T12:00:00Z < 1999-12-31T23:00:00Z` vaut **`false`**.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL évalue `<oneLTtwo>false</oneLTtwo>` en appliquant la comparaison XPath 2.0 §10.4.6 avec fuseau implicite UTC. L'infoset corrigé `override_expected_xml` est revérifié en round-trip par [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L547-L552).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Contrairement au test précédent `comparison_operators_46` (`e35`), qui déclare `dfdl:calendarTimeZone="UTC"`, `e35a` omet `calendarTimeZone`. Pourtant l'infoset attendu conserve `<oneLTtwo>true</oneLTtwo>`, ce qui est arithmétiquement faux (l'année 2000 n'est pas antérieure à 1999).

**Verdict :** Infoset attendu incohérent (contradiction avec XSD 1.0 §3.2.7.4 et XPath 2.0 §10.4.6).
