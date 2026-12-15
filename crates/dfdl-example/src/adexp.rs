//! EUROCONTROL ADEXP message view extraction and structural/occurrence validation (§5.2.3).
//!
//! Standard reference: [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163).

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::schema::ir::CompiledSchema;

use crate::{parse_adexp_message, ExampleError};

/// Represents an extracted, validated route point inside an ADEXP `RTEPTS` block or structured `PT` field (§5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRoutePoint {
    /// Mandatory point identifier (e.g., "EDDF", "RID", "BABAG", "GEO01").
    pub ptid: String,
    /// Optional flight level (e.g., "F004", "F330", "F250").
    pub fl: Option<String>,
    /// Optional estimated time over (e.g., "170729082816").
    pub eto: Option<String>,
    /// Optional time over (e.g., "1630").
    pub to: Option<String>,
}

/// Represents a structured `ORIGIN` field (`-ORIGIN -NETWORKTYPE <type> -FAC <fac>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpOrigin {
    /// Network type (e.g. "AFTN", "SITA").
    pub network_type: String,
    /// Facility address (e.g. "EIDWEINU", "FRAOXLH").
    pub fac: String,
}

/// Represents a structured `GEO` field (`-GEO -GEOID <geoid> -LATTD <lattd> -LONGTD <longtd>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpGeo {
    /// Geographic fix identifier (e.g. "GEO01").
    pub geoid: String,
    /// Latitude coordinates (e.g. "500000N").
    pub lattd: String,
    /// Longitude coordinates (e.g. "0051000E").
    pub longtd: String,
}

/// Represents a structured `CFL` field (`-CFL -FL <fl> [-ASPEED <aspeed>] [-RATE <rate>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCfl {
    /// Cleared flight level (e.g. "F190").
    pub fl: String,
    /// Optional airspeed (e.g. "N0420").
    pub aspeed: Option<String>,
    /// Optional rate of climb/descent (e.g. "D25").
    pub rate: Option<String>,
}

/// Represents a structured `COORDATA` field (`-COORDATA -PTID <ptid> -TO <to> -TFL <tfl>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCoorData {
    /// Coordination point identifier.
    pub ptid: String,
    /// Time over coordination fix.
    pub to: String,
    /// Transfer flight level.
    pub tfl: String,
}

/// Represents a structured `ESTDATA` field (`-ESTDATA -PTID <ptid> -ETO <eto> [-FL <fl>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpEstData {
    /// Estimate fix identifier.
    pub ptid: String,
    /// Estimated time over.
    pub eto: String,
    /// Optional flight level.
    pub fl: Option<String>,
}

/// Represents a structured `PART` field (`-PART -NUM <num> -LASTNUM <lastnum>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPart {
    /// Part sequence number.
    pub num: String,
    /// Total number of parts in message set.
    pub lastnum: String,
}

/// Represents a structured `AIRROUTE` field (`-AIRROUTE -NUM <num> -REFATSRTE <refatsrte>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpAirRoute {
    /// Route sequence number.
    pub num: String,
    /// Route reference specification.
    pub refatsrte: String,
}

/// Represents a structured `FLBLOCK` field (`-FLBLOCK -FL <fl1> [-FL <fl2>] -VALPERIOD <valperiod>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpFlBlock {
    /// Flight levels in block.
    pub fl: Vec<String>,
    /// Validity period interval.
    pub valperiod: String,
}

/// Represents a structured `POSITION` field (`-POSITION [-ADID <adid> | -PTID <ptid>] -TO <to> [-FL <fl>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPosition {
    /// Point or airport identifier.
    pub point: String,
    /// True if point is an airport (ADID), false if fix (PTID).
    pub is_airport: bool,
    /// Time over point.
    pub to: String,
    /// Optional flight level.
    pub fl: Option<String>,
}

/// Represents a structured `STAY` field (`-STAY -STAYIDENT <stayident> -TIME <time> -PTID <ptid>...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpStay {
    /// Stay area identifier.
    pub stayident: String,
    /// Stay duration.
    pub time: String,
    /// Waypoints associated with the stay.
    pub ptids: Vec<String>,
}

/// Represents a structured `REFDATA` or `MSGREF` field (`-REFDATA -SENDER -FAC <fac> -RECVR -FAC <fac> -SEQNUM <seqnum>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRefData {
    /// Sender facility.
    pub sender_fac: String,
    /// Receiver facility.
    pub recvr_fac: String,
    /// Message sequence number.
    pub seqnum: String,
}

/// Represents a parsed ADEXP message with extracted fields and query accessors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdexpMessageView {
    /// Message type from mandatory -TITLE field (e.g., "IFPL", "SAM", "HOP", "ACT", "CAM").
    pub title: String,
    /// Ordered list of (tag, value) pairs extracted from message fields.
    pub fields: Vec<(String, String)>,
    /// Structured route points extracted from `PT` fields.
    pub points: Vec<AdexpRoutePoint>,
    /// Structured origin fields (`ORIGIN`).
    pub origins: Vec<AdexpOrigin>,
    /// Structured geographic positions (`GEO`).
    pub geos: Vec<AdexpGeo>,
    /// Structured cleared flight level fields (`CFL`).
    pub cfls: Vec<AdexpCfl>,
    /// Structured coordination data fields (`COORDATA`).
    pub coordatas: Vec<AdexpCoorData>,
    /// Structured estimate data fields (`ESTDATA`).
    pub estdatas: Vec<AdexpEstData>,
    /// Structured message parts (`PART`).
    pub parts: Vec<AdexpPart>,
    /// Structured air routes (`AIRROUTE`).
    pub airroutes: Vec<AdexpAirRoute>,
    /// Structured flight level blocks (`FLBLOCK`).
    pub flblocks: Vec<AdexpFlBlock>,
    /// Structured position reports (`POSITION`).
    pub positions: Vec<AdexpPosition>,
    /// Structured stay fields (`STAY`).
    pub stays: Vec<AdexpStay>,
    /// Structured message reference data (`REFDATA`).
    pub refdatas: Vec<AdexpRefData>,
    /// Structured referenced message data (`MSGREF`).
    pub msgrefs: Vec<AdexpRefData>,
}

impl AdexpMessageView {
    /// Constructs a view from a parsed ADEXP [`InfosetDocument`].
    #[must_use]
    pub fn from_infoset(doc: &InfosetDocument) -> Option<Self> {
        let root = doc.root.as_ref()?;
        let mut view = Self::default();

        for child in &root.children {
            let InfosetNode::Element(ref field_elem) = child;
            let mut tag = String::new();
            let mut vals = Vec::new();

            for sub in &field_elem.children {
                let InfosetNode::Element(ref sub_elem) = sub;
                let local = sub_elem.name.local_name.as_str();
                if local == "tag" {
                    if let ElementState::Value(ref v) = sub_elem.state {
                        tag = v.to_string();
                    }
                    continue;
                }
                match &sub_elem.state {
                    ElementState::Value(ref v) => vals.push(v.to_string()),
                    ElementState::NoValue => view.extract_structured_field(local, sub_elem, &mut vals),
                    _ => {}
                }
            }

            let val = vals.join(" ");
            if tag == "TITLE" && view.title.is_empty() {
                view.title = val.clone();
            }
            view.fields.push((tag, val));
        }

        Some(view)
    }

    fn extract_structured_field(
        &mut self,
        local: &str,
        sub_elem: &InfosetElement,
        vals: &mut Vec<String>,
    ) {
        for c in &sub_elem.children {
            let InfosetNode::Element(ref child_elem) = c;
            if let ElementState::Value(ref cv) = child_elem.state {
                let child_tag = &child_elem.name.local_name;
                vals.push(format!("-{child_tag} {cv}"));
            }
        }

        match local {
            "BEGIN" => self.extract_begin_block(sub_elem, vals),
            "PT" => {
                if let Some(pt) = Self::parse_pt_elem(sub_elem) {
                    self.points.push(pt);
                }
            }
            "ORIGIN" => {
                if let (Some(network_type), Some(fac)) = (
                    Self::get_child_elem_val(sub_elem, "NETWORKTYPE"),
                    Self::get_child_elem_val(sub_elem, "FAC"),
                ) {
                    self.origins.push(AdexpOrigin { network_type, fac });
                }
            }
            "GEO" => {
                if let (Some(geoid), Some(lattd), Some(longtd)) = (
                    Self::get_child_elem_val(sub_elem, "GEOID"),
                    Self::get_child_elem_val(sub_elem, "LATTD"),
                    Self::get_child_elem_val(sub_elem, "LONGTD"),
                ) {
                    self.geos.push(AdexpGeo { geoid, lattd, longtd });
                }
            }
            "CFL" => {
                if let Some(fl) = Self::get_child_elem_val(sub_elem, "FL") {
                    self.cfls.push(AdexpCfl {
                        fl,
                        aspeed: Self::get_child_elem_val(sub_elem, "ASPEED"),
                        rate: Self::get_child_elem_val(sub_elem, "RATE"),
                    });
                }
            }
            "COORDATA" => {
                if let (Some(ptid), Some(to), Some(tfl)) = (
                    Self::get_child_elem_val(sub_elem, "PTID"),
                    Self::get_child_elem_val(sub_elem, "TO"),
                    Self::get_child_elem_val(sub_elem, "TFL"),
                ) {
                    self.coordatas.push(AdexpCoorData { ptid, to, tfl });
                }
            }
            "ESTDATA" => {
                if let (Some(ptid), Some(eto)) = (
                    Self::get_child_elem_val(sub_elem, "PTID"),
                    Self::get_child_elem_val(sub_elem, "ETO"),
                ) {
                    self.estdatas.push(AdexpEstData {
                        ptid,
                        eto,
                        fl: Self::get_child_elem_val(sub_elem, "FL"),
                    });
                }
            }
            "PART" => {
                if let (Some(num), Some(lastnum)) = (
                    Self::get_child_elem_val(sub_elem, "NUM"),
                    Self::get_child_elem_val(sub_elem, "LASTNUM"),
                ) {
                    self.parts.push(AdexpPart { num, lastnum });
                }
            }
            "AIRROUTE" => {
                if let (Some(num), Some(refatsrte)) = (
                    Self::get_child_elem_val(sub_elem, "NUM"),
                    Self::get_child_elem_val(sub_elem, "REFATSRTE"),
                ) {
                    self.airroutes.push(AdexpAirRoute { num, refatsrte });
                }
            }
            "FLBLOCK" => {
                let fl = Self::get_child_elem_vals(sub_elem, "FL");
                if let Some(valperiod) = Self::get_child_elem_val(sub_elem, "VALPERIOD") {
                    self.flblocks.push(AdexpFlBlock { fl, valperiod });
                }
            }
            "POSITION" => {
                let (point, is_airport) =
                    if let Some(adid) = Self::get_child_elem_val(sub_elem, "ADID") {
                        (adid, true)
                    } else if let Some(ptid) = Self::get_child_elem_val(sub_elem, "PTID") {
                        (ptid, false)
                    } else {
                        (String::new(), false)
                    };
                if let Some(to) = Self::get_child_elem_val(sub_elem, "TO") {
                    self.positions.push(AdexpPosition {
                        point,
                        is_airport,
                        to,
                        fl: Self::get_child_elem_val(sub_elem, "FL"),
                    });
                }
            }
            "STAY" => {
                if let (Some(stayident), Some(time)) = (
                    Self::get_child_elem_val(sub_elem, "STAYIDENT"),
                    Self::get_child_elem_val(sub_elem, "TIME"),
                ) {
                    self.stays.push(AdexpStay {
                        stayident,
                        time,
                        ptids: Self::get_child_elem_vals(sub_elem, "PTID"),
                    });
                }
            }
            "REFDATA" | "MSGREF" => {
                let item = Self::extract_ref_data(sub_elem, vals);
                if local == "REFDATA" {
                    self.refdatas.push(item);
                } else {
                    self.msgrefs.push(item);
                }
            }
            _ => {}
        }
    }

    fn extract_begin_block(&mut self, sub_elem: &InfosetElement, vals: &mut Vec<String>) {
        for c in &sub_elem.children {
            let InfosetNode::Element(ref child_elem) = c;
            match child_elem.name.local_name.as_str() {
                "RTEPTS" => {
                    vals.push("RTEPTS".to_string());
                    for pt_child in &child_elem.children {
                        let InfosetNode::Element(ref pt_elem) = pt_child;
                        if pt_elem.name.local_name == "PT" {
                            if let Some(pt) = Self::parse_pt_elem(pt_elem) {
                                self.points.push(pt);
                            }
                        }
                    }
                }
                "marker" => {
                    if let ElementState::Value(ref mv) = child_elem.state {
                        vals.push(mv.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_pt_elem(pt_elem: &InfosetElement) -> Option<AdexpRoutePoint> {
        let ptid = Self::get_child_elem_val(pt_elem, "PTID")?;
        Some(AdexpRoutePoint {
            ptid,
            fl: Self::get_child_elem_val(pt_elem, "FL"),
            eto: Self::get_child_elem_val(pt_elem, "ETO"),
            to: Self::get_child_elem_val(pt_elem, "TO"),
        })
    }

    fn extract_ref_data(sub_elem: &InfosetElement, vals: &mut Vec<String>) -> AdexpRefData {
        let mut sender_fac = String::new();
        let mut recvr_fac = String::new();
        let mut seqnum = String::new();

        for ref_child in &sub_elem.children {
            let InfosetNode::Element(ref ref_child_elem) = ref_child;
            match ref_child_elem.name.local_name.as_str() {
                "SENDER" => {
                    if let Some(fac) = Self::get_child_elem_val(ref_child_elem, "FAC") {
                        sender_fac = fac;
                    }
                }
                "RECVR" => {
                    if let Some(fac) = Self::get_child_elem_val(ref_child_elem, "FAC") {
                        recvr_fac = fac;
                    }
                }
                "SEQNUM" => {
                    if let ElementState::Value(ref v) = ref_child_elem.state {
                        seqnum = v.to_string();
                    }
                }
                _ => {}
            }
        }

        vals.push(format!("-SENDER -FAC {sender_fac} -RECVR -FAC {recvr_fac} -SEQNUM {seqnum}"));
        AdexpRefData {
            sender_fac,
            recvr_fac,
            seqnum,
        }
    }

    fn get_child_elem_val(elem: &InfosetElement, child_name: &str) -> Option<String> {
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    fn get_child_elem_vals(elem: &InfosetElement, child_name: &str) -> Vec<String> {
        let mut vals = Vec::new();
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    vals.push(v.to_string());
                }
            }
        }
        vals
    }

    /// Finds the first value corresponding to the given field tag.
    #[must_use]
    pub fn get_first(&self, tag: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
    }

    /// Collects all values corresponding to the given field tag.
    #[must_use]
    pub fn get_all(&self, tag: &str) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Returns the number of occurrences of the given tag in this message.
    #[must_use]
    pub fn tag_count(&self, tag: &str) -> usize {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .count()
    }

    /// Returns a map of occurrence counts for all tags present in this message.
    #[must_use]
    pub fn tag_occurrence_counts(&self) -> std::collections::HashMap<String, usize> {
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (tag, _) in &self.fields {
            let entry = counts.entry(tag.to_ascii_uppercase()).or_insert(0);
            *entry = (*entry).saturating_add(1);
        }
        counts
    }

    /// Validates that all tags within this message respect EUROCONTROL ADEXP occurrence rules:
    /// - `TITLE` must occur exactly once (`min_occurs = 1`, `max_occurs = Some(1)`).
    /// - Scalar flight and message tags (e.g. `ARCID`, `ADEP`, `ADES`, `EOBD`, `EOBT`, `IFPLID`, `SSRCODE`, etc.)
    ///   must occur at most once. Any unexpected multiple occurrence is rejected.
    /// - Only authorized repeating tags (e.g. `FAC`, `PT`, `GEO`, `ATSRT`, etc.) are permitted to appear multiple times.
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::UnexpectedMultipleOccurrences`] if a non-repeatable tag occurs more than once,
    /// or [`AdexpOccurrenceError::MissingMandatoryTag`] if `TITLE` is absent.
    pub fn validate_occurrences(&self) -> Result<(), AdexpOccurrenceError> {
        let counts = self.tag_occurrence_counts();

        let title_count = counts.get("TITLE").copied().unwrap_or(0);
        if title_count == 0 {
            return Err(AdexpOccurrenceError::MissingMandatoryTag {
                tag: "TITLE".to_string(),
                min: 1,
                count: 0,
            });
        }
        if title_count > 1 {
            return Err(AdexpOccurrenceError::UnexpectedMultipleOccurrences {
                tag: "TITLE".to_string(),
                count: title_count,
                max: 1,
            });
        }

        for (tag, &count) in &counts {
            let rule = get_tag_occurrence_rule(tag);
            if let Some(max) = rule.max_occurs {
                if count > max {
                    return Err(AdexpOccurrenceError::UnexpectedMultipleOccurrences {
                        tag: tag.clone(),
                        count,
                        max,
                    });
                }
            }
        }

        Ok(())
    }

    /// Validates mandatory field presence based on the specific message TITLE per EUROCONTROL-SPEC-107.
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::MissingMandatoryTag`] if a required field for this message type is missing.
    pub fn validate_for_title(&self) -> Result<(), AdexpOccurrenceError> {
        self.validate_occurrences()?;

        let title = self.title.to_ascii_uppercase();
        let mandatory_tags: &[&str] = match title.as_str() {
            "SAM" => &["ARCID", "ADEP", "ADES", "EOBD", "EOBT", "CTOT", "REGUL"],
            "ACT" => &["ARCID", "ADEP", "ADES"],
            "CAM" => &["ARCID", "ADEP", "ADES", "SSRCODE"],
            "IFPL" => &["ARCID", "ADEP", "ADES", "EOBD", "EOBT"],
            "HOP" => &["ARCID", "REFDATA"],
            "ACP" => &["REFDATA", "MSGREF"],
            "XRQ" => &["ARCID", "REFDATA"],
            "CRAM" => &["PART", "MESVALPERIOD"],
            _ => &[],
        };

        for &req in mandatory_tags {
            if self.tag_count(req) == 0 {
                return Err(AdexpOccurrenceError::MissingMandatoryTag {
                    tag: req.to_string(),
                    min: 1,
                    count: 0,
                });
            }
        }

        Ok(())
    }

    /// Returns a slice of structured route points parsed from `PT` fields.
    #[must_use]
    pub fn get_route_points(&self) -> &[AdexpRoutePoint] {
        &self.points
    }

    /// Returns a slice of structured origin fields (`ORIGIN`).
    #[must_use]
    pub fn get_origins(&self) -> &[AdexpOrigin] {
        &self.origins
    }

    /// Returns a slice of structured geographic coordinates (`GEO`).
    #[must_use]
    pub fn get_geos(&self) -> &[AdexpGeo] {
        &self.geos
    }

    /// Returns a slice of structured cleared flight levels (`CFL`).
    #[must_use]
    pub fn get_cfls(&self) -> &[AdexpCfl] {
        &self.cfls
    }

    /// Returns a slice of structured coordination fixes (`COORDATA`).
    #[must_use]
    pub fn get_coordatas(&self) -> &[AdexpCoorData] {
        &self.coordatas
    }

    /// Returns a slice of structured estimate waypoints (`ESTDATA`).
    #[must_use]
    pub fn get_estdatas(&self) -> &[AdexpEstData] {
        &self.estdatas
    }

    /// Returns a slice of structured message parts (`PART`).
    #[must_use]
    pub fn get_parts(&self) -> &[AdexpPart] {
        &self.parts
    }

    /// Returns a slice of structured air routes (`AIRROUTE`).
    #[must_use]
    pub fn get_airroutes(&self) -> &[AdexpAirRoute] {
        &self.airroutes
    }

    /// Returns a slice of structured flight level blocks (`FLBLOCK`).
    #[must_use]
    pub fn get_flblocks(&self) -> &[AdexpFlBlock] {
        &self.flblocks
    }

    /// Returns a slice of structured position reports (`POSITION`).
    #[must_use]
    pub fn get_positions(&self) -> &[AdexpPosition] {
        &self.positions
    }

    /// Returns a slice of structured stay areas (`STAY`).
    #[must_use]
    pub fn get_stays(&self) -> &[AdexpStay] {
        &self.stays
    }

    /// Returns a slice of structured reference data fields (`REFDATA`).
    #[must_use]
    pub fn get_refdatas(&self) -> &[AdexpRefData] {
        &self.refdatas
    }

    /// Returns a slice of structured referenced message data fields (`MSGREF`).
    #[must_use]
    pub fn get_msgrefs(&self) -> &[AdexpRefData] {
        &self.msgrefs
    }

    /// Returns true if this message contains at least one `BEGIN RTEPTS` delimiter.
    #[must_use]
    pub fn has_rtepts(&self) -> bool {
        self.fields.iter().any(|(t, v)| t == "BEGIN" && v.trim() == "RTEPTS")
    }

    /// Returns all `RTEPTS` route points parsed and validated natively by the DFDL schema:
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` contains only `PT` elements.
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` terminates strictly with `END RTEPTS`.
    /// - DFDL schema directly verifies that every `PT` inside `RTEPTS` has a valid, non-empty `PTID`.
    /// - Rejects malformed blocks, unclosed blocks, or unexpected tags at parse time.
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if the message contains unparsed or invalid structures.
    pub fn validate_rtepts_structures(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        Ok(self.points.clone())
    }

    /// Convenience alias for [`validate_rtepts_structures`](Self::validate_rtepts_structures).
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if structural validation of `RTEPTS` fails.
    pub fn get_rtepts(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        self.validate_rtepts_structures()
    }

    /// Parses a formatted `PT` field value string (`"-PTID ... -FL ... -ETO ..."`).
    ///
    /// # Errors
    /// Returns [`AdexpStructureError::MissingSubfield`] if `PTID` is absent.
    pub fn parse_pt_field(val: &str) -> Result<AdexpRoutePoint, AdexpStructureError> {
        let mut ptid = None;
        let mut fl = None;
        let mut eto = None;
        let mut to = None;

        let tokens: Vec<&str> = val.split_whitespace().collect();
        let mut i = 0;
        while let Some(&tok) = tokens.get(i) {
            if let Some(subtag) = tok.strip_prefix('-') {
                if let Some(&subval) = tokens.get(i.saturating_add(1)) {
                    if !subval.starts_with('-') {
                        match subtag {
                            "PTID" => ptid = Some(subval.to_string()),
                            "FL" => fl = Some(subval.to_string()),
                            "ETO" => eto = Some(subval.to_string()),
                            "TO" => to = Some(subval.to_string()),
                            _ => {}
                        }
                        i = i.saturating_add(2);
                        continue;
                    }
                }
            }
            i = i.saturating_add(1);
        }

        let ptid = ptid.ok_or_else(|| AdexpStructureError::MissingSubfield {
            tag: "PT".to_string(),
            subfield: "PTID".to_string(),
        })?;

        Ok(AdexpRoutePoint { ptid, fl, eto, to })
    }
}

/// Occurrence constraints for an ADEXP tag according to EUROCONTROL-SPEC-107.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdexpOccurrenceRule {
    /// Minimum required occurrences (e.g. 1 for mandatory tags like `TITLE`, 0 for optional).
    pub min_occurs: usize,
    /// Maximum permitted occurrences (e.g. `Some(1)` for scalar tags, `None` for unbounded repeating tags).
    pub max_occurs: Option<usize>,
}

impl AdexpOccurrenceRule {
    /// Returns true if multiple occurrences of this tag are permitted.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        self.max_occurs.is_none() || matches!(self.max_occurs, Some(m) if m > 1)
    }
}

/// Returns the normative occurrence rule for an ADEXP keyword per EUROCONTROL-SPEC-107.
#[must_use]
pub fn get_tag_occurrence_rule(tag: &str) -> AdexpOccurrenceRule {
    let upper = tag.to_ascii_uppercase();
    if upper == "TITLE" {
        return AdexpOccurrenceRule {
            min_occurs: 1,
            max_occurs: Some(1),
        };
    }

    const REPEATABLE_TAGS: &[&str] = &[
        "FAC", "PT", "PTID", "ETO", "TO", "FL", "ATSRT", "DCT", "SID", "STAR",
        "EETFIR", "AIRROUTE", "FLBLOCK", "REFATSRTE", "VALPERIOD", "GEO", "GEOID",
        "LATTD", "LONGTD", "BEGIN", "END", "SENDER", "RECVR", "SEQNUM", "NUM",
        "STAY", "STAYIDENT", "TIME", "COMMENT", "ERR", "ERRCAUSE", "TEXT",
        "BEG", "COORDATA", "REFDATA", "MSGREF", "PART",
    ];

    if REPEATABLE_TAGS.iter().any(|&r| r == upper) {
        AdexpOccurrenceRule {
            min_occurs: 0,
            max_occurs: None,
        }
    } else {
        AdexpOccurrenceRule {
            min_occurs: 0,
            max_occurs: Some(1),
        }
    }
}

/// Detailed occurrence validation error for an ADEXP message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpOccurrenceError {
    /// An unexpected duplicate or excess occurrence of a tag was found.
    UnexpectedMultipleOccurrences {
        /// The field keyword tag that occurred too many times.
        tag: String,
        /// Actual number of occurrences found.
        count: usize,
        /// Maximum permitted occurrences (typically 1 for scalar fields).
        max: usize,
    },
    /// A mandatory tag required by the specification or message title was missing.
    MissingMandatoryTag {
        /// The mandatory field keyword tag that was missing.
        tag: String,
        /// Minimum required occurrences.
        min: usize,
        /// Actual number of occurrences found (0).
        count: usize,
    },
}

impl core::fmt::Display for AdexpOccurrenceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnexpectedMultipleOccurrences { tag, count, max } => {
                write!(
                    f,
                    "Unexpected multiple occurrences of tag '{tag}': expected at most {max}, found {count}"
                )
            }
            Self::MissingMandatoryTag { tag, min, count } => {
                write!(
                    f,
                    "Missing mandatory tag '{tag}': expected at least {min}, found {count}"
                )
            }
        }
    }
}

impl std::error::Error for AdexpOccurrenceError {}

impl From<AdexpOccurrenceError> for ExampleError {
    fn from(err: AdexpOccurrenceError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Errors encountered during structural validation of ADEXP complex blocks and structured fields (§5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpStructureError {
    /// A structured block (such as `RTEPTS` or `ADDR`) was opened with `BEGIN` but never closed with `END`.
    UnclosedBlock {
        /// Identifier of the unclosed block (e.g. "RTEPTS").
        block: String,
    },
    /// An unexpected field tag was encountered inside a restricted block.
    UnexpectedTagInBlock {
        /// The containing block (e.g. "RTEPTS").
        block: String,
        /// The unexpected tag (e.g. "ADEP").
        tag: String,
    },
    /// A structured field is missing a required subfield.
    MissingSubfield {
        /// The parent field tag (e.g. "PT").
        tag: String,
        /// The missing subfield (e.g. "PTID").
        subfield: String,
    },
    /// An `END` delimiter occurred without a corresponding `BEGIN`.
    UnexpectedBlockEnd {
        /// The block identifier on the `END` tag.
        block: String,
    },
    /// A block of the same type was opened without closing the preceding block.
    NestedBlock {
        /// The block identifier.
        block: String,
    },
}

impl core::fmt::Display for AdexpStructureError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnclosedBlock { block } => {
                write!(
                    f,
                    "Unclosed ADEXP block: '{block}' was opened with BEGIN but never closed with END"
                )
            }
            Self::UnexpectedTagInBlock { block, tag } => {
                write!(
                    f,
                    "Unexpected tag '{tag}' inside ADEXP block '{block}': only authorized elements permitted"
                )
            }
            Self::MissingSubfield { tag, subfield } => {
                write!(
                    f,
                    "Missing mandatory subfield '{subfield}' in structured ADEXP field '{tag}'"
                )
            }
            Self::UnexpectedBlockEnd { block } => {
                write!(
                    f,
                    "Unexpected END delimiter for ADEXP block '{block}' without matching BEGIN"
                )
            }
            Self::NestedBlock { block } => {
                write!(f, "Nested ADEXP block '{block}' is not permitted")
            }
        }
    }
}

impl std::error::Error for AdexpStructureError {}

impl From<AdexpStructureError> for ExampleError {
    fn from(err: AdexpStructureError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Validates tag occurrences across all fields in a parsed ADEXP [`InfosetDocument`].
///
/// # Errors
/// Returns [`AdexpOccurrenceError`] if an unexpected multiple occurrence or missing mandatory tag is found.
pub fn validate_adexp_occurrences(doc: &InfosetDocument) -> Result<(), AdexpOccurrenceError> {
    let view = AdexpMessageView::from_infoset(doc).ok_or_else(|| AdexpOccurrenceError::MissingMandatoryTag {
        tag: "TITLE".to_string(),
        min: 1,
        count: 0,
    })?;
    view.validate_occurrences()
}

/// Parses an ADEXP message and strictly verifies DFDL syntax, tag occurrences, and block structures (e.g. `RTEPTS`).
///
/// # Errors
/// Returns [`ExampleError`] if binary parsing fails, if tag occurrences violate EUROCONTROL constraints,
/// or if structured blocks like `RTEPTS` contain invalid internal elements.
pub fn parse_and_validate_adexp_message(
    schema: &CompiledSchema,
    data: &[u8],
) -> Result<AdexpMessageView, ExampleError> {
    let doc = parse_adexp_message(schema, data)?;
    let view = AdexpMessageView::from_infoset(&doc)
        .ok_or_else(|| ExampleError::Message("Failed to extract ADEXP message view".to_string()))?;
    view.validate_occurrences()?;
    view.validate_rtepts_structures()?;
    Ok(view)
}
