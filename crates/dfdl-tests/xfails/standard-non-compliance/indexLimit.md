# `indexLimit` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `indexLimit` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L3604-L3621) (lines 3604–3621) |
| Classification | `MissingFixture` (Schema or data file missing from upstream repository) |
| AI-DFDL Registry | [`upstream_defects.rs:L330-L338`](../../src/tdml/upstream_defects.rs#L330-L338) |
| Verified Substring | `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="indexLimit" model="csv_mod_hidden.dfdl.xsd" root="file"
    description="Section 23 - Uses of Expression Language - DFDL-23-003R">
    <tdml:document>
      <tdml:documentPart type="file">csv_1.6m</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <file>
          <header>
            <title>last</title>
            <title>first</title>
            <title>sigil</title>
          </header>
          <scoop>lannister</scoop>
        </file>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

Indexing-limit test targeting a 1.6 MB CSV fixture (`expressions.tdml:3604`).

## 2. What Our Implementation Does Today

Schema loading fails cleanly on the missing resource (`Schema file 'csv_mod_hidden.dfdl.xsd' was not found`). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L330-L338)) strictly checks the suite suffix (`section23/dfdl_expressions/expressions.tdml`), the error kind (`None`), and the exact diagnostic substring `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Both the external schema `csv_mod_hidden.dfdl.xsd` and data file `csv_1.6m` are **absent** from the upstream test repository snapshot vendored here.

**Verdict:** Missing external fixture in upstream repository.
