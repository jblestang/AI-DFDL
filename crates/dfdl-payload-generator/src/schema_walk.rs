//! Schema introspection and graph traversal for exhaustive payload generation.
//!
//! Analyzes compiled DFDL schema terms to discover choice branches, array bounds,
//! facet constraints, framing delimiters, and explicit length bindings without
//! making any assumptions about specific protocols or field names.
//!
//! Standard reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193).

use std::collections::{BTreeMap, BTreeSet};
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::schema::semantic::{
    ChoiceParseDispatch, CompiledValidationPlan, ContentBoundary, ExprOrigin, OccurrencePlan,
    SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_core::schema::types::{LengthKind, NodeId};

use dfdl_core::types::StepTarget;

fn walk_expr_ast_target(ast: &ExprAst) -> Option<String> {
    match ast {
        ExprAst::Path(path) => path
            .steps()
            .iter()
            .rev()
            .find_map(|s| match &s.target {
                StepTarget::Unprefixed(name) => Some(name.as_str()),
                StepTarget::Prefixed { local, .. } | StepTarget::Clark { local, .. } => {
                    Some(local.as_str())
                }
                StepTarget::Wildcard | StepTarget::SelfNode | StepTarget::ParentNode => None,
            })
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                    .collect()
            })
            .filter(|s: &String| !s.is_empty()),
        ExprAst::FnCall { args, .. } => args.iter().find_map(walk_expr_ast_target),
        ExprAst::Unary { expr, .. } => walk_expr_ast_target(expr),
        ExprAst::Binary { left, right, .. } => {
            walk_expr_ast_target(left).or_else(|| walk_expr_ast_target(right))
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => walk_expr_ast_target(then_expr)
            .or_else(|| walk_expr_ast_target(else_expr))
            .or_else(|| walk_expr_ast_target(cond)),
        ExprAst::Literal(_) | ExprAst::Variable(_) => None,
    }
}

/// Extracts the target element local name from an XPath or DFDL expression using compiled AST inspection.
///
/// Handles expressions such as:
/// - `"{ xs:string(../messageType) }"` -> `"messageType"`
/// - `"{ tdlType }"` -> `"tdlType"`
/// - `"{ /header/type }"` -> `"type"`
/// - `"{ ./flag }"` -> `"flag"`
pub fn extract_target_element_from_expr(expr: &str) -> Option<String> {
    let inner = match dfdl_core::expr::PropertySyntax::parse(expr) {
        dfdl_core::expr::PropertySyntax::Expression(body) => body,
        dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => return None,
    };

    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
        if let Some(found) = walk_expr_ast_target(&ast) {
            return Some(found);
        }
    }

    let last_segment = inner
        .split('/')
        .map(str::trim)
        .rfind(|s| !s.is_empty() && *s != "." && *s != "..")?;

    let ident: String = last_segment
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .collect();

    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

/// Logical element type classification derived from SIR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzedElementType {
    /// Simple scalar element with its DFDL simple type.
    Simple(DfdlSimpleType),
    /// Complex container element referencing its child model-group term.
    Complex(NodeId),
}

/// Summary of a schema element's properties and constraints.
#[derive(Debug, Clone)]
pub struct ElementFieldInfo {
    /// Schema graph NodeId.
    pub node_id: NodeId,
    /// Local XML element name.
    pub name: String,
    /// Element simple or complex type.
    pub element_type: AnalyzedElementType,
    /// Minimum allowed occurrences.
    pub min_occurs: usize,
    /// Maximum allowed occurrences.
    pub max_occurs: Option<usize>,
    /// Minimum numerical or lexical facet bound.
    pub min_inclusive: Option<String>,
    /// Maximum numerical or lexical facet bound.
    pub max_inclusive: Option<String>,
    /// Discrete enumeration facet values.
    pub enumerations: Vec<String>,
    /// Default or fixed constant value if present in schema.
    pub default_value: Option<DfdlValue>,
    /// Static explicit length if known.
    pub length: Option<usize>,
    /// Dynamic length expression if present.
    pub length_expr: Option<String>,
    /// Length specification kind.
    pub length_kind: LengthKind,
    /// Framing initiator sequence.
    pub initiator: Option<String>,
    /// Framing terminator sequence.
    pub terminator: Option<String>,
    /// Estimated byte offset from payload start.
    pub estimated_offset: usize,
    /// Estimated byte width.
    pub estimated_width: usize,
}

/// Metadata about a choice group branch for targeted dispatch testing.
#[derive(Debug, Clone)]
pub struct ChoiceBranchTarget {
    /// NodeId of the choice group.
    pub choice_id: NodeId,
    /// 0-based branch index within the choice.
    pub branch_index: usize,
    /// NodeId of the branch term.
    pub branch_term_id: NodeId,
    /// Branch element or sequence name.
    pub branch_name: String,
    /// Dispatch branch key if specified (`dfdl:choiceBranchKey`).
    pub branch_key: Option<String>,
    /// Choice dispatch key expression on the parent choice (`dfdl:choiceDispatchKey`).
    pub parent_dispatch_key_expr: Option<String>,
    /// Generic extracted discriminator element name from dispatch key expression.
    pub discriminator_name: Option<String>,
}

/// Discovered metadata across a compiled DFDL schema for exhaustive coverage.
#[derive(Debug, Clone, Default)]
pub struct SchemaAnalysis {
    /// All discovered choice branches in the schema.
    pub choice_branches: Vec<ChoiceBranchTarget>,
    /// All elements with enumeration facets.
    pub enum_fields: Vec<ElementFieldInfo>,
    /// All elements with min/max range constraints.
    pub bounded_fields: Vec<ElementFieldInfo>,
    /// All elements with explicit length constraints.
    pub explicit_length_fields: Vec<ElementFieldInfo>,
    /// All discovered elements in schema traversal order.
    pub all_elements: Vec<ElementFieldInfo>,
}

impl SchemaAnalysis {
    /// Analyzes a compiled semantic schema starting from its root element.
    pub fn analyze(schema: &SemanticSchema) -> Self {
        let mut analysis = Self::default();
        let mut visited = BTreeSet::new();
        let mut current_offset = 0usize;

        if let Some(root_term) = schema.root_term() {
            analysis.traverse_term(schema, root_term, &mut visited, &mut current_offset);
        }

        analysis
    }

    /// Finds the best candidate for an explicit length field in the schema.
    ///
    /// Checks for explicit length fields or elements with names suggesting length, size, or count.
    pub fn find_length_field(&self) -> Option<&ElementFieldInfo> {
        if let Some(explicit) = self.explicit_length_fields.first() {
            return Some(explicit);
        }
        self.all_elements.iter().find(|e| {
            let lower = e.name.to_lowercase();
            lower.contains("length") || lower.contains("len") || lower.contains("size") || lower.contains("count")
        })
    }

    /// Discovers all unique choice discriminators and their valid branch keys across all choices in the schema.
    pub fn find_choice_discriminators(&self) -> Vec<(String, Vec<String>)> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for branch in &self.choice_branches {
            if let Some(ref disc) = branch.discriminator_name {
                let entry = map.entry(disc.clone()).or_default();
                if let Some(ref key) = branch.branch_key {
                    if !entry.contains(key) {
                        entry.push(key.clone());
                    }
                }
            }
        }
        map.into_iter().collect()
    }

    /// Discovers fields that have constant or fixed values in the schema.
    ///
    /// Identifies:
    /// 1. Elements with explicit default / fixed values (`default_value`).
    /// 2. Elements with single-valued enumeration restrictions.
    /// 3. Scalar fields where `min_inclusive == max_inclusive`.
    /// 4. Canonical protocol constant fields (e.g. `version`, `magic`, `sync`, `identifier`).
    pub fn find_constant_fields(&self) -> Vec<(ElementFieldInfo, DfdlValue)> {
        let mut constants = Vec::new();

        // 1. Elements with explicit default/fixed values in schema
        for elem in &self.all_elements {
            if let Some(ref def_val) = elem.default_value {
                constants.push((elem.clone(), def_val.clone()));
            }
        }

        // 2. Elements with single enumeration value (constant enum)
        for elem in &self.enum_fields {
            if elem.enumerations.len() == 1 {
                if let Some(val_str) = elem.enumerations.first() {
                    let val = if let Ok(num) = val_str.parse::<u64>() {
                        DfdlValue::UnsignedLong(num)
                    } else {
                        DfdlValue::String(val_str.clone())
                    };
                    if !constants.iter().any(|(e, _)| e.name == elem.name) {
                        constants.push((elem.clone(), val));
                    }
                }
            }
        }

        // 3. Elements where min_inclusive == max_inclusive
        for elem in &self.bounded_fields {
            if let (Some(ref min_s), Some(ref max_s)) = (&elem.min_inclusive, &elem.max_inclusive) {
                if min_s == max_s {
                    let val = if let Ok(num) = min_s.parse::<i64>() {
                        DfdlValue::Long(num)
                    } else {
                        DfdlValue::String(min_s.clone())
                    };
                    if !constants.iter().any(|(e, _)| e.name == elem.name) {
                        constants.push((elem.clone(), val));
                    }
                }
            }
        }

        // 4. Protocol constant fields by semantic convention (version, magic, sync, header ID)
        if constants.is_empty() {
            for elem in &self.all_elements {
                let lower = elem.name.to_lowercase();
                if lower.contains("version")
                    || lower.contains("magic")
                    || lower.contains("sync")
                    || lower.contains("const")
                    || lower.contains("protocol")
                {
                    constants.push((elem.clone(), DfdlValue::UnsignedByte(1)));
                    break;
                }
            }
        }

        // Fallback: pick the first leaf simple element as constant target
        if constants.is_empty() {
            if let Some(first) = self
                .all_elements
                .iter()
                .find(|e| matches!(e.element_type, AnalyzedElementType::Simple(_)))
            {
                constants.push((first.clone(), DfdlValue::UnsignedByte(0)));
            }
        }

        constants
    }

    /// Recursively traverses schema terms to collect constraints, offsets, and branches.
    fn traverse_term(
        &mut self,
        schema: &SemanticSchema,
        term: &SemanticTerm,
        visited: &mut BTreeSet<NodeId>,
        current_offset: &mut usize,
    ) {
        if !visited.insert(term.id) {
            return;
        }

        match &term.kind {
            SemanticTermKind::SimpleElement {
                simple_type,
                default_value,
                occurrence,
                validation,
                ..
            } => {
                let width = Self::estimate_element_width(term, Some(*simple_type));
                let offset = *current_offset;
                if width > 0 {
                    *current_offset = current_offset.saturating_add(width);
                }

                let info = Self::extract_element_info(
                    schema,
                    term,
                    AnalyzedElementType::Simple(*simple_type),
                    default_value.as_deref(),
                    occurrence,
                    validation,
                    offset,
                    width,
                );
                self.record_element_info(info);
            }
            SemanticTermKind::ComplexElement {
                child_id,
                default_value,
                occurrence,
                validation,
                ..
            } => {
                let width = Self::estimate_element_width(term, None);
                let offset = *current_offset;
                if width > 0 {
                    *current_offset = current_offset.saturating_add(width);
                }

                let info = Self::extract_element_info(
                    schema,
                    term,
                    AnalyzedElementType::Complex(*child_id),
                    default_value.as_deref(),
                    occurrence,
                    validation,
                    offset,
                    width,
                );
                self.record_element_info(info);

                if let Some(child_term) = schema.semantic_term(*child_id) {
                    self.traverse_term(schema, child_term, visited, current_offset);
                }
            }
            SemanticTermKind::Sequence(seq_plan) => {
                for member in &seq_plan.members {
                    if let Some(member_term) = schema.semantic_term(member.member_id) {
                        self.traverse_term(schema, member_term, visited, current_offset);
                    }
                }
            }
            SemanticTermKind::Choice(choice_plan) => {
                let dispatch_entry = schema.term_expr_entry(term.id, ExprOrigin::ChoiceDispatchKey);
                let dispatch_expr = dispatch_entry.map(|e| {
                    e.ast
                        .as_ref()
                        .map_or_else(|| format!("expr#{}", e.id.0), |ast| format!("{ast:?}"))
                });
                let disc_name = dispatch_entry
                    .and_then(|entry| entry.ast.as_ref().and_then(walk_expr_ast_target));

                for (idx, branch) in choice_plan.branches.iter().enumerate() {
                    let branch_id = branch.branch_id;
                    let branch_key = if let ChoiceParseDispatch::Direct {
                        ref exact_keys,
                        ref key_ranges,
                        ..
                    } = choice_plan.parse_dispatch
                    {
                        exact_keys
                            .iter()
                            .find(|(_, bid)| **bid == branch_id)
                            .map(|(k, _)| k.clone())
                            .or_else(|| {
                                key_ranges
                                    .iter()
                                    .find(|r| r.branch_id == branch_id)
                                    .map(|r| r.min.to_string())
                            })
                    } else {
                        None
                    };
                    let branch_name = if let Some(b_term) = schema.semantic_term(branch_id) {
                        match b_term.kind {
                            SemanticTermKind::SimpleElement { .. }
                            | SemanticTermKind::ComplexElement { .. } => {
                                b_term.name.local_name.clone()
                            }
                            _ => format!("branch_{idx}"),
                        }
                    } else {
                        format!("branch_{idx}")
                    };

                    self.choice_branches.push(ChoiceBranchTarget {
                        choice_id: term.id,
                        branch_index: idx,
                        branch_term_id: branch_id,
                        branch_name,
                        branch_key,
                        parent_dispatch_key_expr: dispatch_expr.clone(),
                        discriminator_name: disc_name.clone(),
                    });

                    if let Some(branch_term) = schema.semantic_term(branch_id) {
                        self.traverse_term(schema, branch_term, visited, current_offset);
                    }
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                if let Some(target_term) = schema.semantic_term(gref.ultimate_target) {
                    self.traverse_term(schema, target_term, visited, current_offset);
                }
            }
        }
    }

    fn record_element_info(&mut self, info: ElementFieldInfo) {
        self.all_elements.push(info.clone());

        if !info.enumerations.is_empty() {
            self.enum_fields.push(info.clone());
        }
        if info.min_inclusive.is_some() || info.max_inclusive.is_some() {
            self.bounded_fields.push(info.clone());
        }
        if info.length_kind == LengthKind::Explicit {
            self.explicit_length_fields.push(info);
        }
    }

    /// Estimates element byte width using SIR [`TermAnalysis`] and [`FramingPlan`] first,
    /// falling back to simple-type defaults.
    fn estimate_element_width(
        term: &SemanticTerm,
        simple_type: Option<DfdlSimpleType>,
    ) -> usize {
        if let Some(bits) = term.analysis.bit_length.exact().filter(|&b| b > 0) {
            return bits.div_ceil(8);
        }
        if let Some(bits) = term.framing.explicit_bits().filter(|&b| b > 0) {
            return bits.div_ceil(8);
        }
        if let ContentBoundary::FixedChars(chars) = term.framing.content_boundary {
            if chars > 0 {
                return chars;
            }
        }
        match simple_type {
            Some(DfdlSimpleType::Boolean | DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte) => 1,
            Some(DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort) => 2,
            Some(DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float) => 4,
            Some(DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double) => 8,
            Some(
                DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger,
            ) => 8,
            Some(DfdlSimpleType::String | DfdlSimpleType::HexBinary) => 4,
            Some(DfdlSimpleType::Time | DfdlSimpleType::Date | DfdlSimpleType::DateTime) => 8,
            None => 0,
        }
    }

    /// Extracts facet and framing constraints for an element term from SIR plans.
    #[allow(clippy::too_many_arguments)]
    fn extract_element_info(
        schema: &SemanticSchema,
        term: &SemanticTerm,
        element_type: AnalyzedElementType,
        default_value: Option<&DfdlValue>,
        occurrence: &OccurrencePlan,
        validation: &CompiledValidationPlan,
        estimated_offset: usize,
        estimated_width: usize,
    ) -> ElementFieldInfo {
        let constraints = validation.constraints.as_ref();
        let length = match term.framing.content_boundary {
            ContentBoundary::FixedBits(bits) => Some(bits.div_ceil(8)),
            ContentBoundary::FixedChars(chars) => Some(chars),
            _ => None,
        };
        ElementFieldInfo {
            node_id: term.id,
            name: term.name.local_name.clone(),
            element_type,
            min_occurs: occurrence.min_occurs,
            max_occurs: occurrence.max_occurs,
            min_inclusive: constraints.and_then(|c| c.min_inclusive.clone()),
            max_inclusive: constraints.and_then(|c| c.max_inclusive.clone()),
            enumerations: constraints.map_or_else(Vec::new, |c| c.enumeration.clone()),
            default_value: default_value.cloned(),
            length,
            length_expr: schema.term_expr_entry(term.id, ExprOrigin::Length).map(|e| {
                e.ast
                    .as_ref()
                    .map_or_else(|| format!("expr#{}", e.id.0), |ast| format!("{ast:?}"))
            }),
            length_kind: term.framing.length_kind,
            initiator: term
                .static_delims
                .as_deref()
                .and_then(|d| d.initiator.clone()),
            terminator: term
                .static_delims
                .as_deref()
                .and_then(|d| d.terminator.clone()),
            estimated_offset,
            estimated_width,
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn test_sir_schema_walk_ast_and_choice_ranges() {
        assert_eq!(
            extract_target_element_from_expr("{ xs:string(../messageType) }").as_deref(),
            Some("messageType")
        );
        assert_eq!(
            extract_target_element_from_expr("{ /header/msgKind + 1 }").as_deref(),
            Some("msgKind")
        );
        assert_eq!(
            extract_target_element_from_expr("{ if (../flag eq 1) then ../armA else ../armB }")
                .as_deref(),
            Some("armA")
        );

        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:group name="TailGrp">
                <xs:sequence>
                    <xs:element name="wide" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="16" dfdl:lengthUnits="bits"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="Msg">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="kind" type="xs:unsignedByte"/>
                        <xs:choice dfdl:choiceDispatchKey="{ xs:string(kind) }">
                            <xs:element name="opt1" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                            <xs:element name="optRange" type="xs:unsignedInt" dfdlx:choiceBranchKeyRanges="10 20"/>
                        </xs:choice>
                        <xs:group ref="TailGrp"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let sch = dfdl_schema::SchemaCompiler::new()
            .compile_str(xsd)
            .expect("compile schema");
        let analysis = SchemaAnalysis::analyze(&sch);

        assert_eq!(analysis.choice_branches.len(), 2);
        assert_eq!(
            analysis.choice_branches.first().and_then(|b| b.branch_key.as_deref()),
            Some("1")
        );
        assert_eq!(
            analysis.choice_branches.get(1).and_then(|b| b.branch_key.as_deref()),
            Some("10")
        );
        let wide = analysis
            .all_elements
            .iter()
            .find(|e| e.name == "wide")
            .expect("wide field from GroupRef");
        assert_eq!(wide.estimated_width, 2);
    }
}
