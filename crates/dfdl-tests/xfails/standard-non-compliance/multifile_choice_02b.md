# `multifile_choice_02b` (`section06/namespaces/namespaces.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `multifile_choice_02b` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L352-L359) (lines 352–359) |
| Classification | `EmptyExpectedInfoset` (Empty expected infoset (`<tdml:dfdlInfoset/>`)) |
| AI-DFDL Registry | [`upstream_defects.rs:L609-L617`](../../src/tdml/upstream_defects.rs#L609-L617) |

## Upstream TDML Excerpt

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

## 1. Our Understanding of the Standard

A `<tdml:infoset>` assertion must declare the expected root element; an empty `<tdml:dfdlInfoset></tdml:dfdlInfoset>` container would make comparison vacuous.

## 2. What Our Implementation Does Today

AI-DFDL parses `remote01:123` without error; [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L721) detects the empty expected infoset and refuses to count it as a silent pass (`xfailed`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`namespaces.tdml:352` literally declares `<tdml:infoset><tdml:dfdlInfoset></tdml:dfdlInfoset></tdml:infoset>` with no expected elements.

**Verdict:** Incomplete upstream TDML fixture (empty expected infoset).
