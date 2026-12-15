//! Model group (`xs:sequence`, `xs:choice`, `xs:group`) parsing for [`super::ParserEngine`].
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193).

mod choice;
mod group_ref;
mod layer_exec;
mod sequence;
