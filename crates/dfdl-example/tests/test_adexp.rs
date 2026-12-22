//! Integration tests for EUROCONTROL ADEXP (ATS Data Exchange Presentation)
//! protocol DFDL parsing and schema validation across all normative/informative
//! standard examples from EUROCONTROL-SPEC-107 (Edition 3.4).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_example::{
    compile_adexp_schema, infoset_to_xml, parse_adexp_message, parse_and_validate_adexp_message,
    AdexpMessageView, AdexpOccurrenceError,
};

// =========================================================================
// Authentic Eurocontrol Specification (EUROCONTROL-SPEC-107) Raw Messages
// =========================================================================

/// Standard EUROCONTROL ADEXP example: IFPL_ANNEX_E
pub const IFPL_ANNEX_E: &str = r###"-TITLE IFPL
-BEGIN ADDR
-FAC CFMUTACT
-FAC EGZYTTTE
-FAC EGTTZGZP
-FAC EGZYCCTE
-FAC EIAAYVYX
-FAC EIDWZPZX
-FAC EIDWZQZX
-FAC EHAAZQLR
-FAC EHAAZQZX
-FAC EGZYADEX
-FAC EGZYTTFO
-FAC EGZYTTAD
-FAC EGZYPXAD
-FAC EGZYPXFO
-END ADDR
-ADEP EIDW
-ADES EHAM
-AOARCID EIN





-AOOPR EIN
-ARCID EIN60T
-ARCTYP A320
-CEQPT SDE2E3FGHIJ1RWXY
-EOBD 170728
-EOBT 0920
-FILTIM 272031
-IFPLID AT00424641
-ORGNID EINAOCC
-ORIGIN -NETWORKTYPE AFTN -FAC EIDWEINU
-SEQPT L
-WKTRC M
-ARCADDR 4CA5C8
-IFP MODESASP
-OPR EIN
-PBN A1B1D1L1S2
-REG EIDVE
-RMK TCAS
-RVR 075
-SEL EHPR
-SRC FPL
-TTLEET 0053
-RFL F350
-SPEED N0433
-FLTRUL I
-FLTTYP S
-ROUTE N0433F350 LIFFY5A LIFFY UL975 WAL M16 DOLAS L603 LAMSO
-ALTRNT1 EHRD
-EETFIR EGTT 0008
-EETFIR EHAA 0042
-BEGIN RTEPTS
-PT -PTID EIDW -FL F002 -ETO 170728093200
-PT -PTID OE -FL F050 -ETO 170728093402
-PT -PTID DUB -FL F089 -ETO 170728093521
-PT -PTID LIFFY -FL F194 -ETO 170728094000
-PT -PTID IDEXA -FL F222 -ETO 170728094145
-PT -PTID GINIS -FL F243 -ETO 170728094319
-PT -PTID NATKO -FL F256 -ETO 170728094427
-PT -PTID LYNAS -FL F273 -ETO 170728094556
-PT -PTID ROLEX -FL F280 -ETO 170728094741
-PT -PTID OSLOR -FL F295 -ETO 170728094855
-PT -PTID MALUD -FL F301 -ETO 170728094926
-PT -PTID EMLIP -FL F314 -ETO 170728095040
-PT -PTID WAL -FL F326 -ETO 170728095146
-PT -PTID MCT -FL F350 -ETO 170728095603
-PT -PTID XAPOS -FL F350 -ETO 170728095916
-PT -PTID NAPEX -FL F350 -ETO 170728100309
-PT -PTID DOLAS -FL F350 -ETO 170728101239
-PT -PTID ENITO -FL F294 -ETO 170728102005




-PT -PTID DIBAL -FL F290 -ETO 170728102014
-PT -PTID BUKUT -FL F252 -ETO 170728102149
-PT -PTID LAMSO -FL F227 -ETO 170728102251
-PT -PTID ETPOS -FL F164 -ETO 170728102540
-PT -PTID SUGOL -FL F090 -ETO 170728102913
-PT -PTID *SPL -FL F007 -ETO 170728103744
-PT -PTID EHAM -FL F000 -ETO 170728103838
-END RTEPTS
-SID LIFFY5A
-ATSRT UL975 LIFFY WAL
-ATSRT M16 WAL DOLAS
-ATSRT L603 DOLAS LAMSO"###;

/// Standard EUROCONTROL ADEXP example: SAM_ANNEX_E
pub const SAM_ANNEX_E: &str = r###"-TITLE SAM
-ARCID AMC101
-IFPLID AA12345678
-ADEP EGLL
-ADES LMML
-EOBD 170728
-EOBT 0945
-CTOT 1240
-REGUL LMMLA01
-TAXITIME 0020
-REGCAUSE WA 84"###;

/// Standard EUROCONTROL ADEXP example: HOP_ANNEX_E
pub const HOP_ANNEX_E: &str = r###"-TITLE HOP -REFDATA -SENDER -FAC L -RECVR -FAC E -SEQNUM 030 -ARCID
AMM253
-CFL -FL F190 -ASPEED N0420 -RATE D25 -DCT BEN STN"###;

/// Standard EUROCONTROL ADEXP example: ACT_ANNEX_E
pub const ACT_ANNEX_E: &str = r###"-TITLE ACT -REFDATA -SENDER -FAC E -RECVR -FAC L -SEQNUM 005 -ARCID
AMM253
-SSRCODE A7041 -ADEP LMML -COORDATA -PTID BNE -TO 1226 -TFL F350
-ADES EGBB -ARCTYP B757 -ROUTE N0480F390 UB4 BNE UB4 BPK UB3 HON"###;

/// Standard EUROCONTROL ADEXP example: XRQ_ANNEX_E
pub const XRQ_ANNEX_E: &str = r###"-TITLE XRQ -REFDATA -SENDER -FAC EBSZZXZQ -RECVR -FAC EBBUZXZQ
-SEQNUM 012 -ARCID DEUCE22 -SSRCODE A1240 -ARCTYP F111 -SECTOR SOUTH
-BEGIN RTEPTS
-PT -PTID GEO01 -TO 1630 -FL F250
-PT -PTID GEO02 -TO 1631 -FL F250
-END RTEPTS
-GEO -GEOID GEO01 -LATTD 500000N -LONGTD 0051000E
-GEO -GEOID GEO02 -LATTD 500000N -LONGTD 0051500E"###;

/// Standard EUROCONTROL ADEXP example: ACP_ANNEX_E
pub const ACP_ANNEX_E: &str = r###"-TITLE ACP -REFDATA -SENDER -FAC EBBUZXZQ -RECVR -FAC EBSZZXZQ
-SEQNUM 014 -MSGREF -SENDER -FAC EBSZZXZQ -RECVR -FAC EBBUZXZQ
-SEQNUM 012"###;

/// Standard EUROCONTROL ADEXP example: CRAM_ANNEX_E
pub const CRAM_ANNEX_E: &str = r###"-TITLE CRAM -PART -NUM 001 -LASTNUM 010
-FILTIME 281353 -MESVALPERIOD 199803290600 1998703300600
-BEGIN LACDR
-AIRROUTE -NUM 001 -REFATSRTE UA23 ELVAR LP BEJ LP
-FLBLOCK -FL F245 -FL F255 -VALPERIOD 199803290600 199803300600
-AIRROUTE -NUM 002 -REFATSRTE UA44 ESP LP BEJ LP
-FLBLOCK -FL F245 -FL F255 -VALPERIOD 199803290600 199803290730
-AIRROUTE -NUM 003 -REFATSRTE UA44 ESP LP BEJ LP
-FLBLOCK -FL F245 -FL F255 -VALPERIOD 199803291830 199803300600
-AIRROUTE -NUM 004 -REFATSRTE A44 ESP LP BEJ LP
-FLBLOCK -FL F105 -FL F245 -VALPERIOD 199803290600 199803290730
-AIRROUTE -NUM 005 -REFATSRTE A44 ESP LP BEJ LP
-FLBLOCK -FL F105 -FL F245 -VALPERIOD 199803291830 199803300600
-AIRROUTE -NUM 006 -REFATSRTE A44 BEJ LP ROSAL LP
-FLBLOCK -FL F105 -FL F245 -VALPERIOD 199803292030 199803300530
-AIRROUTE -NUM 007 -REFATSRTE UA57 FFM ED DIK EL
-FLBLOCK -FL F250 -FL F450 -VALPERIOD 199803290700 199803291330
-END LACDR"###;

/// Standard EUROCONTROL ADEXP example: IAFP_ANNEX_E
pub const IAFP_ANNEX_E: &str = r###"-TITLE IAFP
-ADEP KJFK
-ADES EGPF
-ARCID AAL176
-ARCTYP B763
-CEQPT SXGJ1J2DHIRY
-PBN A1B2
-EOBT 2300
-SEQPT S
-WKTRC M
-ROUTE N0447F330 TIR UN580 GOW
-ESTDATA -PTID TIR -ETO 000409050500 -FL F330
-TTLEET 0045"###;

/// Standard EUROCONTROL ADEXP example: FSA_DEP_ANNEX_E
pub const FSA_DEP_ANNEX_E: &str = r###"-TITLE FSA
-IFPLID AA66093592
-ARCID AAB535
-ARCTYP C25A
-ADEP LSGS
-EOBT 1350
-EOBD 170724
-POSITION -ADID LSGS -TO 1400
-ADES LFPB"###;

/// Standard EUROCONTROL ADEXP example: FSA_ENROUTE_GEO_ANNEX_E
pub const FSA_ENROUTE_GEO_ANNEX_E: &str = r###"-TITLE FSA
-ARCID EZY35YG
-ARCTYP A319
-ADEP EGPF
-EOBT 0825
-EOBD 170724
-POSITION -PTID NENEM -TO 1022 -FL F370
-ADES LEAL
-FURTHRTE NENEM GEO01 VASUM HERMI BAN PINAR CJN VILLA NANDO ASTRO
NARGO VILNA ALT
-GEO
-GEOID GEO01





-LATTD 435400N
-LONGTD 0025700W"###;

/// Standard EUROCONTROL ADEXP example: FSA_STAY_ANNEX_E
pub const FSA_STAY_ANNEX_E: &str = r###"-TITLE FSA
-ADEP EGGW
-ADES LRTR
-ARCID WZZ1BC
-EOBD 170724
-EOBT 1935
-GEO -GEOID GEO01 -LATTD 475200N -LONGTD 0181500E
-GEO -GEOID GEO02 -LATTD 475200N -LONGTD 0181500E
-POSITION -PTID GEO02 -TO 2201 -FL F130
-STAY -STAYIDENT STAY1 -TIME 0002 -PTID GEO01 -PTID TEGRI"###;

/// Standard EUROCONTROL ADEXP example: APR_DEST_ANNEX_E
pub const APR_DEST_ANNEX_E: &str = r###"-TITLE APR
-ARCID DLH723
-ADEP ZBAA
-POSITION
-ADID EDDM
-TO 1644
-ADES EDDM"###;

/// Standard EUROCONTROL ADEXP example: APR_POS_ANNEX_E
pub const APR_POS_ANNEX_E: &str = r###"-TITLE APR
-ARCID IBE6025
-REG ECMJA
-ADEP LEMD
-AOBT 0949
-POSITION
-PTID GEO01
-TO 1149
-FL F350
-ADES SBGL
-GEO
-GEOID GEO01
-LATTD 294024N
-LONGTD 0093012W"###;

/// Standard EUROCONTROL ADEXP example: CAM_ANNEX_E
pub const CAM_ANNEX_E: &str = r###"-TITLE CAM
-FAC EHAAZQZX
-ARCID KLM123
-ADEP EHAM
-ADES EGLL
-EOBT 1340
-EOBD 071007
-SSRCODE A7041
-TIMESTAMP 103245"###;

/// Standard EUROCONTROL ADEXP example: IFPL_ANNEX_F_EX1
pub const IFPL_ANNEX_F_EX1: &str = r###"-TITLE IFPL
-BEGIN ADDR
-FAC LIIRZEZX
-FAC CFMUTACT
-FAC EDDAYGCD
-FAC LSASFPLS
-FAC LSAZZQZX
-FAC LSAZZQZG
-FAC LIPPZQZX
-FAC LIIRZPZM
-FAC LIPPZEZA
-FAC EDDZYNYS
-FAC LYZZEDXX
-FAC EDDFYQYX
-FAC EDGGZQZA
-FAC LYZZEEXX
-FAC EDDAYGLZ
-FAC EDDXYIYT
-FAC LAAAZQZX
-FAC LDZOZQZY
-FAC LDZOZQZX
-FAC LDZOZQZQ
-FAC EDUUZQZA
-FAC LGMDZQZI
-FAC LGGGZQZQ
-FAC LGGGYKYX
-FAC LGTSZTZX
-FAC LGTSZAZX
-FAC LGGGZQZB
-FAC LGTSZPZX
-FAC LYZZCGXX
-FAC LYZZEBXX
-END ADDR
-ADEP EDDF
-ADES LGTS
-ARCID KIM1
-ARCTYP B738
-CEQPT SDGRWY
-EOBD 170729
-EOBT 0715
-FILTIM 280832
-IFPLID AT00441635
-ORIGIN -NETWORKTYPE SITA -FAC FRAOXLH
-SEQPT C
-WKTRC M
-PBN B2
-REG DABHM
-SEL KMGJ
-SRC FPL
-TTLEET 0210
-RFL F330
-SPEED N0417
-FLTRUL I
-FLTTYP S
-ROUTE N0417F330 ANEKI8L ANEKI Y163 NATOR UN850 TRA UP131 RESIA Q333
BABAG UN606 PEVAL DCT PETAK UL607 PINDO UM603 EDASI
-ALTRNT1 LBSF
-BEGIN RTEPTS
-PT -PTID EDDF -FL F004 -ETO 170729073000
-PT -PTID RID -FL F100 -ETO 170729073404
-PT -PTID ANEKI -FL F210 -ETO 170729073856
-PT -PTID NEKLO -FL F214 -ETO 170729073911
-PT -PTID BADLI -FL F248 -ETO 170729074118
-PT -PTID PABLA -FL F279 -ETO 170729074348
-PT -PTID HERBI -FL F308 -ETO 170729074624
-PT -PTID NATOR -FL F330 -ETO 170729074911
-PT -PTID TITIX -FL F330 -ETO 170729075154
-PT -PTID TRA -FL F330 -ETO 170729075323
-PT -PTID ARGAX -FL F330 -ETO 170729080055
-PT -PTID RESIA -FL F330 -ETO 170729080731
-PT -PTID UNTAD -FL F330 -ETO 170729081243
-PT -PTID DIKEM -FL F330 -ETO 170729081627
-PT -PTID ROKIB -FL F330 -ETO 170729081824
-PT -PTID BABAG -FL F330 -ETO 170729082816
-PT -PTID PEVAL -FL F330 -ETO 170729082916
-PT -PTID PETAK -FL F330 -ETO 170729091754
-PT -PTID PINDO -FL F330 -ETO 170729093322
-PT -PTID EDASI -FL F165 -ETO 170729094347
-PT -PTID LGTS -FL F000 -ETO 170729095713
-END RTEPTS
-SID ANEKI8L
-ATSRT Y163 ANEKI NATOR
-ATSRT UN850 NATOR TRA
-ATSRT UP131 TRA RESIA
-ATSRT Q333 RESIA BABAG
-ATSRT UN606 BABAG PEVAL
-DCT PEVAL PETAK
-ATSRT UL607 PETAK PINDO
-ATSRT UM603 PINDO EDASI"###;

/// Standard EUROCONTROL ADEXP example: IFPL_ANNEX_F_EX2
pub const IFPL_ANNEX_F_EX2: &str = r###"-TITLE IFPL -BEGIN ADDR -FAC LIIRZEZX -FAC CFMUTACT -FAC EDDAYGCD -FAC LSASFPLS -FAC LSAZZQZX -FAC LSAZZQZG -FAC LIPPZQZX -FAC LIIRZPZM -FAC LIPPZEZA -FAC EDDZYNYS -FAC LYZZEDXX -FAC EDDFYQYX -FAC EDGGZQZA -FAC LYZZEEXX -FAC EDDAYGLZ -FAC EDDXYIYT -FAC LAAAZQZX -FAC LDZOZQZY -FAC LDZOZQZX -FAC LDZOZQZQ -FAC EDUUZQZA -FAC LGMDZQZI -FAC LGGGZQZQ -FAC LGGGYKYX -FAC LGTSZTZX -FAC LGTSZAZX -FAC LGGGZQZB -FAC LGTSZPZX -FAC LYZZCGXX -FAC LYZZEBXX -END ADDR -ADEP EDDF -ADES LGTS -ARCID KIM1 -ARCTYP B738 -CEQPT SDGRWY -EOBD 170729 -EOBT 0715 -FILTIM 280832 -IFPLID AT00441635 -ORIGIN -NETWORKTYPE SITA -FAC FRAOXLH -SEQPT C -WKTRC M -PBN B2 -REG DABHM -SEL KMGJ -SRC FPL -TTLEET 0210 -RFL F330 -SPEED N0417 -FLTRUL I -FLTTYP S -ROUTE N0417F330 ANEKI8L ANEKI Y163 NATOR UN850 TRA UP131 RESIA Q333 BABAG UN606 PEVAL DCT PETAK UL607 PINDO UM603 EDASI -ALTRNT1 LBSF -BEGIN RTEPTS -PT -PTID EDDF -FL F004 -ETO 170729073000 -PT -PTID RID -FL F100 -ETO 170729073404 -PT -PTID ANEKI -FL F210 -ETO 170729073856 -PT -PTID NEKLO -FL F214 -ETO 170729073911 -PT -PTID BADLI -FL F248 -ETO 170729074118 -PT -PTID PABLA -FL F279 -ETO 170729074348 -PT -PTID HERBI -FL F308 -ETO 170729074624 -PT -PTID NATOR -FL F330 -ETO 170729074911 -PT -PTID TITIX -FL F330 -ETO 170729075154 -PT -PTID TRA -FL F330 -ETO 170729075323 -PT -PTID ARGAX -FL F330 -ETO 170729080055 -PT -PTID RESIA -FL F330 -ETO 170729080731 -PT -PTID UNTAD -FL F330 -ETO 170729081243 -PT -PTID DIKEM -FL F330 -ETO 170729081627 -PT -PTID ROKIB -FL F330 -ETO 170729081824 -PT -PTID BABAG -FL F330 -ETO 170729082816 -PT -PTID PEVAL -FL F330 -ETO 170729082916 -PT -PTID PETAK -FL F330 -ETO 170729091754 -PT -PTID PINDO -FL F330 -ETO 170729093322 -PT -PTID EDASI -FL F165 -ETO 170729094347 -PT -PTID LGTS -FL F000 -ETO 170729095713 -END RTEPTS -SID ANEKI8L -ATSRT Y163 ANEKI NATOR -ATSRT UN850 NATOR TRA -ATSRT UP131 TRA RESIA -ATSRT Q333 RESIA BABAG -ATSRT UN606 BABAG PEVAL -DCT PEVAL PETAK -ATSRT UL607 PETAK PINDO -ATSRT UM603 PINDO EDASI"###;

/// Standard EUROCONTROL ADEXP example: IFPL_ANNEX_F_EX3
pub const IFPL_ANNEX_F_EX3: &str = r###"-TITLE IFPL-BEGIN ADDR-FAC LIIRZEZX-FAC CFMUTACT-FAC EDDAYGCD-FAC LSASFPLS-FAC LSAZZQZX-FAC LSAZZQZG-FAC LIPPZQZX-FAC LIIRZPZM-FAC LIPPZEZA-FAC EDDZYNYS-FAC LYZZEDXX-FAC EDDFYQYX-FAC EDGGZQZA-FAC LYZZEEXX-FAC EDDAYGLZ-FAC EDDXYIYT-FAC LAAAZQZX-FAC LDZOZQZY-FAC LDZOZQZX-FAC LDZOZQZQ-FAC EDUUZQZA-FAC LGMDZQZI-FAC LGGGZQZQ-FAC LGGGYKYX-FAC LGTSZTZX-FAC LGTSZAZX-FAC LGGGZQZB-FAC LGTSZPZX-FAC LYZZCGXX-FAC LYZZEBXX-END ADDR-ADEP EDDF-ADES LGTS-ARCID KIM1-ARCTYP B738-CEQPT SDGRWY-EOBD 170729-EOBT 0715-FILTIM 280832-IFPLID AT00441635-ORIGIN -NETWORKTYPE SITA -FAC FRAOXLH-SEQPT C-WKTRC M-PBN B2-REG DABHM-SEL KMGJ-SRC FPL-TTLEET 0210-RFL F330-SPEED N0417-FLTRUL I-FLTTYP S-ROUTE N0417F330 ANEKI8L ANEKI Y163 NATOR UN850 TRA UP131 RESIA Q333BABAG UN606 PEVAL DCT PETAK UL607 PINDO UM603 EDASI-ALTRNT1 LBSF-BEGIN RTEPTS-PT -PTID EDDF -FL F004 -ETO 170729073000-PT -PTID RID -FL F100 -ETO 170729073404-PT -PTID ANEKI -FL F210 -ETO 170729073856-PT -PTID NEKLO -FL F214 -ETO 170729073911-PT -PTID BADLI -FL F248 -ETO 170729074118-PT -PTID PABLA -FL F279 -ETO 170729074348-PT -PTID HERBI -FL F308 -ETO 170729074624-PT -PTID NATOR -FL F330 -ETO 170729074911-PT -PTID TITIX -FL F330 -ETO 170729075154-PT -PTID TRA -FL F330 -ETO 170729075323-PT -PTID ARGAX -FL F330 -ETO 170729080055-PT -PTID RESIA -FL F330 -ETO 170729080731-PT -PTID UNTAD -FL F330 -ETO 170729081243-PT -PTID DIKEM -FL F330 -ETO 170729081627-PT -PTID ROKIB -FL F330 -ETO 170729081824-PT -PTID BABAG -FL F330 -ETO 170729082816-PT -PTID PEVAL -FL F330 -ETO 170729082916-PT -PTID PETAK -FL F330 -ETO 170729091754-PT -PTID PINDO -FL F330 -ETO 170729093322-PT -PTID EDASI -FL F165 -ETO 170729094347-PT -PTID LGTS -FL F000 -ETO 170729095713-END RTEPTS-SID ANEKI8L-ATSRT Y163 ANEKI NATOR-ATSRT UN850 NATOR TRA-ATSRT UP131 TRA RESIA-ATSRT Q333 RESIA BABAG-ATSRT UN606 BABAG PEVAL-DCT PEVAL PETAK-ATSRT UL607 PETAK PINDO-ATSRT UM603 PINDO EDASI"###;

#[test]
fn test_compile_adexp_schema_all_roots() {
    let roots = ["AdexpMessage", "AdexpStream"];
    for root in roots {
        let schema = compile_adexp_schema(Some(root))
            .unwrap_or_else(|e| panic!("Failed to compile root '{}': {:?}", root, e));
        assert!(schema.root_element_id().0 > 0);
    }
}

#[test]
fn test_ifpl_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IFPL_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse IFPL_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "IFPL_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_sam_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, SAM_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse SAM_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "SAM_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_hop_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, HOP_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse HOP_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "HOP_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_act_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, ACT_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse ACT_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "ACT_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_xrq_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, XRQ_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse XRQ_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "XRQ_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_acp_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, ACP_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse ACP_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "ACP_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_cram_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, CRAM_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse CRAM_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "CRAM_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_iafp_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IAFP_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse IAFP_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "IAFP_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_fsa_dep_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, FSA_DEP_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse FSA_DEP_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "FSA_DEP_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_fsa_enroute_geo_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, FSA_ENROUTE_GEO_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse FSA_ENROUTE_GEO_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "FSA_ENROUTE_GEO_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_fsa_stay_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, FSA_STAY_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse FSA_STAY_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "FSA_STAY_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_apr_dest_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, APR_DEST_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse APR_DEST_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "APR_DEST_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_apr_pos_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, APR_POS_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse APR_POS_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "APR_POS_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_cam_annex_e() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, CAM_ANNEX_E.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse CAM_ANNEX_E: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "CAM_ANNEX_E: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_ifpl_annex_f_ex1() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IFPL_ANNEX_F_EX1.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse IFPL_ANNEX_F_EX1: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "IFPL_ANNEX_F_EX1: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_ifpl_annex_f_ex2() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IFPL_ANNEX_F_EX2.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse IFPL_ANNEX_F_EX2: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "IFPL_ANNEX_F_EX2: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_ifpl_annex_f_ex3() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IFPL_ANNEX_F_EX3.as_bytes())
        .unwrap_or_else(|e| panic!("Failed to parse IFPL_ANNEX_F_EX3: {:?}", e));
    let xml = infoset_to_xml(&doc);
    assert!(
        xml.contains("<tag>TITLE</tag>"),
        "Every ADEXP message must contain TITLE"
    );
    let view = AdexpMessageView::from_infoset(&doc).expect("construct AdexpMessageView");
    assert!(!view.title.is_empty(), "Title must not be empty");
    assert!(!view.fields.is_empty(), "Fields list must not be empty");
    println!(
        "IFPL_ANNEX_F_EX3: title={}, field_count={}",
        view.title,
        view.fields.len()
    );
}

#[test]
fn test_adexp_semantic_view_and_field_lookup() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, SAM_ANNEX_E.as_bytes()).expect("parse SAM message");
    let view = AdexpMessageView::from_infoset(&doc).expect("construct view");

    // Verify Title and core fields
    assert_eq!(view.title, "SAM");
    assert_eq!(view.get_first("ARCID"), Some("AMC101"));
    assert_eq!(view.get_first("IFPLID"), Some("AA12345678"));
    assert_eq!(view.get_first("ADEP"), Some("EGLL"));
    assert_eq!(view.get_first("ADES"), Some("LMML"));
    assert_eq!(view.get_first("CTOT"), Some("1240"));
    assert_eq!(view.get_first("REGUL"), Some("LMMLA01"));
    assert_eq!(view.get_first("TAXITIME"), Some("0020"));
    assert_eq!(view.get_first("REGCAUSE"), Some("WA 84"));
    assert_eq!(view.get_first("NONEXISTENT"), None);
}

#[test]
fn test_adexp_ifpl_multiple_fac_addresses() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile adexp schema");
    let doc = parse_adexp_message(&schema, IFPL_ANNEX_E.as_bytes()).expect("parse IFPL message");
    let view = AdexpMessageView::from_infoset(&doc).expect("construct view");

    assert_eq!(view.title, "IFPL");
    assert_eq!(view.get_first("ARCID"), Some("EIN60T"));
    assert_eq!(view.get_first("ADEP"), Some("EIDW"));
    assert_eq!(view.get_first("ADES"), Some("EHAM"));

    // Verify multiple -FAC subfields in -BEGIN ADDR ... -END ADDR list
    let fac_list = view.get_all("FAC");
    assert!(
        !fac_list.is_empty(),
        "Must contain multiple FAC address entries"
    );
    assert!(fac_list.contains(&"CFMUTACT"));
    assert!(fac_list.contains(&"EGZYTTTE"));
}

#[test]
fn test_adexp_stream_batch_parsing() {
    let schema = compile_adexp_schema(Some("AdexpStream")).expect("compile stream schema");

    // Concatenate SAM and CAM messages into a single sequential transmission batch
    let batch = format!("{}\n{}", SAM_ANNEX_E, CAM_ANNEX_E);
    let doc = parse_adexp_message(&schema, batch.as_bytes()).expect("parse batch stream");
    let xml = infoset_to_xml(&doc);

    assert!(xml.contains("<AdexpStream>"));
    assert!(xml.contains("<TITLE>SAM</TITLE>"));
    assert!(xml.contains("<TITLE>CAM</TITLE>"));
    assert!(xml.contains("<ARCID>AMC101</ARCID>"));
    assert!(xml.contains("<ARCID>KLM123</ARCID>"));
}

#[test]
fn test_adexp_strict_tag_checking_rejection() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // 1. Completely bogus tag must fail strict DFDL facet constraint assertion
    let bad_msg_1 = "-TITLE SAM -UNKNOWNTAG 12345 -ADEP EGLL";
    let res_1 = parse_adexp_message(&schema, bad_msg_1.as_bytes());
    assert!(
        res_1.is_err(),
        "ADEXP message with unauthorized tag '-UNKNOWNTAG' must be strictly rejected"
    );

    // 2. Misspelled field tag (e.g. -ARCIDX instead of -ARCID)
    let bad_msg_2 = "-TITLE SAM -ARCIDX AMC101 -ADEP EGLL -ADES LMML";
    let res_2 = parse_adexp_message(&schema, bad_msg_2.as_bytes());
    assert!(
        res_2.is_err(),
        "ADEXP message with misspelled tag '-ARCIDX' must be strictly rejected"
    );

    // 3. Lowercase tag (ADEXP requires strict uppercase keywords according to §5.1.5.1)
    let bad_msg_3 = "-title SAM -arcid AMC101";
    let res_3 = parse_adexp_message(&schema, bad_msg_3.as_bytes());
    assert!(
        res_3.is_err(),
        "ADEXP message with lowercase tags must be strictly rejected"
    );
}

#[test]
fn test_adexp_unexpected_multiple_occurrences_rejection() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // 1. Duplicate -ARCID tag (flight identification can only occur once)
    let bad_arcid = "-TITLE SAM -ARCID AMC101 -ARCID AMC999 -ADEP EGLL -ADES LMML -EOBD 170728 -EOBT 0945 -CTOT 1240 -REGUL LMMLA01 -TAXITIME 0020 -REGCAUSE WA 84";
    let res = parse_and_validate_adexp_message(&schema, bad_arcid.as_bytes());
    assert!(
        res.is_err(),
        "Duplicate -ARCID must be rejected by occurrence validation"
    );
    let err_str = res.err().unwrap().to_string();
    assert!(
        err_str.contains("Unexpected multiple occurrences of tag 'ARCID'"),
        "Error message must report unexpected multiple occurrences: {}",
        err_str
    );

    // 2. Duplicate -TITLE tag (message title is strictly unique per message)
    let bad_title = "-TITLE SAM -TITLE FSA -ARCID AMC101 -ADEP EGLL -ADES LMML";
    let res_title = parse_and_validate_adexp_message(&schema, bad_title.as_bytes());
    assert!(res_title.is_err(), "Duplicate -TITLE must be rejected");
    let err_title = res_title.err().unwrap().to_string();
    assert!(
        err_title.contains("Unexpected multiple occurrences of tag 'TITLE'"),
        "Error message: {}",
        err_title
    );

    // 3. Duplicate -ADEP tag (departure aerodrome can only occur once)
    let bad_adep = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADEP LFPG -ADES LMML";
    let res_adep = parse_and_validate_adexp_message(&schema, bad_adep.as_bytes());
    assert!(res_adep.is_err(), "Duplicate -ADEP must be rejected");
    let err_adep = res_adep.err().unwrap().to_string();
    assert!(
        err_adep.contains("Unexpected multiple occurrences of tag 'ADEP'"),
        "Error message: {}",
        err_adep
    );

    // 4. Missing mandatory -TITLE tag
    let doc_no_title =
        parse_adexp_message(&schema, b"-ARCID AMC101 -ADEP EGLL").expect("parse fields");
    let view_no_title = AdexpMessageView::from_infoset(&doc_no_title).expect("view");
    let val_res = view_no_title.validate_occurrences();
    assert!(val_res.is_err());
    assert_eq!(
        val_res.unwrap_err(),
        AdexpOccurrenceError::MissingMandatoryTag {
            tag: "TITLE".to_string(),
            min: 1,
            count: 0
        }
    );
}

#[test]
fn test_adexp_all_17_authentic_examples_pass_occurrence_validation() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    let examples = [
        ("SAM", SAM_ANNEX_E),
        ("HOP", HOP_ANNEX_E),
        ("ACT", ACT_ANNEX_E),
        ("XRQ", XRQ_ANNEX_E),
        ("ACP", ACP_ANNEX_E),
        ("CRAM", CRAM_ANNEX_E),
        ("IAFP", IAFP_ANNEX_E),
        ("FSA_DEP", FSA_DEP_ANNEX_E),
        ("FSA_ENROUTE", FSA_ENROUTE_GEO_ANNEX_E),
        ("FSA_STAY", FSA_STAY_ANNEX_E),
        ("APR_DEST", APR_DEST_ANNEX_E),
        ("APR_POS", APR_POS_ANNEX_E),
        ("CAM", CAM_ANNEX_E),
        ("IFPL", IFPL_ANNEX_E),
        ("IFPL_F_EX1", IFPL_ANNEX_F_EX1),
        ("IFPL_F_EX2", IFPL_ANNEX_F_EX2),
        ("IFPL_F_EX3", IFPL_ANNEX_F_EX3),
    ];

    for (name, raw) in examples {
        let view = parse_and_validate_adexp_message(&schema, raw.as_bytes())
            .unwrap_or_else(|e| panic!("Example '{}' failed occurrence validation: {:?}", name, e));
        assert!(!view.title.is_empty());
        assert!(!view.fields.is_empty());
    }
}

#[test]
fn test_adexp_title_specific_field_validation() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // SAM message requires CTOT and REGUL
    let valid_sam =
        parse_and_validate_adexp_message(&schema, SAM_ANNEX_E.as_bytes()).expect("valid SAM");
    assert!(valid_sam.validate_for_title().is_ok());

    // Incomplete SAM (missing CTOT)
    let incomplete_sam = "-TITLE SAM -ARCID AMC101 -IFPLID AA12345678 -ADEP EGLL -ADES LMML -EOBD 170728 -EOBT 0945 -REGUL LMMLA01";
    let view_inc =
        parse_and_validate_adexp_message(&schema, incomplete_sam.as_bytes()).expect("parse");
    let err = view_inc.validate_for_title().unwrap_err();
    assert_eq!(
        err,
        AdexpOccurrenceError::MissingMandatoryTag {
            tag: "CTOT".to_string(),
            min: 1,
            count: 0
        }
    );
}

#[test]
fn test_adexp_strict_value_format_rejection() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // 1. Invalid Cruising Speed (e.g. prefix X instead of K, N, M or bad length)
    let bad_speed = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -SPEED X0433";
    assert!(
        parse_adexp_message(&schema, bad_speed.as_bytes()).is_err(),
        "Speed with invalid prefix 'X' must be rejected"
    );

    // 2. Invalid Flight Level (e.g. prefix Z instead of F, A, S, M, VFR)
    let bad_rfl = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -RFL Z350";
    assert!(
        parse_adexp_message(&schema, bad_rfl.as_bytes()).is_err(),
        "Flight level with invalid prefix 'Z' must be rejected"
    );

    // 3. Invalid Time of Day (e.g. hour 25 or minute 70)
    let bad_eobt = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -EOBT 2570";
    assert!(
        parse_adexp_message(&schema, bad_eobt.as_bytes()).is_err(),
        "Time '2570' exceeding 23:59 must be rejected"
    );

    // 4. Invalid Date (e.g. month 13 or day 32)
    let bad_eobd = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -EOBD 171332";
    assert!(
        parse_adexp_message(&schema, bad_eobd.as_bytes()).is_err(),
        "Date '171332' with invalid month/day must be rejected"
    );

    // 5. Invalid SSR Transponder Code (e.g. non-octal digits 8 and 9)
    let bad_ssr = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -SSRCODE A8999";
    assert!(
        parse_adexp_message(&schema, bad_ssr.as_bytes()).is_err(),
        "SSR code 'A8999' with non-octal digits must be rejected"
    );

    // 6. Invalid ICAO Aerodrome (e.g. 3 characters instead of 4)
    let bad_adep = "-TITLE SAM -ARCID AMC101 -ADEP EGL -ADES LMML";
    assert!(
        parse_adexp_message(&schema, bad_adep.as_bytes()).is_err(),
        "Aerodrome code 'EGL' shorter than 4 characters must be rejected"
    );

    // 7. Invalid ICAO 24-bit Aircraft Address (non-hex character G)
    let bad_addr = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -ARCADDR 4CG5C8";
    assert!(
        parse_adexp_message(&schema, bad_addr.as_bytes()).is_err(),
        "Aircraft address '4CG5C8' containing non-hex characters must be rejected"
    );

    // 8. Invalid Wake Turbulence Category (e.g. X instead of H, M, L, J)
    let bad_wktrc = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -WKTRC X";
    assert!(
        parse_adexp_message(&schema, bad_wktrc.as_bytes()).is_err(),
        "Wake turbulence 'X' must be rejected"
    );

    // 9. Invalid Flight Rules (e.g. A instead of I, V, Y, Z)
    let bad_fltrul = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -FLTRUL A";
    assert!(
        parse_adexp_message(&schema, bad_fltrul.as_bytes()).is_err(),
        "Flight rules 'A' must be rejected"
    );

    // 10. Invalid CFMU Regulation Cause (e.g. malformed code)
    let bad_regcause = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -REGCAUSE INVALID";
    assert!(
        parse_adexp_message(&schema, bad_regcause.as_bytes()).is_err(),
        "Regulation cause 'INVALID' not conforming to 2-letter + 2-digit format must be rejected"
    );
}

#[test]
fn test_adexp_structured_fields_extraction() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // 1. Structured Route Points in IFPL (Annex E)
    let view_ifpl =
        parse_and_validate_adexp_message(&schema, IFPL_ANNEX_E.as_bytes()).expect("parse IFPL");
    let points = view_ifpl.get_route_points();
    assert_eq!(
        points.len(),
        25,
        "IFPL Annex E contains exactly 25 route points"
    );
    assert_eq!(points[0].ptid, "EIDW");
    assert_eq!(points[0].fl.as_deref(), Some("F002"));
    assert_eq!(points[0].eto.as_deref(), Some("170728093200"));
    assert_eq!(points[0].to, None);

    assert_eq!(points[24].ptid, "EHAM");
    assert_eq!(points[24].fl.as_deref(), Some("F000"));
    assert_eq!(points[24].eto.as_deref(), Some("170728103838"));

    // Origin field structured extraction
    let origins = view_ifpl.get_origins();
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0].network_type, "AFTN");
    assert_eq!(origins[0].fac, "EIDWEINU");

    // 2. Structured Route Points in XRQ (Annex E) with TO instead of ETO
    let view_xrq =
        parse_and_validate_adexp_message(&schema, XRQ_ANNEX_E.as_bytes()).expect("parse XRQ");
    let xrq_points = view_xrq.get_route_points();
    assert_eq!(xrq_points.len(), 2);
    assert_eq!(xrq_points[0].ptid, "GEO01");
    assert_eq!(xrq_points[0].to.as_deref(), Some("1630"));
    assert_eq!(xrq_points[0].fl.as_deref(), Some("F250"));

    // Structured GEO fixes in XRQ
    let geos = view_xrq.get_geos();
    assert_eq!(geos.len(), 2);
    assert_eq!(geos[0].geoid, "GEO01");
    assert_eq!(geos[0].lattd, "500000N");
    assert_eq!(geos[0].longtd, "0051000E");

    // 3. Structured CFL in HOP (Annex E)
    let view_hop =
        parse_and_validate_adexp_message(&schema, HOP_ANNEX_E.as_bytes()).expect("parse HOP");
    let cfls = view_hop.get_cfls();
    assert_eq!(cfls.len(), 1);
    assert_eq!(cfls[0].fl, "F190");
    assert_eq!(cfls[0].aspeed.as_deref(), Some("N0420"));
    assert_eq!(cfls[0].rate.as_deref(), Some("D25"));

    // 4. Structured COORDATA in ACT (Annex E)
    let view_act =
        parse_and_validate_adexp_message(&schema, ACT_ANNEX_E.as_bytes()).expect("parse ACT");
    let coordatas = view_act.get_coordatas();
    assert_eq!(coordatas.len(), 1);
    assert_eq!(coordatas[0].ptid, "BNE");
    assert_eq!(coordatas[0].to, "1226");
    assert_eq!(coordatas[0].tfl, "F350");

    // 5. Structured PART, AIRROUTE, and FLBLOCK in CRAM (Annex E)
    let view_cram =
        parse_and_validate_adexp_message(&schema, CRAM_ANNEX_E.as_bytes()).expect("parse CRAM");
    let parts = view_cram.get_parts();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].num, "001");
    assert_eq!(parts[0].lastnum, "010");

    let airroutes = view_cram.get_airroutes();
    assert!(!airroutes.is_empty());
    assert_eq!(airroutes[0].num, "001");
    assert_eq!(airroutes[0].refatsrte, "UA23 ELVAR LP BEJ LP");

    let flblocks = view_cram.get_flblocks();
    assert!(!flblocks.is_empty());
    assert_eq!(flblocks[0].fl, vec!["F245", "F255"]);
    assert_eq!(flblocks[0].valperiod, "199803290600 199803300600");

    // 6. Structured REFDATA and MSGREF in HOP, ACT, XRQ, and ACP (Annex E)
    let refdatas_hop = view_hop.get_refdatas();
    assert_eq!(refdatas_hop.len(), 1);
    assert_eq!(refdatas_hop[0].sender_fac, "L");
    assert_eq!(refdatas_hop[0].recvr_fac, "E");
    assert_eq!(refdatas_hop[0].seqnum, "030");

    let refdatas_act = view_act.get_refdatas();
    assert_eq!(refdatas_act.len(), 1);
    assert_eq!(refdatas_act[0].sender_fac, "E");
    assert_eq!(refdatas_act[0].recvr_fac, "L");
    assert_eq!(refdatas_act[0].seqnum, "005");

    let refdatas_xrq = view_xrq.get_refdatas();
    assert_eq!(refdatas_xrq.len(), 1);
    assert_eq!(refdatas_xrq[0].sender_fac, "EBSZZXZQ");
    assert_eq!(refdatas_xrq[0].recvr_fac, "EBBUZXZQ");
    assert_eq!(refdatas_xrq[0].seqnum, "012");

    let view_acp =
        parse_and_validate_adexp_message(&schema, ACP_ANNEX_E.as_bytes()).expect("parse ACP");
    let refdatas_acp = view_acp.get_refdatas();
    assert_eq!(refdatas_acp.len(), 1);
    assert_eq!(refdatas_acp[0].sender_fac, "EBBUZXZQ");
    assert_eq!(refdatas_acp[0].recvr_fac, "EBSZZXZQ");
    assert_eq!(refdatas_acp[0].seqnum, "014");

    let msgrefs_acp = view_acp.get_msgrefs();
    assert_eq!(msgrefs_acp.len(), 1);
    assert_eq!(msgrefs_acp[0].sender_fac, "EBSZZXZQ");
    assert_eq!(msgrefs_acp[0].recvr_fac, "EBBUZXZQ");
    assert_eq!(msgrefs_acp[0].seqnum, "012");
}

#[test]
fn test_adexp_secondary_subfields_rejected_as_primary_fields() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // Purely secondary subfields per EUROCONTROL-SPEC-107 Annex A.4 must NOT be allowed
    // as standalone primary fields at the message root level.
    let forbidden_as_primary = [
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -PTID BABAG",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -GEOID GEO01",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -LATTD 500000N",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -LONGTD 0051000E",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -NETWORKTYPE AFTN",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -LASTNUM 010",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -REFATSRTE UA23",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -VALPERIOD 199803290600 199803300600",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -STAYIDENT 01",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -TFL F350",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -ASPEED N0420",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -RATE D25",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -SENDER -FAC LFPG",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -RECVR -FAC LFPG",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -SEQNUM 001",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -PT -PTID BABAG",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -NUM 001",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -ADID EDDM",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -ETO 170728093200",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -TO 1226",
        "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -FL F350",
    ];

    for raw in forbidden_as_primary {
        let tag = raw.split_whitespace().last().unwrap_or("");
        let res = parse_adexp_message(&schema, raw.as_bytes());
        assert!(
            res.is_err(),
            "Secondary subfield '{tag}' must be rejected by DFDL schema when passed as a standalone primary field:\nRaw: {raw}"
        );
    }
}

#[test]
fn test_adexp_rtepts_validations() {
    let schema = compile_adexp_schema(Some("AdexpMessage")).expect("compile schema");

    // 1. Positive validation on authentic messages
    let view_ifpl =
        parse_and_validate_adexp_message(&schema, IFPL_ANNEX_E.as_bytes()).expect("valid IFPL");
    let rte_pts = view_ifpl
        .validate_rtepts_structures()
        .expect("valid RTEPTS");
    assert_eq!(rte_pts.len(), 25);

    let view_xrq =
        parse_and_validate_adexp_message(&schema, XRQ_ANNEX_E.as_bytes()).expect("valid XRQ");
    let xrq_pts = view_xrq.validate_rtepts_structures().expect("valid RTEPTS");
    assert_eq!(xrq_pts.len(), 2);

    // Messages without RTEPTS pass cleanly
    let view_hop =
        parse_and_validate_adexp_message(&schema, HOP_ANNEX_E.as_bytes()).expect("valid HOP");
    let hop_pts = view_hop
        .validate_rtepts_structures()
        .expect("pass with no RTEPTS");
    assert!(hop_pts.is_empty());

    // 2. Negative: Forbidden non-PT field inside RTEPTS block is rejected directly by DFDL schema
    let bad_tag_in_rtepts = "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -BEGIN RTEPTS -PT -PTID EDDF -FL F004 -ETO 170729073000 -ADEP EDDF -END RTEPTS";
    assert!(
        parse_adexp_message(&schema, bad_tag_in_rtepts.as_bytes()).is_err(),
        "Forbidden non-PT field inside RTEPTS block must be rejected by DFDL schema"
    );

    // 3. Negative: Unclosed RTEPTS block (missing END delimiter before following fields) is rejected directly by DFDL schema
    let unclosed_rtepts = "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -BEGIN RTEPTS -PT -PTID EDDF -FL F004 -ETO 170729073000 -SID LIFFY5A";
    assert!(
        parse_adexp_message(&schema, unclosed_rtepts.as_bytes()).is_err(),
        "Unclosed RTEPTS block must be rejected by DFDL schema"
    );

    // 4. Negative: Unexpected standalone END RTEPTS without BEGIN is rejected directly by DFDL schema
    let unexpected_end = "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -END RTEPTS";
    assert!(
        parse_adexp_message(&schema, unexpected_end.as_bytes()).is_err(),
        "Unexpected standalone END RTEPTS must be rejected by DFDL schema"
    );

    // 5. Negative: Nested BEGIN RTEPTS is rejected directly by DFDL schema
    let nested_rtepts = "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -BEGIN RTEPTS -BEGIN RTEPTS -PT -PTID EDDF -FL F004 -ETO 170729073000 -END RTEPTS -END RTEPTS";
    assert!(
        parse_adexp_message(&schema, nested_rtepts.as_bytes()).is_err(),
        "Nested BEGIN RTEPTS must be rejected by DFDL schema"
    );

    // 6. Negative: Malformed PT missing mandatory PTID is rejected directly by DFDL schema
    let missing_ptid = "-TITLE IFPL -ARCID KIM1 -ADEP EDDF -ADES LGTS -BEGIN RTEPTS -PT -FL F004 -ETO 170729073000 -END RTEPTS";
    assert!(
        parse_adexp_message(&schema, missing_ptid.as_bytes()).is_err(),
        "PT missing mandatory PTID must be rejected by DFDL schema parser"
    );

    // 7. Negative: Standalone PT outside RTEPTS is rejected directly by DFDL schema
    let standalone_pt =
        "-TITLE SAM -ARCID AMC101 -ADEP EGLL -ADES LMML -PT -PTID BABAG -FL F330 -ETO 170729082816";
    assert!(
        parse_adexp_message(&schema, standalone_pt.as_bytes()).is_err(),
        "Standalone PT outside RTEPTS block must be rejected by DFDL schema parser"
    );
}
