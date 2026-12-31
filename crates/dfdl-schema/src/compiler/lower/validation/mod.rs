//! Semantic validation passes performed during schema lowering.
//!
//! This module enforces DFDL static schema-definition constraints that cannot be
//! checked purely during XML parsing and instead require a resolved `XsdSchema`
//! symbol table, inherited in-scope namespace bindings, and parsed expression ASTs:
//!
//! 1. **Variable reference resolution** (`validate_schema_var_refs`): traverses
//!    global/document/named formats and the schema term graph reachable from the
//!    root element, verifying that every `dfdl:setVariable`,
//!    `dfdl:newVariableInstance`, and DFDL expression `$var` reference resolves to
//!    a declared variable or a predefined DFDL runtime variable namespace.
//! 2. **Simple-type enumeration subset validation**
//!    (`validate_simple_type_enumeration_subsets`): walks restriction chains of
//!    named simple types, rejecting cycles and ensuring derived `xs:enumeration`
//!    facets are subsets of the nearest ancestor restriction that defines
//!    enumerations.
//! 3. **Polymorphic reusable group expression validation**
//!    (`validate_polymorphic_group_expressions` and
//!    `validate_polymorphic_group_multiplicity`): inspects expressions inside
//!    reusable named `<xs:group>` definitions used at two or more call sites to
//!    reject path expressions whose target element resolves to inconsistent simple
//!    or complex types across sites, as well as unpredicated path steps that
//!    could target either a scalar (`maxOccurs == 1`) or array (`maxOccurs > 1` or
//!    `unbounded`) sibling depending on caller context.
//!
//! # Key Invariants
//!
//! - All recursive walks over named elements, complex types, simple-type
//!   restriction chains, and named model groups maintain either an explicit
//!   `visited` set keyed by `(namespace, local_name, kind_tag)` or a bounded
//!   `depth > 16` guard so cyclic schemas terminate without stack overflow.
//! - Namespace prefix lookups preserve innermost-wins lexical shadowing by
//!   scanning merged `(prefix, uri)` binding slices in reverse order (`rfind`).
//! - Expression syntax errors are not diagnosed here; unparseable expressions
//!   are skipped so expression-syntax diagnostics remain owned by their own pass.
//!
//! # Architecture & Pass Flow
//!
//! ```text
//! SchemaCompiler::lower
//!   ├── validate_schema_var_refs(schema, root_elem)
//!   │     ├── validate_store_vars (global_format, defined_formats, doc_formats)
//!   │     └── validate_term_vars  (root_elem -> refs, complex/simple types, groups)
//!   │           └── check_expr_vars (PropertySyntax -> parse_expr -> collect_ast_variables)
//!   ├── validate_simple_type_enumeration_subsets(schema)
//!   │     └── walks XsdType::Complex restriction chains with cycle detection
//!   └── validate_polymorphic_group_expressions(self, schema)
//!         ├── collect_sites_in_elem / collect_group_seq_expr_specs
//!         ├── resolve_path_at_site -> target_kind_of (type consistency)
//!         └── validate_polymorphic_group_multiplicity
//!               └── check_ast_for_ambiguous_steps (scalar vs array siblings)
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Simple-type derivation and facet restrictions
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — DFDL variables (`defineVariable`, `newVariableInstance`, `setVariable`)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) — Validation of DFDL schemas and property expressions
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — DFDL expression syntax and variable references
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Expression evaluation context and polymorphic path constraints
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Simple type restriction and enumeration facets

mod enum_subsets;
mod polymorphic_groups;
mod var_refs;

pub(crate) use self::enum_subsets::validate_simple_type_enumeration_subsets;
pub(crate) use self::polymorphic_groups::validate_polymorphic_group_expressions;
pub(crate) use self::var_refs::validate_schema_var_refs;
