//! ADEXP Parser Example
//!
//! Demonstrates parsing, validation, and XML infoset dumping of EUROCONTROL
//! ATS Data Exchange Presentation (ADEXP) messages specified in EUROCONTROL-SPEC-107.
//!
//! # Usage
//! ```bash
//! cargo run --example adexp_parse
//! ```

use dfdl_example::{
    compile_adexp_schema, infoset_to_xml, parse_adexp_message, parse_and_validate_adexp_message,
    AdexpMessageView, ExampleError,
};
use std::time::Instant;

fn main() -> Result<(), ExampleError> {
    println!("=== EUROCONTROL ADEXP DFDL Schema Parser Example ===");
    println!("Standard Reference: EUROCONTROL-SPEC-107 (Edition 3.4 / 4.0)\n");

    // 1. Compile ADEXP Schema
    println!("Compiling ADEXP DFDL Schema (root: AdexpMessage)...");
    let t0 = Instant::now();
    let schema = compile_adexp_schema(Some("AdexpMessage"))?;
    println!("Compiled schema in {:.2?}\n", t0.elapsed());

    // 2. Sample CASA SAM message from Annex E.3.2
    let sam_raw = r#"-TITLE SAM
-ARCID AMC101
-IFPLID AA12345678
-ADEP EGLL
-ADES LMML
-EOBD 170728
-EOBT 0945
-CTOT 1240
-REGUL LMMLA01
-TAXITIME 0020
-REGCAUSE WA 84"#;

    println!("--- Parsing Sample 1: CASA Slot Allocation Message (SAM) ---");
    println!("Raw message:\n{}\n", sam_raw);

    let doc_sam = parse_adexp_message(&schema, sam_raw.as_bytes())?;
    let view_sam = AdexpMessageView::from_infoset(&doc_sam).ok_or("Failed to construct view")?;

    println!("Extracted Summary:");
    println!("  Title:        {}", view_sam.title);
    println!(
        "  Callsign:     {}",
        view_sam.get_first("ARCID").unwrap_or("")
    );
    println!(
        "  Flight Plan:  {}",
        view_sam.get_first("IFPLID").unwrap_or("")
    );
    println!(
        "  Departure:    {}",
        view_sam.get_first("ADEP").unwrap_or("")
    );
    println!(
        "  Destination:  {}",
        view_sam.get_first("ADES").unwrap_or("")
    );
    println!(
        "  Date / EOBT:  {} / {}",
        view_sam.get_first("EOBD").unwrap_or(""),
        view_sam.get_first("EOBT").unwrap_or("")
    );
    println!(
        "  Target (CTOT):{}",
        view_sam.get_first("CTOT").unwrap_or("")
    );
    println!(
        "  Regulation:   {} (Cause: {})",
        view_sam.get_first("REGUL").unwrap_or(""),
        view_sam.get_first("REGCAUSE").unwrap_or("")
    );
    println!("  Total Fields: {}\n", view_sam.fields.len());

    // 3. Sample CCAMS CAM message from Annex E.7.3
    let cam_raw = r#"-TITLE CAM
-FAC EHAAZQZX
-ARCID KLM123
-ADEP EHAM
-ADES EGLL
-EOBT 1340
-EOBD 071007
-SSRCODE A7041
-TIMESTAMP 103245"#;

    println!("--- Parsing Sample 2: SSR Code Allocation Management (CAM) ---");
    let doc_cam = parse_adexp_message(&schema, cam_raw.as_bytes())?;
    let view_cam = AdexpMessageView::from_infoset(&doc_cam).ok_or("Failed to construct view")?;

    println!("Extracted Summary:");
    println!("  Title:        {}", view_cam.title);
    println!(
        "  Facility:     {}",
        view_cam.get_first("FAC").unwrap_or("")
    );
    println!(
        "  Callsign:     {}",
        view_cam.get_first("ARCID").unwrap_or("")
    );
    println!(
        "  Route:        {} -> {}",
        view_cam.get_first("ADEP").unwrap_or(""),
        view_cam.get_first("ADES").unwrap_or("")
    );
    println!(
        "  SSR Code:     {}",
        view_cam.get_first("SSRCODE").unwrap_or("")
    );
    println!(
        "  Timestamp:    {}\n",
        view_cam.get_first("TIMESTAMP").unwrap_or("")
    );

    // 4. Tag Occurrence Validation
    println!("--- Tag Occurrence Validation ---");
    view_sam.validate_occurrences()?;
    println!("  SAM tag occurrences: PASSED (all single-occurrence fields occur <= 1)");
    view_sam.validate_for_title()?;
    println!("  SAM mandatory fields check: PASSED (CTOT, REGUL, EOBD, EOBT present)\n");

    // 5. Demonstrate detection and rejection of unexpected multiple occurrences
    println!("--- Testing Detection of Unexpected Multiple Tag Occurrences ---");
    let duplicate_arcid_msg = r#"-TITLE SAM
-ARCID AMC101
-ARCID AMC999
-ADEP EGLL
-ADES LMML"#;
    println!(
        "Message with invalid duplicate -ARCID tag:\n{}",
        duplicate_arcid_msg
    );
    match parse_and_validate_adexp_message(&schema, duplicate_arcid_msg.as_bytes()) {
        Ok(_) => {
            return Err(ExampleError::Message(String::from(
                "Expected unexpected multiple occurrence error, but message passed!",
            )));
        }
        Err(e) => println!("  Caught expected occurrence violation: {}\n", e),
    }

    // 6. XML Infoset Output
    println!("--- XML Infoset Representation (SAM Message) ---");
    let xml = infoset_to_xml(&doc_sam);
    println!("{}", xml);

    println!("=== All ADEXP operations completed successfully ===");
    Ok(())
}
