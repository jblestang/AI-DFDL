//! Model group (`xs:sequence`, `xs:choice`, `xs:group`) parsing for [`super::ParserEngine`].
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193).

mod choice;
mod group_ref;
mod layer_exec;
mod sequence;

use dfdl_core::error::DFDLResult;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::AlignmentKind;

use super::ParserEngine;

impl<'a> ParserEngine<'a> {
    /// Matches a model group's own terminator with DFDL §12.1.3 / §12.2 MTA and `bitOrder`
    /// ordering, rolling back alignment padding if an empty-token alternative matched zero bits.
    ///
    /// Shared between `xs:choice` and `xs:group` references so framing order stays unified.
    pub(super) fn match_group_terminator_with_mta(
        &mut self,
        term: &SemanticTerm,
        t: &str,
    ) -> DFDLResult<()> {
        // Skip alignment/bit-order checks when the terminator only contains empty tokens.
        let term_is_empty = Self::is_empty_only_delimiter(t);
        // Checkpoint prior to MTA so zero-bit matches undo any alignment skip.
        let pre_mta_cp = self.reader.checkpoint();
        if !term_is_empty {
            let enc = self.eff_encoding_sir(term);
            // Apply automatic MTA before switching `bitOrder`, or check manual alignment
            // after switching `bitOrder`, matching DFDL §12.1.3 / §12.2 framing order.
            if term.framing.alignment_kind == AlignmentKind::Automatic {
                self.align_mandatory_text(&enc)?;
            }
            self.ensure_bit_order(term.framing.bit_order)?;
            if term.framing.alignment_kind == AlignmentKind::Manual {
                self.check_mandatory_alignment(&enc)?;
            }
        }
        // Record post-MTA position to detect whether `match_own_terminator` consumed bits.
        let post_mta_pos = self.reader.position().0;
        self.match_own_terminator(t)?;
        // Roll back MTA padding if a non-empty-only terminator list matched an empty
        // token (e.g., `%ES;`) without advancing the stream cursor.
        if !term_is_empty && self.reader.position().0 == post_mta_pos {
            let _ = self.reader.rollback(pre_mta_cp);
        }
        Ok(())
    }
}
