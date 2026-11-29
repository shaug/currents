//! Role-specific identity/reference index. Provenance UUIDs are not record FKs.
use currents_types::*;
use serde_json::Value;

pub(crate) struct Definition {
    pub kind: String,
    pub id: String,
    pub version: i64,
    pub family: bool,
}
#[derive(Clone)]
pub(crate) struct Reference {
    pub kinds: Vec<String>,
    pub id: String,
    pub version: Option<i64>,
}
pub(crate) struct Content {
    pub digest: Digest,
    pub size: Option<i64>,
}
pub(crate) struct Metadata {
    pub kind: String,
    pub definitions: Vec<Definition>,
    pub references: Vec<Reference>,
    pub contents: Vec<Content>,
    unsupported: bool,
    pub prefixes: Vec<u64>,
}
const RECORDS: &[&str] = &[
    "DatasetPolicy",
    "DatasetPolicyRevision",
    "DateConversionPolicy",
    "FrozenAccountingManifest",
    "UnitCatalog",
    "AccountComponent",
    "AccountCatalogRevision",
    "ActivityAdoption",
    "PendingExpiry",
    "AccountAlias",
    "OwnershipPerimeter",
    "ImportReceipt",
    "ObservationVersion",
    "AddressedParseProduct",
    "FinancialEvent",
    "FinancialLeg",
    "Association",
    "AssociationRevision",
    "RelationshipCapture",
    "RelationshipParseRevision",
    "Decision",
    "Recognition",
    "RecognitionCorrectionRevision",
    "AccountingSegment",
    "SegmentReemission",
    "ReconciliationClaim",
    "ReconciliationDisposition",
    "Organization",
    "OrganizationAssignment",
    "OrganizationProposal",
    "RuleDefinition",
    "RuleGrant",
    "Rule",
    "Review",
    "Commitment",
    "Scenario",
    "ForecastRun",
    "Security",
    "Position",
    "Trade",
    "HoldingsSnapshot",
    "Reinvestment",
    "CorporateAction",
    "FxExchange",
    "FxRates",
    "ManualObservation",
    "DisposalBasis",
    "LoanPayment",
    "LotTransfer",
    "SplitCorrection",
];
const EVIDENCE: &[&str] = &[
    "ObservationVersion",
    "ImportReceipt",
    "AddressedParseProduct",
    "RelationshipCapture",
    "RelationshipParseRevision",
];

/// Result effects use family existence, not changed-record or latest-version semantics.
/// The canonical commit carries them directly; they are not synthetic item rows.
pub(crate) fn command_effects(effects: &EffectsV1) -> impl Iterator<Item = Reference> + '_ {
    effects
        .records
        .iter()
        .chain(&effects.invalidations)
        .map(|id| Reference {
            kinds: RECORDS.iter().map(|kind| (*kind).into()).collect(),
            id: id.0.to_string(),
            version: None,
        })
        .chain(effects.accounts.iter().map(|id| Reference {
            kinds: vec!["Account".into()],
            id: id.0.to_string(),
            version: None,
        }))
        .chain(effects.amounts.iter().map(|amount| Reference {
            kinds: vec!["Unit".into()],
            id: amount.unit_id.0.to_string(),
            version: None,
        }))
}

impl Metadata {
    fn define(&mut self, kind: &str, id: &Value, version: i64, family: bool) {
        if let Some(id) = id.as_str() {
            self.definitions.push(Definition {
                kind: kind.into(),
                id: id.into(),
                version,
                family,
            });
        }
    }
    fn reference(&mut self, kinds: &[&str], id: &Value, version: Option<i64>) {
        if let Some(id) = id.as_str() {
            self.references.push(Reference {
                kinds: kinds.iter().map(|s| (*s).into()).collect(),
                id: id.into(),
                version,
            });
        }
    }
    fn many(&mut self, kinds: &[&str], v: &Value) {
        if let Some(values) = v.as_array() {
            for id in values {
                self.reference(kinds, id, None);
            }
        }
    }
    fn content(&mut self, v: &Value) -> Result<(), EngineError> {
        let r: ContentReferenceV1 =
            serde_json::from_value(v.clone()).map_err(|_| EngineError::invalid())?;
        self.contents.push(Content {
            digest: r.digest,
            size: Some(i64::try_from(r.byte_count.0).map_err(|_| EngineError::invalid())?),
        });
        Ok(())
    }
    fn policy(&mut self, v: &Value) {
        self.reference(&["DatasetPolicy"], &v["id"], v["version"].as_i64());
    }
    fn allocations(&mut self, v: &Value) {
        if let Some(values) = v.as_array() {
            for a in values {
                self.allocation(a);
            }
        }
    }
    fn allocation(&mut self, a: &Value) {
        self.reference(&["ObservationVersion"], &a["observation"], None);
        self.reference(&["Facet"], &scoped(&a["observation"], &a["facet"]), None);
    }
    fn adopted_source(&mut self, source: &Value) {
        self.reference(&["ObservationVersion"], &source["observation"], None);
        self.reference(&["AddressedParseProduct"], &source["parse_product"], None);
        self.reference(
            &["Facet"],
            &scoped(&source["observation"], &source["facet"]),
            None,
        );
    }
    fn interpretation(&mut self, v: &Value) {
        self.many(EVIDENCE, &v["evidence"]);
        if v["state"] == "Known" {
            self.many(EVIDENCE, &v["value"]["evidence"]);
        }
    }
    // Amount and account roles are stable across nested record values. Source identities,
    // actor/grant UUIDs and opaque text are deliberately never traversed as references.
    fn values(&mut self, v: &Value) {
        match v {
            Value::Object(map) => {
                if map.contains_key("through_commit") && map.contains_key("dataset_id") {
                    self.reference(&["Dataset"], &v["dataset_id"], None);
                    self.reference(
                        &["DatasetCatalog"],
                        &v["dataset_id"],
                        v["unit_catalog_version"].as_i64(),
                    );
                    if let Ok(commit) =
                        serde_json::from_value::<CommitSeq>(v["through_commit"].clone())
                    {
                        self.prefixes.push(commit.0);
                    }
                }
                if map.contains_key("coefficient") && map.contains_key("scale") {
                    self.reference(&["Unit"], &v["unit_id"], None);
                }
                for (k, x) in map {
                    if k == "account_id" || k == "account" {
                        self.reference(&["Account"], x, None);
                    }
                    self.values(x);
                }
            }
            Value::Array(v) => {
                for x in v {
                    self.values(x)
                }
            }
            _ => {}
        }
    }
    fn planned_legs(&mut self, v: &Value, commitment: &Value) {
        if let Some(legs) = v.as_array() {
            for leg in legs {
                self.define("PlannedLeg", &scoped(commitment, &leg["id"]), 0, true);
                self.settlement(&leg["settlement"]);
            }
        }
    }
    fn settlement(&mut self, v: &Value) {
        if v["kind"] == "HolidayCalendar" {
            // No versioned calendar definition exists in C02 yet.
            self.unsupported = true;
        }
    }
    fn commitment(&mut self, v: &Value) -> Result<(), EngineError> {
        self.content(&v["calendar_data"]["timezone_data"])?;
        if !v["supersession"].is_null() {
            self.reference(
                &["Commitment"],
                &v["id"],
                v["supersession"]["prior_version"].as_i64(),
            );
        }
        self.planned_legs(&v["legs"], &v["id"]);
        self.settlement(&v["settlement"]);
        self.interpretation(&v["provenance"]);
        if let Some(ex) = v["exceptions"].as_array() {
            for e in ex {
                self.planned_legs(&e["legs"], &v["id"]);
            }
        }
        Ok(())
    }
    fn occurrence_match(&mut self, v: &Value) {
        self.reference(&["Commitment"], &v["occurrence"]["commitment_id"], None);
        self.reference(
            &["PlannedLeg"],
            &scoped(&v["occurrence"]["commitment_id"], &v["planned_leg"]),
            None,
        );
        self.reference(&["FinancialLeg"], &v["economic_leg"], None);
    }
}
/// Describe `item`, one of a commit's `items`. Each pending adoption is
/// consumed once. A leg correction's new adoption takes over the consumption
/// of the adoption it retires: in the commit of the `ReplacedLegs` revision
/// that names it, it refers to the existing consumption instead of defining
/// it again.
pub(crate) fn describe_in(
    items: &[AuthoritativeRecordV1],
    item: &AuthoritativeRecordV1,
) -> Result<Metadata, EngineError> {
    let mut m = describe(item)?;
    let AuthoritativeRecordV1::ActivityAdoption(a) = item else {
        return Ok(m);
    };
    let replaces = |record: &AuthoritativeRecordV1| {
        matches!(record, AuthoritativeRecordV1::RecognitionCorrectionRevision(r)
            if matches!(r.remap_disposition,
                RecognitionCorrectionRemapV1::ReplacedLegs { replacement_adoption, .. }
                    if replacement_adoption == a.id))
    };
    if a.prior_pending.is_some() && items.iter().any(replaces) {
        let at = m
            .definitions
            .iter()
            .position(|d| d.kind == "PendingConsumption")
            .ok_or_else(EngineError::invalid)?;
        let consumption = m.definitions.remove(at);
        m.references.push(Reference {
            kinds: vec![consumption.kind],
            id: consumption.id,
            version: Some(consumption.version),
        });
    }
    Ok(m)
}
pub(crate) fn describe(record: &AuthoritativeRecordV1) -> Result<Metadata, EngineError> {
    let json = serde_json::to_value(record).map_err(|_| EngineError::invalid())?;
    let kind = json["kind"].as_str().ok_or_else(EngineError::invalid)?;
    let v = &json["value"];
    let mut m = Metadata {
        kind: kind.into(),
        definitions: vec![],
        references: vec![],
        contents: vec![],
        unsupported: false,
        prefixes: vec![],
    };
    if !v["id"].is_null() {
        m.define(kind, &v["id"], v["version"].as_i64().unwrap_or(0), false);
    }
    m.values(v);
    // Matching the enum, not only strings, makes a newly added variant a compile failure.
    match record {
        AuthoritativeRecordV1::AccountCatalogRevision(r) => {
            if r.schema_version != 1 {
                return Err(EngineError::version());
            }
            if r.id.0.is_nil()
                || r.id == r.component_id
                || r.prior_revision == Some(r.id)
                || r.component_id != r.catalog.component_id
                || r.account_id != r.catalog.account_id
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountComponent"], &v["component_id"], None);
            m.define(
                "CatalogComponentRevision",
                &scoped(&v["component_id"], &v["id"]),
                0,
                false,
            );
            m.reference(
                &["CatalogComponentRevision"],
                &scoped(&v["component_id"], &v["prior_revision"]),
                None,
            );
        }
        AuthoritativeRecordV1::RelationshipParseRevision(p) => {
            if p.schema_version != 1 || p.correction.schema_version != 1 {
                return Err(EngineError::version());
            }
            RelationshipSourceRowV1::validate_all(std::slice::from_ref(&p.row))?;
            if p.id.0.is_nil()
                || p.id == p.receipt_id
                || p.id == p.capture
                || p.profile.media_type != RELATIONSHIP_CORRECTION_MEDIA
                || p.profile.byte_count.0 > 1_048_576
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["ImportReceipt"], &v["receipt_id"], None);
            m.reference(&["RelationshipCapture"], &v["capture"], None);
            if p.prior_parse.is_some() {
                m.reference(&["RelationshipParseRevision"], &v["prior_parse"], None);
            }
            m.content(&v["profile"])?;
        }
        AuthoritativeRecordV1::RelationshipCapture(capture) => {
            if capture.schema_version != 1 {
                return Err(EngineError::version());
            }
            RelationshipSourceRowV1::validate_all(&capture.rows)?;
            if capture.id.0.is_nil()
                || capture.id == capture.receipt_id
                || capture.raw.media_type != RELATIONSHIP_SOURCE_MEDIA
                || capture.raw.byte_count.0 > 1_048_576
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["ImportReceipt"], &v["receipt_id"], None);
            m.content(&v["raw"])?;
        }
        AuthoritativeRecordV1::AssociationRevision(revision) => {
            if revision.schema_version != 1 {
                return Err(EngineError::version());
            }
            if revision.id.0.is_nil()
                || revision.root.0.is_nil()
                || revision.legs.is_empty()
                || revision.legs.len() > 1024
                || revision.captured_allocations.len() > 16384
                || revision.recognitions.len() > 1024
                || revision.superseded_adoptions.len() > 1024
                || revision.residuals.len() > 1024
                || revision.allocations.len() > 16384
                || revision.retired_recognitions.len() > 16384
            {
                return Err(EngineError::invalid());
            }
            match revision.prior_revision {
                None if revision.id == revision.root => {
                    m.define("AssociationRoot", &v["root"], 0, false);
                    m.define(
                        "AssociationRootKind",
                        &scoped(&v["root"], &v["kind"]),
                        0,
                        false,
                    );
                }
                Some(prior) if prior != revision.id && revision.id != revision.root => {
                    m.reference(
                        &["AssociationFamilyRevision"],
                        &scoped(&v["root"], &v["prior_revision"]),
                        None,
                    );
                    m.define("AssociationSuccessor", &v["prior_revision"], 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["AssociationRoot"], &v["root"], None);
            m.reference(
                &["AssociationRootKind"],
                &scoped(&v["root"], &v["kind"]),
                None,
            );
            m.define(
                "AssociationFamilyRevision",
                &scoped(&v["root"], &v["id"]),
                0,
                false,
            );
            m.many(&["FinancialLeg"], &v["legs"]);
            m.reference(&["FinancialLeg"], &v["survivor"], None);
            m.many(&["Recognition"], &v["retired_recognitions"]);
            m.many(&["Recognition"], &v["recognitions"]);
            m.many(&["ActivityAdoption"], &v["superseded_adoptions"]);
            for edge in v["captured_allocations"]
                .as_array()
                .ok_or_else(EngineError::invalid)?
            {
                m.reference(&["FinancialLeg"], &edge["leg"], None);
                m.reference(&["RelationshipCapture"], &edge["source"]["capture"], None);
                if !edge["source"]["parse_revision"].is_null() {
                    m.reference(
                        &["RelationshipParseRevision"],
                        &edge["source"]["parse_revision"],
                        None,
                    );
                }
            }

            for edge in v["allocations"]
                .as_array()
                .ok_or_else(EngineError::invalid)?
            {
                m.reference(&["FinancialLeg"], &edge["leg"], None);
                m.adopted_source(&edge["source"]);
            }
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::PendingExpiry(expiry) => {
            if expiry.schema_version != 1 {
                return Err(EngineError::version());
            }
            if expiry.id.0.is_nil()
                || expiry.pending_adoption.0.is_nil()
                || expiry.id == expiry.pending_adoption
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["PendingAdoption"], &v["pending_adoption"], None);
            m.define("PendingConsumption", &v["pending_adoption"], 0, false);
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::ActivityAdoption(a) => {
            if a.schema_version != 1 {
                return Err(EngineError::version());
            }
            if a.id.0.is_nil()
                || a.legs.is_empty()
                || a.legs.len() > 1024
                || a.facets.len() > 16384
                || a.legs
                    .iter()
                    .any(|leg| !a.facets.iter().any(|f| f.leg_id == *leg))
                || a.facets.iter().any(|f| !a.legs.contains(&f.leg_id))
            {
                return Err(EngineError::invalid());
            }
            match a.status {
                ActivityStatusV1::Pending => {
                    if a.recognition.is_some()
                        || a.prior_pending.is_some()
                        || a.opening.is_some()
                        || a.unresolved_account.is_some()
                    {
                        return Err(EngineError::invalid());
                    }
                    m.define("PendingAdoption", &v["id"], 0, false);
                }
                ActivityStatusV1::Posted => {
                    if a.recognition.is_none() {
                        return Err(EngineError::invalid());
                    }
                    m.reference(&["Recognition"], &v["recognition"], None);
                    if a.prior_pending.is_some() {
                        m.reference(&["PendingAdoption"], &v["prior_pending"], None);
                        m.define("PendingConsumption", &v["prior_pending"], 0, false);
                    }
                }
            }
            m.reference(&["FinancialEvent"], &v["event_id"], None);
            m.many(&["FinancialLeg"], &v["legs"]);
            for leg in v["legs"].as_array().ok_or_else(EngineError::invalid)? {
                m.define("AdoptedFinancialLeg", leg, 0, false);
            }
            for facet in v["facets"].as_array().ok_or_else(EngineError::invalid)? {
                m.adopted_source(&facet["source"]);
            }
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
            m.reference(&["Account"], &v["unresolved_account"], None);
            if let Some(opening) = &a.opening {
                if a.prior_pending.is_some() || opening.included_activity.len() > 4096 {
                    return Err(EngineError::invalid());
                }
                let opening = &v["opening"];
                m.reference(&["AccountingSegment"], &opening["segment_id"], None);
                m.reference(&["AccountComponent"], &opening["component_id"], None);
                m.adopted_source(&opening["evidence"]);
                for source in opening["included_activity"]
                    .as_array()
                    .ok_or_else(EngineError::invalid)?
                {
                    m.adopted_source(source);
                }
            }
        }
        AuthoritativeRecordV1::DateConversionPolicy(p) => {
            if p.version == 0 {
                return Err(EngineError::version());
            }
        }
        AuthoritativeRecordV1::FrozenAccountingManifest(manifest) => {
            if manifest.schema_version != 1
                || manifest.native_semantics != 1
                || manifest.instructions.byte_count.0 > 67_108_864
                || manifest.result_expectations.native_operation_count.0 > 20_000
            {
                return Err(EngineError::invalid());
            }
            m.content(&v["instructions"])?;
            m.prefixes.push(manifest.preconditions.through.0);
        }
        AuthoritativeRecordV1::Dataset(_) => {
            m.reference(&["UnitCatalog"], &v["unit_catalog"], None);
            m.reference(&["Unit"], &v["reporting_currency"], None);
        }
        AuthoritativeRecordV1::DatasetPolicy(_) => {
            m.reference(&["DatasetPolicy"], &v["opening_policy"], None);
            m.reference(&["DatasetPolicy"], &v["withholding_policy"], None);
        }
        AuthoritativeRecordV1::DatasetPolicyRevision(_) => {
            m.reference(&["DatasetPolicy"], &v["policy_id"], None);
        }
        AuthoritativeRecordV1::UnitCatalog(_) => {
            for u in v["units"].as_array().ok_or_else(EngineError::invalid)? {
                m.define("Unit", &u["id"], 0, true);
            }
        }
        AuthoritativeRecordV1::AccountComponent(_) => {
            m.define("Account", &v["account_id"], 0, true);
            m.reference(&["Unit"], &v["unit_id"], None);
            m.many(&["AccountComponent"], &v["overlapping_components"]);
        }
        AuthoritativeRecordV1::AccountAlias(_) | AuthoritativeRecordV1::OwnershipPerimeter(_) => {}
        AuthoritativeRecordV1::ImportReceipt(receipt) => {
            if receipt.complete && (receipt.truncated || receipt.result != ImportResult::Complete) {
                return Err(EngineError::invalid());
            }
            for c in v["contents"].as_array().ok_or_else(EngineError::invalid)? {
                m.content(c)?;
            }
        }
        AuthoritativeRecordV1::ObservationVersion(_) => {
            m.reference(&["ObservationVersion"], &v["prior_version"], None);
            m.reference(&["ObservationVersion"], &v["tombstone_of"], None);
            m.contents.push(Content {
                digest: serde_json::from_value(v["content_digest"].clone())
                    .map_err(|_| EngineError::invalid())?,
                size: None,
            });
        }
        AuthoritativeRecordV1::AddressedParseProduct(product) => {
            product.validate()?;
            let v = &v["product"];
            m.reference(&["ObservationVersion"], &v["source_version_id"], None);
            for facet in v["facets"].as_array().ok_or_else(EngineError::invalid)? {
                m.define(
                    "Facet",
                    &scoped(&v["source_version_id"], &facet["lineage_key"]),
                    0,
                    true,
                );
                m.many(&["Association"], &facet["relationships"]);
            }
        }
        AuthoritativeRecordV1::ParseProduct(_) => {
            m.reference(&["ObservationVersion"], &v["source_version_id"], None);
            for facet in v["facets"].as_array().ok_or_else(EngineError::invalid)? {
                m.define(
                    "Facet",
                    &scoped(&v["source_version_id"], &facet["lineage_key"]),
                    0,
                    true,
                );
                m.many(&["Association"], &facet["relationships"]);
            }
        }
        AuthoritativeRecordV1::FinancialEvent(_) => {
            m.many(&["FinancialLeg"], &v["legs"]);
            m.many(&["Association"], &v["relationships"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::FinancialLeg(_) => {
            m.reference(&["FinancialEvent"], &v["event_id"], None);
            m.many(&["Association"], &v["relationships"]);
            m.allocations(&v["allocations"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::Association(_) => {
            m.many(&["FinancialLeg"], &v["legs"]);
            m.reference(&["FinancialLeg"], &v["survivor"], None);
            m.many(&["Recognition"], &v["corrections"]);
            m.allocations(&v["allocations"]);
        }
        AuthoritativeRecordV1::Allocation(_) => m.allocation(v),
        AuthoritativeRecordV1::Decision(_) => {
            m.many(RECORDS, &v["references"]);
            m.many(RECORDS, &v["adopted_result"]);
            m.many(&["Decision"], &v["corrections"]);
            m.many(&["Decision"], &v["supersedes"]);
            m.policy(&v["policy"]);
        }
        AuthoritativeRecordV1::Recognition(_) => {
            m.many(&["FinancialLeg"], &v["leg_ids"]);
            m.allocations(&v["evidence_allocations"]);
            m.reference(
                &["DateConversionPolicy"],
                &v["date_policy"]["id"],
                v["date_policy"]["version"].as_i64(),
            );
            for posting in v["postings"].as_array().ok_or_else(EngineError::invalid)? {
                m.define("Posting", &posting["id"], 0, false);
            }
        }
        AuthoritativeRecordV1::RecognitionCorrectionRevision(r) => {
            if r.schema_version != r.remap_disposition.schema_version() {
                return Err(EngineError::version());
            }
            if let RecognitionCorrectionRemapV1::ReinterpretedStableLegs(_) = &r.remap_disposition {
                let new = &v["remap_disposition"]["ReinterpretedStableLegs"];
                m.policy(&new["governing_policy"]);
                m.reference(&["Account"], &new["unresolved_account"], None);
                m.many(&["Account"], &new["changed_accounts"]);
            }
            if let RecognitionCorrectionRemapV1::ReplacedLegs {
                retired_adoption,
                replacement_adoption,
            } = &r.remap_disposition
            {
                if retired_adoption == replacement_adoption {
                    return Err(EngineError::invalid());
                }
                let replaced = &v["remap_disposition"]["ReplacedLegs"];
                // A loan payment resolution names the two payments.
                let owners = ["ActivityAdoption", "LoanPayment"];
                m.reference(&owners, &replaced["retired_adoption"], None);
                m.reference(&owners, &replaced["replacement_adoption"], None);
                m.define("ReplacedAdoption", &replaced["retired_adoption"], 0, false);
            }
            if let RecognitionCorrectionRemapV1::ReplacedTrade {
                retired_trade,
                replacement_trade,
                ..
            } = &r.remap_disposition
            {
                if retired_trade == replacement_trade {
                    return Err(EngineError::invalid());
                }
                let replaced = &v["remap_disposition"]["ReplacedTrade"];
                m.reference(&["Trade"], &replaced["retired_trade"], None);
                m.reference(&["Trade"], &replaced["replacement_trade"], None);
                m.many(&["Recognition"], &replaced["retired_allocations"]);
            }
            if r.prior_recognition == r.replacement_recognition || r.reason.trim().is_empty() {
                return Err(EngineError::invalid());
            }
            m.reference(&["Recognition"], &v["prior_recognition"], None);
            m.reference(&["Recognition"], &v["replacement_recognition"], None);
            m.define(
                "RecognitionCorrectionSuccessor",
                &v["prior_recognition"],
                0,
                false,
            );
        }
        AuthoritativeRecordV1::AccountingSegment(_) => {
            m.reference(&["AccountComponent"], &v["component"], None);
            m.reference(&["AccountingSegment"], &v["prior_segment"], None);
            m.reference(&["Recognition"], &v["opening"], None);
            m.many(&["Recognition"], &v["included_activity"]);
            m.many(&["Recognition"], &v["replacement_closure"]);
            m.many(&["Account"], &v["approved_accounts"]);
        }
        AuthoritativeRecordV1::SegmentReemission(r) => {
            if r.schema_version != 1 {
                return Err(EngineError::version());
            }
            if r.original == r.replacement {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountingSegment"], &v["segment"], None);
            m.reference(&["Recognition"], &v["original"], None);
            m.reference(&["Recognition"], &v["replacement"], None);
            m.define("SegmentReemissionOriginal", &v["original"], 0, false);
        }
        AuthoritativeRecordV1::ReconciliationClaim(_) => {
            m.many(&["Account"], &v["scope"]);
            m.many(EVIDENCE, &v["evidence_dependencies"]);
            m.many(&["Decision"], &v["decision_dependencies"]);
            m.many(
                &[
                    "Recognition",
                    "FinancialLeg",
                    "AssociationRevision",
                    "AccountingSegment",
                ],
                &v["accounting_dependencies"],
            );
            m.reference(&["Unit"], &v["unit"], None);
            m.many(RECORDS, &v["exclusions"]);
            m.allocations(&v["matched_allocations"]);
        }
        AuthoritativeRecordV1::Security(security) => {
            if security.schema_version != 1 {
                return Err(EngineError::version());
            }
            match security.prior_revision {
                None if security.id == security.root => {}
                Some(prior) if prior != security.id && security.id != security.root => {
                    m.reference(&["Security"], &v["root"], None);
                    m.reference(&["Security"], &v["prior_revision"], None);
                    m.define("SecuritySuccessor", &v["prior_revision"], 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["Unit"], &v["unit_id"], None);
        }
        AuthoritativeRecordV1::Position(position) => {
            if position.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["Security"], &v["security"], None);
            m.reference(&["Account"], &v["quantity_account"], None);
            m.reference(&["Account"], &v["carrying_account"], None);
        }
        AuthoritativeRecordV1::Trade(trade) => {
            if trade.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["Position"], &v["position"], None);
            m.reference(&["FinancialEvent"], &v["event_id"], None);
            m.reference(&["Recognition"], &v["recognition"], None);
            for side in [&v["cash"], &v["quantity"]] {
                if side["state"] == "Known" {
                    let facet = &side["value"];
                    m.reference(&["FinancialLeg"], &facet["leg_id"], None);
                    m.define("AdoptedFinancialLeg", &facet["leg_id"], 0, false);
                    m.adopted_source(&facet["source"]);
                }
            }
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::FxExchange(exchange) => {
            if !matches!(exchange.schema_version, 1 | 2) {
                return Err(EngineError::version());
            }
            m.reference(&["FinancialEvent"], &v["event_id"], None);
            m.reference(&["Recognition"], &v["recognition"], None);
            // A version-1 record keeps its quote at the top level; a
            // version-2 record keeps it in its status, and an unresolved
            // exchange may state none.
            let status = &v["status"]["value"];
            for quote in [&v["quote"], &status["quote"], &status["stated"]["quote"]] {
                m.reference(&["Unit"], &quote["per"], None);
            }
            for fee in v["fees"].as_array().into_iter().flatten() {
                m.reference(&["Account"], &fee["account"], None);
            }
            for side in [&v["source"], &v["destination"]] {
                m.reference(&["FinancialLeg"], &side["leg_id"], None);
                m.define("AdoptedFinancialLeg", &side["leg_id"], 0, false);
                m.adopted_source(&side["source"]);
            }
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::DisposalBasis(basis) => {
            if basis.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["Trade", "FinancialEvent"], &v["trade"], None);
            m.reference(&["Recognition"], &v["recognition"], None);
            m.reference(&["Account"], &v["gain_account"], None);
            for share in v["shares"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["Recognition"], &share["lot"], None);
            }
            if let LotSelectionV1::Explicit { .. } = basis.selection {
                let explicit = &v["selection"]["value"];
                for chosen in explicit["acquisitions"]
                    .as_array()
                    .ok_or_else(EngineError::invalid)?
                {
                    m.reference(&["Recognition"], &chosen["lot"], None);
                }
                m.interpretation(&explicit["attributed_choice"]);
            }
        }
        AuthoritativeRecordV1::LotTransfer(moved) => {
            if moved.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["AssociationRevision"], &v["family"], None);
            m.reference(&["Position"], &v["source"], None);
            m.reference(&["Position"], &v["destination"], None);
            m.reference(&["Recognition"], &v["departure"], None);
            m.reference(&["Recognition"], &v["arrival"], None);
            m.reference(&["Recognition"], &v["recognition"], None);
            for share in v["shares"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["Recognition"], &share["lot"], None);
            }
            if let LotSelectionV1::Explicit { .. } = moved.selection {
                let explicit = &v["selection"]["value"];
                for chosen in explicit["acquisitions"]
                    .as_array()
                    .ok_or_else(EngineError::invalid)?
                {
                    m.reference(&["Recognition"], &chosen["lot"], None);
                }
                m.interpretation(&explicit["attributed_choice"]);
            }
        }
        AuthoritativeRecordV1::FxRates(rates) => {
            if rates.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["ImportReceipt"], &v["receipt"], None);
            for rate in v["rates"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["ObservationVersion"], &rate["observation"], None);
                m.reference(&["Unit"], &rate["base"], None);
            }
        }
        AuthoritativeRecordV1::HoldingsSnapshot(snapshot) => {
            if snapshot.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["ImportReceipt"], &v["receipt"], None);
            m.many(&["Account"], &v["scope"]);
            m.reference(&["Unit"], &v["currency"], None);
            for holding in v["holdings"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["ObservationVersion"], &holding["observation"], None);
                m.reference(&["Security"], &holding["security"], None);
            }
            for absence in v["absences"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["Position"], &absence["position"], None);
                m.reference(&["Security"], &absence["security"], None);
                m.reference(&["HoldingsSnapshot"], &absence["prior"], None);
            }
            for price in v["prices"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["ObservationVersion"], &price["observation"], None);
                m.reference(&["Security"], &price["security"], None);
            }
        }
        AuthoritativeRecordV1::Reinvestment(link) => {
            if link.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["ActivityAdoption"], &v["adoption"], None);
            m.reference(&["Trade"], &v["trade"], None);
            m.define("ReinvestedAdoption", &v["adoption"], 0, false);
            m.define("ReinvestedTrade", &v["trade"], 0, false);
        }
        AuthoritativeRecordV1::CorporateAction(action) => {
            if action.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["Security"], &v["security"], None);
            for adjustment in v["adjustments"]
                .as_array()
                .ok_or_else(EngineError::invalid)?
            {
                m.reference(&["Position"], &adjustment["position"], None);
                m.reference(&["Recognition"], &adjustment["recognition"], None);
            }
            for paid in v["cash_in_lieu"]
                .as_array()
                .ok_or_else(EngineError::invalid)?
            {
                m.reference(&["Position"], &paid["position"], None);
                m.reference(&["FinancialEvent"], &paid["event_id"], None);
                m.reference(&["Recognition"], &paid["recognition"], None);
                let facet = &paid["cash"];
                m.reference(&["FinancialLeg"], &facet["leg_id"], None);
                m.define("AdoptedFinancialLeg", &facet["leg_id"], 0, false);
                m.adopted_source(&facet["source"]);
            }
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::ManualObservation(observation) => {
            if observation.schema_version != 1 {
                return Err(EngineError::version());
            }
            if observation.prior_observation == Some(observation.id) {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountComponent"], &v["component"], None);
            m.many(&["ImportReceipt", "ObservationVersion"], &v["evidence"]);
            // One observation replaces each prior one, so a chain never forks.
            m.reference(&["ManualObservation"], &v["prior_observation"], None);
            m.define(
                "ManualObservationSuccessor",
                &v["prior_observation"],
                0,
                false,
            );
        }
        AuthoritativeRecordV1::LoanPayment(payment) => {
            if payment.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.reference(&["AccountComponent"], &v["loan"], None);
            m.reference(&["FinancialEvent"], &v["event_id"], None);
            m.reference(&["Recognition"], &v["recognition"], None);
            // A payment adopts its cash leg and its principal leg once each.
            let principal = &v["principal_leg"];
            for (leg, source) in [
                (&v["cash"]["leg_id"], &v["cash"]["source"]),
                (&principal["leg_id"], &principal["source"]),
            ] {
                m.reference(&["FinancialLeg"], leg, None);
                m.define("AdoptedFinancialLeg", leg, 0, false);
                if source.is_object() {
                    m.adopted_source(source);
                }
            }
            m.policy(&v["governing_policy"]);
            m.interpretation(&v["interpretation"]);
        }
        AuthoritativeRecordV1::SplitCorrection(correction) => {
            if correction.schema_version != 1 {
                return Err(EngineError::version());
            }
            if correction.retired_action == correction.replacement_action
                || correction.reason.trim().is_empty()
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["CorporateAction"], &v["retired_action"], None);
            m.reference(&["CorporateAction"], &v["replacement_action"], None);
            m.many(&["Recognition"], &v["retired_recognitions"]);
            m.many(&["Recognition"], &v["retired_allocations"]);
            // One correction retires each action, so a chain never forks.
            m.define("SplitCorrectionSuccessor", &v["retired_action"], 0, false);
        }
        AuthoritativeRecordV1::ReconciliationDisposition(_) => {
            m.reference(&["ReconciliationClaim"], &v["claim"], None);
        }
        AuthoritativeRecordV1::Organization(_) => {
            m.many(RECORDS, &v["targets"]);
            m.reference(&["Organization"], &v["parent"], None);
            m.reference(&["Organization"], &v["supersedes"], None);
            m.allocations(&v["allocations"]);
        }
        AuthoritativeRecordV1::OrganizationAssignment(a) => {
            match &a.source {
                _ if a.schema_version != 1 => return Err(EngineError::version()),
                OrganizationSourceV1::Owner => {}
                OrganizationSourceV1::Proposal(_) => {
                    m.reference(&["OrganizationProposal"], &v["source"]["value"], None);
                }
                OrganizationSourceV1::Rule(_) => {
                    m.reference(&["RuleDefinition"], &v["source"]["value"]["rule"], None);
                    m.reference(&["RuleGrant"], &v["source"]["value"]["grant"], None);
                }
            }
            match (a.version, a.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != a.id => {
                    m.reference(&["OrganizationAssignment"], &v["supersedes"], None);
                    m.define(
                        "OrganizationAssignmentSuccessor",
                        &v["supersedes"],
                        0,
                        false,
                    );
                }
                _ => return Err(EngineError::invalid()),
            }
            m.many(&["FinancialLeg"], &v["legs"]);
            for definition in a.value.iter().flat_map(AssignedValueV1::definitions) {
                m.reference(&["Organization"], &serde_json::json!(definition), None);
            }
        }
        AuthoritativeRecordV1::RuleDefinition(r) => {
            match (r.version, r.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != r.id => {
                    m.reference(&["RuleDefinition"], &v["supersedes"], None);
                    m.define("RuleDefinitionSuccessor", &v["supersedes"], 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["Account"], &v["scope"]["value"], None);
            m.reference(&["Organization"], &v["adopted_value"], None);
        }
        AuthoritativeRecordV1::RuleGrant(g) => {
            match (g.version, g.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != g.id => {
                    m.reference(&["RuleGrant"], &v["supersedes"], None);
                    m.define("RuleGrantSuccessor", &v["supersedes"], 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["RuleDefinition"], &v["rule_id"], None);
            m.many(&["Account"], &v["accounts"]);
        }
        AuthoritativeRecordV1::OrganizationProposal(p) => {
            if p.schema_version != 1 {
                return Err(EngineError::version());
            }
            m.many(&["FinancialLeg"], &v["legs"]);
            for input in v["inputs"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["FinancialLeg"], &input["leg"], None);
                m.reference(&["ObservationVersion"], &input["observation"], None);
            }
            m.many(RECORDS, &v["context"]);
            for output in v["outputs"].as_array().ok_or_else(EngineError::invalid)? {
                m.reference(&["FinancialLeg"], &output["leg"], None);
                m.reference(&["Organization"], &output["value"], None);
            }
        }
        AuthoritativeRecordV1::Rule(_) => m.many(&["Account"], &v["accounts"]),
        AuthoritativeRecordV1::Review(_) => m.many(RECORDS, &v["targets"]),
        AuthoritativeRecordV1::Commitment(_) => m.commitment(v)?,
        AuthoritativeRecordV1::OccurrenceMatch(_) => m.occurrence_match(v),
        AuthoritativeRecordV1::Scenario(_) => {
            m.many(&["Commitment"], &v["commitments"]);
            m.reference(&["Dataset"], &v["basis"]["dataset_id"], None);
        }
        AuthoritativeRecordV1::ForecastRun(_) => {
            let req = &v["request"];
            m.reference(&["Dataset"], &req["basis"]["dataset_id"], None);
            m.reference(&["Scenario"], &req["scenario"], None);
            if let Some(versions) = req["commitment_versions"].as_array() {
                for x in versions {
                    m.reference(&["Commitment"], &x["id"], x["version"].as_i64());
                }
            }
            if let Some(versions) = req["assumption_versions"].as_array() {
                for x in versions {
                    m.reference(
                        &["Assumption"],
                        &scoped(&v["id"], &x["id"]),
                        x["version"].as_i64(),
                    );
                }
            }
            let expanded = &v["expanded_inputs"];
            if let Some(cs) = expanded["commitments"].as_array() {
                for c in cs {
                    m.reference(&["Commitment"], &c["id"], c["version"].as_i64());
                    m.commitment(c)?;
                }
            }
            if let Some(cs) = expanded["occurrences"].as_array() {
                for c in cs {
                    m.reference(&["Commitment"], &c["key"]["commitment_id"], None);
                    m.planned_legs(&c["legs"], &c["key"]["commitment_id"]);
                }
            }
            if let Some(a) = expanded["assumptions"].as_array() {
                for x in a {
                    m.define(
                        "Assumption",
                        &scoped(&v["id"], &x["id"]),
                        x["version"].as_i64().unwrap_or(0),
                        false,
                    );
                    m.reference(&["Organization"], &x["category"], None);
                    m.many(&["FinancialLeg"], &x["exclusions"]);
                    m.interpretation(&x["provenance"]);
                }
            }
            if let Some(ps) = expanded["starting_positions"].as_array() {
                for p in ps {
                    m.many(RECORDS, &p["selected_basis"]);
                    if let Some(ms) = p["inclusion_map"].as_array() {
                        for x in ms {
                            m.occurrence_match(x);
                        }
                    }
                }
            }
            if let Some(ms) = expanded["matches"].as_array() {
                for x in ms {
                    m.occurrence_match(x);
                }
            }
            if let Some(outputs) = v["outputs"].as_array() {
                for output in outputs {
                    m.many(&["Account"], &output["unknown_accounts"]);
                    m.many(&["Account"], &output["omitted_accounts"]);
                    m.many(RECORDS, &output["matching_conflicts"]);
                    if let Some(matches) = output["inclusion_maps"].as_array() {
                        for item in matches {
                            m.occurrence_match(item);
                        }
                    }
                }
            }
            m.content(&v["calendar_data"]["timezone_data"])?;
        }
    }
    if m.unsupported {
        return Err(EngineError::version());
    }
    Ok(m)
}

fn scoped(parent: &Value, id: &Value) -> Value {
    match (parent.as_str(), id.as_str()) {
        (Some(parent), Some(id)) => Value::String(format!("{parent}/{id}")),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_revision_references_its_dataset_policy_family() {
        let revision: DatasetPolicyRevisionV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000901",
            "policy_id": "00000000-0000-0000-0000-000000000700",
            "version": 1,
            "prior_version": null,
            "effective_scope": {"start": "2026-11-01", "end": null, "basis": "Effective"},
            "ownership_perimeter": null,
            "source_priority": null,
            "freshness_thresholds": null,
            "timezone": null,
            "reporting_currency": null
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::DatasetPolicyRevision(revision)).unwrap();
        assert!(m.references.iter().any(
            |r| r.kinds == ["DatasetPolicy"] && r.id == "00000000-0000-0000-0000-000000000700"
        ));
    }

    fn observation(prior: Option<&str>) -> ManualObservationV1 {
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000902",
            "schema_version": 1,
            "prior_observation": prior,
            "component": "00000000-0000-0000-0000-000000000811",
            "amount": {"coefficient": "40000000", "scale": 2, "unit_id": "00000000-0000-0000-0000-000000000001"},
            "as_of": {"kind": "Date", "civil": "2026-06-30", "original_text": "2026-06-30"},
            "method": "synthetic appraisal",
            "evidence": ["00000000-0000-0000-0000-000000000880"],
            "ownership_share": {"state": "Known", "value": {"numerator": "1", "denominator": "2"}}
        }))
        .unwrap()
    }

    #[test]
    fn manual_observation_references_component_evidence_and_prior() {
        let prior = "00000000-0000-0000-0000-000000000900";
        let m = describe(&AuthoritativeRecordV1::ManualObservation(observation(
            Some(prior),
        )))
        .unwrap();
        let refers = |kinds: &[&str], id: &str| {
            m.references
                .iter()
                .any(|r| r.kinds == kinds && r.id.ends_with(id))
        };
        assert!(refers(&["AccountComponent"], "811"));
        assert!(refers(&["ImportReceipt", "ObservationVersion"], "880"));
        assert!(refers(&["ManualObservation"], "900"));
        assert!(refers(&["Unit"], "001"));
        assert!(
            m.definitions
                .iter()
                .any(|d| d.kind == "ManualObservationSuccessor" && d.id == prior)
        );
        let first = describe(&AuthoritativeRecordV1::ManualObservation(observation(None))).unwrap();
        assert!(
            first
                .definitions
                .iter()
                .all(|d| d.kind == "ManualObservation")
        );
        let mut own = observation(None);
        own.prior_observation = Some(own.id);
        assert!(describe(&AuthoritativeRecordV1::ManualObservation(own)).is_err());
        let mut later = observation(None);
        later.schema_version = 2;
        assert!(describe(&AuthoritativeRecordV1::ManualObservation(later)).is_err());
    }

    fn payment(principal: serde_json::Value) -> LoanPaymentRecordV1 {
        let source = |n: u32| {
            serde_json::json!({
                "observation": format!("00000000-0000-0000-0000-{:012}", n),
                "parse_product": format!("00000000-0000-0000-0000-{:012}", n + 1),
                "facet": "00000000-0000-0000-0000-000000000900",
                "amount": {"coefficient": "-100000", "scale": 2, "unit_id": "00000000-0000-0000-0000-000000000001"}
            })
        };
        let portion = |class: &str, account: &str, amount: &str| {
            serde_json::json!({
                "class": class,
                "account": account,
                "amount": {"state": "Known", "value": {"coefficient": amount, "scale": 2, "unit_id": "00000000-0000-0000-0000-000000000001"}}
            })
        };
        let principal = match principal {
            serde_json::Value::Null => principal,
            source_n => serde_json::json!({
                "leg_id": "00000000-0000-0000-0000-000000000922",
                "source": if source_n == 0 { serde_json::Value::Null } else { source(940) }
            }),
        };
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000920",
            "schema_version": 1,
            "loan": "00000000-0000-0000-0000-000000000811",
            "event_id": "00000000-0000-0000-0000-000000000921",
            "cash": {"leg_id": "00000000-0000-0000-0000-000000000923", "source": source(930)},
            "principal_leg": principal,
            "portions": [
                portion("Principal", "00000000-0000-0000-0000-000000000810", "70000"),
                portion("Interest", "00000000-0000-0000-0000-000000000850", "25000"),
                portion("Fee", "00000000-0000-0000-0000-000000000860", "5000")
            ],
            "unresolved": null,
            "recognition": "00000000-0000-0000-0000-000000000924",
            "interpretation": {"kind": "Interpretation", "authority": "Owner", "evidence": ["00000000-0000-0000-0000-000000000930"], "reason": "synthetic"},
            "governing_policy": {"id": "00000000-0000-0000-0000-000000000700", "version": 1}
        }))
        .unwrap()
    }

    #[test]
    fn loan_payment_references_loan_legs_rows_accounts_and_recognition() {
        let m = describe(&AuthoritativeRecordV1::LoanPayment(payment(
            serde_json::json!(1),
        )))
        .unwrap();
        let refers = |kinds: &[&str], id: &str| {
            m.references
                .iter()
                .any(|r| r.kinds == kinds && r.id.ends_with(id))
        };
        assert!(refers(&["AccountComponent"], "811"));
        assert!(refers(&["FinancialEvent"], "921"));
        assert!(refers(&["Recognition"], "924"));
        assert!(refers(&["DatasetPolicy"], "700"));
        for leg in ["922", "923"] {
            assert!(refers(&["FinancialLeg"], leg));
            assert!(
                m.definitions
                    .iter()
                    .any(|d| d.kind == "AdoptedFinancialLeg" && d.id.ends_with(leg))
            );
        }
        for row in ["930", "940"] {
            assert!(refers(&["ObservationVersion"], row));
        }
        assert!(refers(&["AddressedParseProduct"], "941"));
        for account in ["810", "850", "860"] {
            assert!(refers(&["Account"], account));
        }
        assert!(refers(&["Unit"], "001"));

        // A principal leg with no lender row adopts the leg and no source.
        let m = describe(&AuthoritativeRecordV1::LoanPayment(payment(
            serde_json::json!(0),
        )))
        .unwrap();
        assert!(m.references.iter().any(|r| r.id.ends_with("922")));
        assert!(!m.references.iter().any(|r| r.id.contains("940")));
        // No principal leg adopts only the cash leg.
        let m = describe(&AuthoritativeRecordV1::LoanPayment(payment(
            serde_json::Value::Null,
        )))
        .unwrap();
        let adopted: Vec<_> = m
            .definitions
            .iter()
            .filter(|d| d.kind == "AdoptedFinancialLeg")
            .collect();
        assert_eq!(adopted.len(), 1);
        let mut later = payment(serde_json::Value::Null);
        later.schema_version = 2;
        assert!(describe(&AuthoritativeRecordV1::LoanPayment(later)).is_err());
    }

    #[test]
    fn fx_exchange_references_its_legs_sources_and_recognition() {
        let id = |n: u32| format!("00000000-0000-0000-0000-{n:012}");
        let day = serde_json::json!({"kind": "Date", "civil": "2026-11-10", "original_text": "2026-11-10"});
        let eur = |coefficient: &str, scale: u8| serde_json::json!({"coefficient": coefficient, "scale": scale, "unit_id": id(7000)});
        let side = |leg: u32, observation: u32| {
            serde_json::json!({
                "leg_id": id(leg),
                "source": {
                    "observation": id(observation),
                    "parse_product": id(observation + 1),
                    "facet": id(observation + 2),
                    "amount": eur("1", 0)
                }
            })
        };
        let exchange: FxExchangeV1 = serde_json::from_value(serde_json::json!({
            "id": id(7300),
            "schema_version": 1,
            "event_id": id(7301),
            "source": side(7302, 7100),
            "destination": side(7303, 7200),
            "quote": {"price": eur("9", 1), "per": id(1), "quoted_at": day, "source": "synthetic-bank"},
            "increment": eur("1", 2),
            "exact": eur("90", 0),
            "posted": eur("90", 0),
            "remainder": eur("0", 0),
            "recognition": id(7304),
            "interpretation": {"kind": "Interpretation", "authority": "Owner", "evidence": [id(7100)], "reason": "synthetic"},
            "governing_policy": {"id": id(104), "version": 1}
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::FxExchange(exchange)).unwrap();
        for (kind, n) in [
            ("FinancialEvent", 7301),
            ("FinancialLeg", 7302),
            ("FinancialLeg", 7303),
            ("ObservationVersion", 7100),
            ("AddressedParseProduct", 7201),
            ("Recognition", 7304),
            ("Unit", 1),
            ("Unit", 7000),
            ("DatasetPolicy", 104),
        ] {
            assert!(
                m.references
                    .iter()
                    .any(|r| r.kinds == [kind] && r.id == id(n)),
                "{kind} {n}"
            );
        }
        assert!(
            m.definitions
                .iter()
                .any(|d| d.kind == "AdoptedFinancialLeg" && d.id == id(7303))
        );

        // A version-2 record names each fee's account and the quote in its
        // status, validated or stated.
        let quote = serde_json::json!({"price": eur("9", 1), "per": id(1), "quoted_at": day, "source": "synthetic-bank"});
        let statuses = [
            serde_json::json!({"kind": "Validated", "value": {"quote": quote, "increment": eur("1", 2), "exact": eur("90", 0), "remainder": eur("0", 0)}}),
            serde_json::json!({"kind": "Unresolved", "value": {"stated": {"quote": quote, "implied": eur("90", 0), "difference": eur("1", 0)}, "explanation": "synthetic"}}),
        ];
        for status in statuses {
            let mut exchange: FxExchangeV1 = serde_json::from_value(serde_json::json!({
                "id": id(7300),
                "schema_version": 2,
                "event_id": id(7301),
                "source": side(7302, 7100),
                "destination": side(7303, 7200),
                "fees": [{"side": "Destination", "amount": eur("1", 0), "account": id(7070)}],
                "posted": eur("91", 0),
                "status": status,
                "recognition": id(7304),
                "interpretation": {"kind": "Interpretation", "authority": "Owner", "evidence": [id(7100)], "reason": "synthetic"},
                "governing_policy": {"id": id(104), "version": 1}
            }))
            .unwrap();
            let m = describe(&AuthoritativeRecordV1::FxExchange(exchange.clone())).unwrap();
            for (kind, n) in [("Account", 7070), ("Unit", 1), ("Recognition", 7304)] {
                assert!(
                    m.references
                        .iter()
                        .any(|r| r.kinds == [kind] && r.id == id(n)),
                    "{kind} {n}"
                );
            }
            exchange.schema_version = 3;
            assert!(describe(&AuthoritativeRecordV1::FxExchange(exchange)).is_err());
        }
    }

    #[test]
    fn fx_rates_reference_their_receipt_observations_and_units() {
        let day = serde_json::json!({"kind": "Date", "civil": "2026-11-10", "original_text": "2026-11-10"});
        let usd = "00000000-0000-0000-0000-000000000001";
        let eur = "00000000-0000-0000-0000-000000007000";
        let rates: FxRatesV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000008090",
            "schema_version": 1,
            "receipt": "00000000-0000-0000-0000-000000008000",
            "rates": [{
                "observation": "00000000-0000-0000-0000-000000008001",
                "base": eur,
                "rate": {"coefficient": "110", "scale": 2, "unit_id": usd},
                "observed": day,
                "venue": "synthetic-bank",
                "precision": 4
            }]
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::FxRates(rates)).unwrap();
        for (kind, id) in [
            ("ImportReceipt", "00000000-0000-0000-0000-000000008000"),
            ("ObservationVersion", "00000000-0000-0000-0000-000000008001"),
            ("Unit", eur),
            ("Unit", usd),
        ] {
            assert!(
                m.references.iter().any(|r| r.kinds == [kind] && r.id == id),
                "{kind} {id}"
            );
        }
        assert!(
            m.definitions
                .iter()
                .any(|d| d.kind == "FxRates" && d.id == "00000000-0000-0000-0000-000000008090")
        );
    }

    #[test]
    fn holdings_snapshot_references_its_price_observations_and_securities() {
        let day = serde_json::json!({"kind": "Date", "civil": "2026-11-19", "original_text": "2026-11-19"});
        let usd = "00000000-0000-0000-0000-000000000001";
        let snapshot: HoldingsSnapshotV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000007090",
            "schema_version": 1,
            "receipt": "00000000-0000-0000-0000-000000007000",
            "as_of": day,
            "scope": ["00000000-0000-0000-0000-000000006100"],
            "completeness": "Partial",
            "currency": usd,
            "holdings": [],
            "market_value": null,
            "absences": [],
            "prices": [{
                "observation": "00000000-0000-0000-0000-000000007001",
                "security": "00000000-0000-0000-0000-000000006000",
                "venue": "synthetic-exchange",
                "price": {"coefficient": "111", "scale": 0, "unit_id": usd},
                "observed": day,
                "precision": 2,
                "basis": 1
            }]
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::HoldingsSnapshot(snapshot)).unwrap();
        for (kind, id) in [
            ("ObservationVersion", "00000000-0000-0000-0000-000000007001"),
            ("Security", "00000000-0000-0000-0000-000000006000"),
        ] {
            assert!(
                m.references.iter().any(|r| r.kinds == [kind] && r.id == id),
                "{kind}"
            );
        }
    }

    #[test]
    fn leg_correction_references_adoptions_or_loan_payments() {
        let retired = "00000000-0000-0000-0000-000000001300";
        let replacement = "00000000-0000-0000-0000-000000001400";
        let revision: RecognitionCorrectionRevisionV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000001450",
            "schema_version": 3,
            "prior_recognition": "00000000-0000-0000-0000-000000001304",
            "replacement_recognition": "00000000-0000-0000-0000-000000001404",
            "reason": "Synthetic resolution",
            "remap_disposition": {"ReplacedLegs": {
                "retired_adoption": retired,
                "replacement_adoption": replacement
            }}
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::RecognitionCorrectionRevision(
            revision,
        ))
        .unwrap();
        for id in [retired, replacement] {
            assert!(
                m.references
                    .iter()
                    .any(|r| r.kinds == ["ActivityAdoption", "LoanPayment"] && r.id == id)
            );
        }
        assert!(
            m.definitions
                .iter()
                .any(|d| d.kind == "ReplacedAdoption" && d.id == retired)
        );
    }
}
