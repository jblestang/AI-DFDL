# `variableWidthComplexType` (`section00/general/testUnparserGeneral.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `variableWidthComplexType` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/testUnparserGeneral.tdml`](../../tests/daffodil/section00/general/testUnparserGeneral.tdml#L250-L267) (lines 250–267) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1287-L1295`](../../src/tdml/upstream_defects.rs#L1287-L1295) |

## Upstream TDML Excerpt

```xml
  <tdml:unparserTestCase name="variableWidthComplexType" root="e2" model="utf8Chars">
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e2>
          <ex:e>&#xE001;&#xE002;&#xE003;</ex:e>
        </ex:e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>

    <tdml:errors>
      <tdml:error>Runtime Schema Definition Error</tdml:error>
      <tdml:error>Variable width character</tdml:error>
      <tdml:error>lengthKind 'explicit'</tdml:error>
      <tdml:error>lengthUnits 'characters'</tdml:error>
      <tdml:error>not supported</tdml:error>
      <tdml:error>complex types</tdml:error>
    </tdml:errors>
  </tdml:unparserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.3** permits `dfdl:lengthKind="explicit"` with `dfdl:lengthUnits="characters"` on a complex element using a variable-width encoding (UTF-8).

## 2. What Our Implementation Does Today

AI-DFDL implements transactional scratch-buffer character counting in [`crates/dfdl-unparser/src/element/complex.rs`](../../../dfdl-unparser/src/element/complex.rs#L60-L277) and losslessly round-trips back to the expected infoset.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`testUnparserGeneral.tdml:250` expected Apache Daffodil's *NYI* RSDE for explicit UTF-8 character lengths on complex types. Because AI-DFDL implements GFD.240 §12.3.3, this case now succeeds normatively.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL implements GFD.240 §12.3.3).
