//! Role-specific identity/reference index. Provenance UUIDs are not record FKs.
use currents_types::{
    amount::Amount,
    associations::{
        RELATIONSHIP_CORRECTION_MEDIA, RELATIONSHIP_SOURCE_MEDIA, RelationshipSourceRowV1,
    },
    commands::EffectsV1,
    errors::EngineError,
    evidence::{ContentReferenceV1, EvidenceAllocationV1},
    fx::FxStatusV1,
    ids::{AccountId, CommitmentId, Digest, LegId, RecordId},
    investments::{CorporateActionTermsV1, DisposalV1, LotSelectionV1, LotShareV1},
    ledger::{InterpretationV1, RecognitionCorrectionRemapV1, ReplacedLegsV1},
    organization::{AssignedValueV1, OrganizationSourceV1},
    planning::{CommitmentV1, OccurrenceMatchV1, PlannedLegV1, SettlementRuleV1},
    policy::PolicyReferenceV1,
    recognition::{ActivityStatusV1, SourceFacetBindingV1},
    records::AuthoritativeRecordV1,
    time::{ReadBasis, SourceValue},
    walk::{Walk, Walker},
};
use std::fmt::Display;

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
    pub prefixes: Vec<u64>,
}
/// The addressable record families a bare record ID may name.
pub(crate) const RECORDS: &[&str] = &[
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
/// Each account and amount effect has one permitted kind.
pub(crate) fn command_effects(effects: &EffectsV1) -> impl Iterator<Item = Reference> + '_ {
    effects
        .accounts
        .iter()
        .map(|id| Reference {
            kinds: vec!["Account".into()],
            id: id.to_string(),
            version: None,
        })
        .chain(effects.amounts.iter().map(|amount| Reference {
            kinds: vec!["Unit".into()],
            id: amount.unit_id.to_string(),
            version: None,
        }))
}

/// Record and invalidation effects name a record by ID alone. Exactly one of
/// `RECORDS` must define each.
pub(crate) fn effect_records(effects: &EffectsV1) -> Vec<String> {
    effects
        .records
        .iter()
        .chain(&effects.invalidations)
        .map(ToString::to_string)
        .collect()
}

/// Every account, amount and read basis in a record refers to its account,
/// its unit, and its dataset and unit catalog version. Source identities,
/// actor and grant IDs and opaque text are never references.
impl Walker for Metadata {
    fn account(&mut self, id: AccountId) {
        self.reference(&["Account"], id, None);
    }
    fn amount(&mut self, amount: &Amount) {
        self.reference(&["Unit"], amount.unit_id, None);
    }
    fn basis(&mut self, basis: &ReadBasis) {
        self.reference(&["Dataset"], basis.dataset_id, None);
        self.reference(
            &["DatasetCatalog"],
            basis.dataset_id,
            Some(basis.unit_catalog_version),
        );
        self.prefixes.push(basis.through_commit.0);
    }
}

impl Metadata {
    fn define(&mut self, kind: &str, id: impl Display, version: u32, family: bool) {
        self.definitions.push(Definition {
            kind: kind.into(),
            id: id.to_string(),
            version: version.into(),
            family,
        });
    }
    fn reference(&mut self, kinds: &[&str], id: impl Display, version: Option<u32>) {
        self.references.push(Reference {
            kinds: kinds.iter().map(|s| (*s).into()).collect(),
            id: id.to_string(),
            version: version.map(i64::from),
        });
    }
    fn optional(&mut self, kinds: &[&str], id: Option<impl Display>) {
        if let Some(id) = id {
            self.reference(kinds, id, None);
        }
    }
    fn many(&mut self, kinds: &[&str], ids: &[impl Display]) {
        for id in ids {
            self.reference(kinds, id, None);
        }
    }
    fn content(&mut self, content: &ContentReferenceV1) -> Result<(), EngineError> {
        self.contents.push(Content {
            digest: content.digest,
            size: Some(i64::try_from(content.byte_count.0).map_err(|_| EngineError::invalid())?),
        });
        Ok(())
    }
    fn policy(&mut self, policy: &PolicyReferenceV1) {
        self.reference(&["DatasetPolicy"], policy.id, Some(policy.version));
    }
    fn allocations(&mut self, allocations: &[EvidenceAllocationV1]) {
        for allocation in allocations {
            self.reference(&["ObservationVersion"], allocation.observation, None);
            self.reference(
                &["Facet"],
                scoped(allocation.observation, allocation.facet),
                None,
            );
        }
    }
    fn adopted_source(&mut self, source: &SourceFacetBindingV1) {
        self.reference(&["ObservationVersion"], source.observation, None);
        self.reference(&["AddressedParseProduct"], source.parse_product, None);
        self.reference(&["Facet"], scoped(source.observation, source.facet), None);
    }
    /// A leg a record adopts, once, with the source facet it binds.
    fn adopted_leg(&mut self, leg: LegId, source: Option<&SourceFacetBindingV1>) {
        self.reference(&["FinancialLeg"], leg, None);
        self.define("AdoptedFinancialLeg", leg, 0, false);
        if let Some(source) = source {
            self.adopted_source(source);
        }
    }
    fn interpretation(&mut self, interpretation: &InterpretationV1) {
        self.many(EVIDENCE, &interpretation.evidence);
    }
    fn stated_interpretation(&mut self, interpretation: &SourceValue<InterpretationV1>) {
        if let SourceValue::Known(interpretation) = interpretation {
            self.interpretation(interpretation);
        }
    }
    fn lots(&mut self, shares: &[LotShareV1], selection: &LotSelectionV1) {
        for share in shares {
            self.reference(&["Recognition"], share.lot, None);
        }
        if let LotSelectionV1::Explicit {
            acquisitions,
            attributed_choice,
        } = selection
        {
            for chosen in acquisitions {
                self.reference(&["Recognition"], chosen.lot, None);
            }
            self.interpretation(attributed_choice);
        }
    }
    fn planned_legs(
        &mut self,
        legs: &[PlannedLegV1],
        commitment: CommitmentId,
    ) -> Result<(), EngineError> {
        for leg in legs {
            self.define("PlannedLeg", scoped(commitment, leg.id), 0, true);
            settlement(&leg.settlement)?;
        }
        Ok(())
    }
    fn commitment(&mut self, c: &CommitmentV1) -> Result<(), EngineError> {
        self.content(&c.calendar_data.timezone_data)?;
        if let Some(supersession) = &c.supersession {
            self.reference(&["Commitment"], c.id, Some(supersession.prior_version));
        }
        self.planned_legs(&c.legs, c.id)?;
        settlement(&c.settlement)?;
        self.interpretation(&c.provenance);
        for exception in &c.exceptions {
            self.planned_legs(&exception.legs, c.id)?;
        }
        Ok(())
    }
    fn occurrence_match(&mut self, m: &OccurrenceMatchV1) {
        let commitment = m.occurrence.commitment_id;
        self.reference(&["Commitment"], commitment, None);
        self.reference(&["PlannedLeg"], scoped(commitment, m.planned_leg), None);
        self.reference(&["FinancialLeg"], m.economic_leg, None);
    }
}
/// No versioned holiday calendar definition exists in C02 yet.
fn settlement(rule: &SettlementRuleV1) -> Result<(), EngineError> {
    match rule {
        SettlementRuleV1::HolidayCalendar(_) => Err(EngineError::version()),
        _ => Ok(()),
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
            if matches!(&r.remap_disposition,
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(adoptions))
                    if adoptions.replacement == a.id))
    };
    if a.prior_pending().is_some() && items.iter().any(replaces) {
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
/// The schema version a record must state, when its kind states one.
fn expected_schema_version(record: &AuthoritativeRecordV1) -> u32 {
    match record {
        AuthoritativeRecordV1::RecognitionCorrectionRevision(r) => {
            r.remap_disposition.schema_version()
        }
        _ => 1,
    }
}
pub(crate) fn describe(record: &AuthoritativeRecordV1) -> Result<Metadata, EngineError> {
    if record
        .schema_version()
        .is_some_and(|version| version != expected_schema_version(record))
    {
        return Err(EngineError::version());
    }
    let kind = record.kind();
    let mut m = Metadata {
        kind: kind.into(),
        definitions: vec![],
        references: vec![],
        contents: vec![],
        prefixes: vec![],
    };
    if let Some(id) = record.id() {
        m.define(kind, id, record.version().unwrap_or(0), false);
    }
    record.walk(&mut m);
    // Matching the enum makes a newly added variant a compile failure.
    match record {
        AuthoritativeRecordV1::AccountCatalogRevision(r) => {
            if RecordId::from(r.id) == r.component_id.into()
                || r.prior_revision == Some(r.id)
                || r.component_id != r.catalog.component_id
                || r.account_id != r.catalog.account_id
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountComponent"], r.component_id, None);
            m.define(
                "CatalogComponentRevision",
                scoped(r.component_id, r.id),
                0,
                false,
            );
            if let Some(prior) = r.prior_revision {
                m.reference(
                    &["CatalogComponentRevision"],
                    scoped(r.component_id, prior),
                    None,
                );
            }
        }
        AuthoritativeRecordV1::RelationshipParseRevision(p) => {
            if p.correction.schema_version != 1 {
                return Err(EngineError::version());
            }
            RelationshipSourceRowV1::validate_all("row", std::slice::from_ref(&p.row))?;
            if RecordId::from(p.id) == p.receipt_id.into()
                || RecordId::from(p.id) == p.capture.into()
                || p.profile.media_type != RELATIONSHIP_CORRECTION_MEDIA
                || p.profile.byte_count.0 > 1_048_576
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["ImportReceipt"], p.receipt_id, None);
            m.reference(&["RelationshipCapture"], p.capture, None);
            m.optional(&["RelationshipParseRevision"], p.prior_parse);
            m.content(&p.profile)?;
        }
        AuthoritativeRecordV1::RelationshipCapture(capture) => {
            RelationshipSourceRowV1::validate_all("rows", &capture.rows)?;
            if RecordId::from(capture.id) == capture.receipt_id.into()
                || capture.raw.media_type != RELATIONSHIP_SOURCE_MEDIA
                || capture.raw.byte_count.0 > 1_048_576
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["ImportReceipt"], capture.receipt_id, None);
            m.content(&capture.raw)?;
        }
        AuthoritativeRecordV1::AssociationRevision(revision) => {
            if revision.legs.is_empty()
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
            let root = revision.root;
            let root_kind = scoped(root, revision.kind.name());
            match revision.prior_revision {
                None if revision.id == root => {
                    m.define("AssociationRoot", root, 0, false);
                    m.define("AssociationRootKind", &root_kind, 0, false);
                }
                Some(prior) if prior != revision.id && revision.id != root => {
                    m.reference(&["AssociationFamilyRevision"], scoped(root, prior), None);
                    m.define("AssociationSuccessor", prior, 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["AssociationRoot"], root, None);
            m.reference(&["AssociationRootKind"], &root_kind, None);
            m.define(
                "AssociationFamilyRevision",
                scoped(root, revision.id),
                0,
                false,
            );
            m.many(&["FinancialLeg"], &revision.legs);
            m.optional(&["FinancialLeg"], revision.survivor);
            m.many(&["Recognition"], &revision.retired_recognitions);
            m.many(&["Recognition"], &revision.recognitions);
            m.many(&["ActivityAdoption"], &revision.superseded_adoptions);
            for edge in &revision.captured_allocations {
                m.reference(&["FinancialLeg"], edge.leg, None);
                m.reference(&["RelationshipCapture"], edge.source.capture, None);
                m.optional(&["RelationshipParseRevision"], edge.source.parse_revision);
            }
            for edge in &revision.allocations {
                m.reference(&["FinancialLeg"], edge.leg, None);
                m.adopted_source(&edge.source);
            }
            m.policy(&revision.governing_policy);
            m.interpretation(&revision.interpretation);
        }
        AuthoritativeRecordV1::PendingExpiry(expiry) => {
            if RecordId::from(expiry.id) == expiry.pending_adoption.into() {
                return Err(EngineError::invalid());
            }
            m.reference(&["PendingAdoption"], expiry.pending_adoption, None);
            m.define("PendingConsumption", expiry.pending_adoption, 0, false);
            m.policy(&expiry.governing_policy);
            m.interpretation(&expiry.interpretation);
        }
        AuthoritativeRecordV1::ActivityAdoption(a) => {
            if a.legs.is_empty()
                || a.legs.len() > 1024
                || a.facets.len() > 16384
                || a.legs
                    .iter()
                    .any(|leg| !a.facets.iter().any(|f| f.leg_id == *leg))
                || a.facets.iter().any(|f| !a.legs.contains(&f.leg_id))
            {
                return Err(EngineError::invalid());
            }
            match &a.status {
                ActivityStatusV1::Pending => {
                    m.define("PendingAdoption", a.id, 0, false);
                }
                ActivityStatusV1::Posted(posted) => {
                    m.reference(&["Recognition"], posted.recognition, None);
                    if let Some(prior) = posted.kind.prior_pending() {
                        m.reference(&["PendingAdoption"], prior, None);
                        m.define("PendingConsumption", prior, 0, false);
                    }
                }
            }
            m.reference(&["FinancialEvent"], a.event_id, None);
            m.many(&["FinancialLeg"], &a.legs);
            for leg in &a.legs {
                m.define("AdoptedFinancialLeg", leg, 0, false);
            }
            for facet in &a.facets {
                m.adopted_source(&facet.source);
            }
            m.policy(&a.governing_policy);
            m.interpretation(&a.interpretation);
            if let Some(opening) = a.opening() {
                if opening.included_activity.len() > 4096 {
                    return Err(EngineError::invalid());
                }
                m.reference(&["AccountingSegment"], opening.segment_id, None);
                m.reference(&["AccountComponent"], opening.component_id, None);
                m.adopted_source(&opening.evidence);
                for source in &opening.included_activity {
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
            if manifest.native_semantics != 1
                || manifest.instructions.byte_count.0 > 67_108_864
                || manifest.result_expectations.native_operation_count.0 > 20_000
            {
                return Err(EngineError::invalid());
            }
            m.content(&manifest.instructions)?;
            m.prefixes.push(manifest.preconditions.through.0);
        }
        AuthoritativeRecordV1::Dataset(dataset) => {
            m.reference(&["UnitCatalog"], dataset.unit_catalog, None);
            m.reference(&["Unit"], dataset.reporting_currency, None);
        }
        AuthoritativeRecordV1::DatasetPolicy(policy) => {
            m.reference(&["DatasetPolicy"], policy.opening_policy, None);
            m.reference(&["DatasetPolicy"], policy.withholding_policy, None);
        }
        AuthoritativeRecordV1::DatasetPolicyRevision(revision) => {
            m.reference(&["DatasetPolicy"], revision.policy_id, None);
        }
        AuthoritativeRecordV1::UnitCatalog(catalog) => {
            for unit in &catalog.units {
                m.define("Unit", unit.id, 0, true);
            }
        }
        AuthoritativeRecordV1::AccountComponent(component) => {
            m.define("Account", component.account_id, 0, true);
            m.reference(&["Unit"], component.unit_id, None);
            m.many(&["AccountComponent"], &component.overlapping_components);
        }
        AuthoritativeRecordV1::AccountAlias(_) | AuthoritativeRecordV1::OwnershipPerimeter(_) => {}
        AuthoritativeRecordV1::ImportReceipt(receipt) => {
            for content in &receipt.contents {
                m.content(content)?;
            }
        }
        AuthoritativeRecordV1::ObservationVersion(observation) => {
            m.optional(&["ObservationVersion"], observation.prior_version);
            m.optional(&["ObservationVersion"], observation.tombstone_of);
            m.contents.push(Content {
                digest: observation.content_digest,
                size: None,
            });
        }
        AuthoritativeRecordV1::AddressedParseProduct(product) => {
            product.validate()?;
            let source = product.product.source_version_id;
            m.reference(&["ObservationVersion"], source, None);
            for facet in &product.product.facets {
                m.define("Facet", scoped(source, facet.lineage_key), 0, true);
            }
        }
        AuthoritativeRecordV1::FinancialEvent(event) => {
            m.many(&["FinancialLeg"], &event.legs);
            m.stated_interpretation(&event.interpretation);
        }
        AuthoritativeRecordV1::FinancialLeg(leg) => {
            m.reference(&["FinancialEvent"], leg.event_id, None);
            m.allocations(&leg.allocations);
            m.stated_interpretation(&leg.interpretation);
        }
        AuthoritativeRecordV1::Decision(decision) => {
            m.many(RECORDS, &decision.references);
            m.many(RECORDS, &decision.adopted_result);
            m.many(&["Decision"], &decision.corrections);
            m.many(&["Decision"], &decision.supersedes);
            m.policy(&decision.policy);
        }
        AuthoritativeRecordV1::Recognition(recognition) => {
            m.many(&["FinancialLeg"], &recognition.leg_ids);
            m.allocations(&recognition.evidence_allocations);
            m.reference(
                &["DateConversionPolicy"],
                recognition.date_policy.id,
                Some(recognition.date_policy.version),
            );
            for posting in &recognition.postings {
                m.define("Posting", posting.id, 0, false);
            }
        }
        AuthoritativeRecordV1::RecognitionCorrectionRevision(r) => {
            match &r.remap_disposition {
                RecognitionCorrectionRemapV1::UnchangedStableLegs => {}
                RecognitionCorrectionRemapV1::ReinterpretedStableLegs(new) => {
                    m.policy(&new.governing_policy);
                }
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(adoptions))
                    if adoptions.retired != adoptions.replacement =>
                {
                    m.reference(&["ActivityAdoption"], adoptions.retired, None);
                    m.reference(&["ActivityAdoption"], adoptions.replacement, None);
                    m.define("ReplacedAdoption", adoptions.retired, 0, false);
                }
                // A loan payment resolution names the two payments.
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(
                    payments,
                )) if payments.retired != payments.replacement => {
                    m.reference(&["LoanPayment"], payments.retired, None);
                    m.reference(&["LoanPayment"], payments.replacement, None);
                    m.define("ReplacedLoanPayment", payments.retired, 0, false);
                }
                RecognitionCorrectionRemapV1::ReplacedLegs(_) => {
                    return Err(EngineError::invalid());
                }
                RecognitionCorrectionRemapV1::ReplacedTrade {
                    retired_trade,
                    replacement_trade,
                    retired_disposal_bases,
                    retired_lot_transfers,
                } => {
                    if retired_trade == replacement_trade {
                        return Err(EngineError::invalid());
                    }
                    m.reference(&["Trade"], retired_trade, None);
                    m.reference(&["Trade"], replacement_trade, None);
                    m.many(&["DisposalBasis"], retired_disposal_bases);
                    m.many(&["LotTransfer"], retired_lot_transfers);
                }
            }
            if r.prior_recognition == r.replacement_recognition || r.reason.trim().is_empty() {
                return Err(EngineError::invalid());
            }
            m.reference(&["Recognition"], r.prior_recognition, None);
            m.reference(&["Recognition"], r.replacement_recognition, None);
            m.define(
                "RecognitionCorrectionSuccessor",
                r.prior_recognition,
                0,
                false,
            );
        }
        AuthoritativeRecordV1::AccountingSegment(segment) => {
            m.reference(&["AccountComponent"], segment.component, None);
            m.optional(&["AccountingSegment"], segment.prior_segment);
            m.reference(&["Recognition"], segment.opening, None);
            m.many(&["Recognition"], &segment.included_activity);
            m.many(&["Recognition"], &segment.replacement_closure);
        }
        AuthoritativeRecordV1::SegmentReemission(r) => {
            if r.original == r.replacement {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountingSegment"], r.segment, None);
            m.reference(&["Recognition"], r.original, None);
            m.reference(&["Recognition"], r.replacement, None);
            m.define("SegmentReemissionOriginal", r.original, 0, false);
        }
        AuthoritativeRecordV1::ReconciliationClaim(claim) => {
            m.many(EVIDENCE, &claim.evidence_dependencies);
            m.many(&["Decision"], &claim.decision_dependencies);
            m.many(
                &[
                    "Recognition",
                    "FinancialLeg",
                    "AssociationRevision",
                    "AccountingSegment",
                    "CorporateAction",
                ],
                &claim.accounting_dependencies,
            );
            m.reference(&["Unit"], claim.unit, None);
            m.many(RECORDS, &claim.exclusions);
            m.allocations(&claim.matched_allocations);
        }
        AuthoritativeRecordV1::Security(security) => {
            match security.prior_revision {
                None if security.id == security.root => {}
                Some(prior) if prior != security.id && security.id != security.root => {
                    m.reference(&["Security"], security.root, None);
                    m.reference(&["Security"], prior, None);
                    m.define("SecuritySuccessor", prior, 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["Unit"], security.unit_id, None);
        }
        AuthoritativeRecordV1::Position(position) => {
            m.reference(&["Security"], position.security, None);
        }
        AuthoritativeRecordV1::Trade(trade) => {
            m.reference(&["Position"], trade.position, None);
            m.reference(&["FinancialEvent"], trade.event_id, None);
            m.reference(&["Recognition"], trade.recognition, None);
            for side in [&trade.cash, &trade.quantity] {
                if let SourceValue::Known(facet) = side {
                    m.adopted_leg(facet.leg_id, Some(&facet.source));
                }
            }
            m.policy(&trade.governing_policy);
            m.interpretation(&trade.interpretation);
        }
        AuthoritativeRecordV1::FxExchange(exchange) => {
            m.reference(&["FinancialEvent"], exchange.event_id, None);
            m.reference(&["Recognition"], exchange.recognition, None);
            // An unresolved exchange may state no quote.
            let quote = match exchange.status.as_ref() {
                FxStatusV1::Validated(validated) => Some(&validated.quote),
                FxStatusV1::Unresolved(unresolved) => {
                    unresolved.stated.as_ref().map(|stated| &stated.quote)
                }
            };
            m.optional(&["Unit"], quote.map(|quote| quote.rate.per));
            for side in [&exchange.source, &exchange.destination] {
                m.adopted_leg(side.leg_id, Some(&side.source));
            }
            m.policy(&exchange.governing_policy);
            m.interpretation(&exchange.interpretation);
        }
        AuthoritativeRecordV1::DisposalBasis(basis) => {
            match basis.disposal {
                DisposalV1::Sale(trade) => m.reference(&["Trade"], trade, None),
                DisposalV1::CashInLieu(event) => m.reference(&["FinancialEvent"], event, None),
            }
            m.reference(&["Recognition"], basis.recognition, None);
            m.lots(&basis.shares, &basis.selection);
        }
        AuthoritativeRecordV1::LotTransfer(moved) => {
            m.reference(&["AssociationRevision"], moved.family, None);
            m.reference(&["Position"], moved.source, None);
            m.reference(&["Position"], moved.destination, None);
            m.reference(&["Recognition"], moved.departure, None);
            m.reference(&["Recognition"], moved.arrival, None);
            m.optional(&["Recognition"], moved.recognition);
            m.lots(&moved.shares, &moved.selection);
        }
        AuthoritativeRecordV1::FxRates(rates) => {
            m.reference(&["ImportReceipt"], rates.receipt, None);
            for rate in &rates.rates {
                m.reference(&["ObservationVersion"], rate.observation, None);
                m.reference(&["Unit"], rate.rate.per, None);
            }
        }
        AuthoritativeRecordV1::HoldingsSnapshot(snapshot) => {
            m.reference(&["ImportReceipt"], snapshot.receipt, None);
            m.reference(&["Unit"], snapshot.currency, None);
            for holding in &snapshot.holdings {
                m.reference(&["ObservationVersion"], holding.observation, None);
                m.optional(&["Security"], holding.security);
            }
            for absence in &snapshot.absences {
                m.reference(&["Position"], absence.position, None);
                m.reference(&["Security"], absence.security, None);
                m.optional(&["HoldingsSnapshot"], absence.prior);
            }
            for price in &snapshot.prices {
                m.reference(&["ObservationVersion"], price.observation, None);
                m.optional(&["Security"], price.security);
            }
        }
        AuthoritativeRecordV1::Reinvestment(link) => {
            m.reference(&["ActivityAdoption"], link.adoption, None);
            m.reference(&["Trade"], link.trade, None);
            m.define("ReinvestedAdoption", link.adoption, 0, false);
            m.define("ReinvestedTrade", link.trade, 0, false);
        }
        AuthoritativeRecordV1::CorporateAction(action) => {
            m.reference(&["Security"], action.security, None);
            // An unsupported action states neither list.
            if let CorporateActionTermsV1::Split(split) = &action.terms {
                for adjustment in &split.adjustments {
                    m.reference(&["Position"], adjustment.position, None);
                    m.reference(&["Recognition"], adjustment.recognition, None);
                }
                for paid in &split.cash_in_lieu {
                    m.reference(&["Position"], paid.position, None);
                    m.reference(&["FinancialEvent"], paid.event_id, None);
                    m.reference(&["Recognition"], paid.recognition, None);
                    m.adopted_leg(paid.cash.leg_id, Some(&paid.cash.source));
                }
            }
            m.interpretation(&action.interpretation);
        }
        AuthoritativeRecordV1::ManualObservation(observation) => {
            if observation.prior_observation == Some(observation.id) {
                return Err(EngineError::invalid());
            }
            m.reference(&["AccountComponent"], observation.component, None);
            m.many(
                &["ImportReceipt", "ObservationVersion"],
                &observation.evidence,
            );
            // One observation replaces each prior one, so a chain never forks.
            if let Some(prior) = observation.prior_observation {
                m.reference(&["ManualObservation"], prior, None);
                m.define("ManualObservationSuccessor", prior, 0, false);
            }
        }
        AuthoritativeRecordV1::LoanPayment(payment) => {
            m.reference(&["AccountComponent"], payment.loan, None);
            m.reference(&["FinancialEvent"], payment.event_id, None);
            m.reference(&["Recognition"], payment.recognition, None);
            // A payment adopts its cash leg and its principal leg once each.
            m.adopted_leg(payment.cash.leg_id, Some(&payment.cash.source));
            if let Some(principal) = &payment.principal_leg {
                m.adopted_leg(principal.leg_id, principal.source.as_ref());
            }
            m.policy(&payment.governing_policy);
            m.interpretation(&payment.interpretation);
        }
        AuthoritativeRecordV1::SplitCorrection(correction) => {
            if correction.retired_action == correction.replacement_action
                || correction.reason.trim().is_empty()
            {
                return Err(EngineError::invalid());
            }
            m.reference(&["CorporateAction"], correction.retired_action, None);
            m.reference(&["CorporateAction"], correction.replacement_action, None);
            m.many(&["Recognition"], &correction.retired_recognitions);
            m.many(&["DisposalBasis"], &correction.retired_disposal_bases);
            m.many(&["LotTransfer"], &correction.retired_lot_transfers);
            // One correction retires each action, so a chain never forks.
            m.define(
                "SplitCorrectionSuccessor",
                correction.retired_action,
                0,
                false,
            );
        }
        AuthoritativeRecordV1::ReconciliationDisposition(disposition) => {
            m.reference(&["ReconciliationClaim"], disposition.claim, None);
        }
        AuthoritativeRecordV1::Organization(organization) => {
            m.many(&["FinancialLeg"], organization.kind.targets());
            m.optional(&["Organization"], organization.kind.parent());
            m.optional(&["Organization"], organization.supersedes);
        }
        AuthoritativeRecordV1::OrganizationAssignment(a) => {
            match &a.source {
                OrganizationSourceV1::Owner => {}
                OrganizationSourceV1::Proposal(proposal) => {
                    m.reference(&["OrganizationProposal"], proposal, None);
                }
                OrganizationSourceV1::Rule(rule) => {
                    m.reference(&["RuleDefinition"], rule.rule, None);
                    m.optional(&["RuleGrant"], rule.grant);
                }
            }
            match (a.version, a.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != a.id => {
                    m.reference(&["OrganizationAssignment"], prior, None);
                    m.define("OrganizationAssignmentSuccessor", prior, 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.many(&["FinancialLeg"], &a.legs);
            let named = a.change.value().map(AssignedValueV1::definitions);
            for definition in named.into_iter().flatten() {
                m.reference(&["Organization"], definition, None);
            }
        }
        AuthoritativeRecordV1::RuleDefinition(r) => {
            match (r.version, r.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != r.id => {
                    m.reference(&["RuleDefinition"], prior, None);
                    m.define("RuleDefinitionSuccessor", prior, 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["Organization"], r.adopted_value, None);
        }
        AuthoritativeRecordV1::RuleGrant(g) => {
            match (g.version, g.supersedes) {
                (1, None) => {}
                (version, Some(prior)) if version > 1 && prior != g.id => {
                    m.reference(&["RuleGrant"], prior, None);
                    m.define("RuleGrantSuccessor", prior, 0, false);
                }
                _ => return Err(EngineError::invalid()),
            }
            m.reference(&["RuleDefinition"], g.rule_id, None);
        }
        AuthoritativeRecordV1::OrganizationProposal(p) => {
            m.many(&["FinancialLeg"], &p.legs);
            for input in &p.inputs {
                m.reference(&["FinancialLeg"], input.leg, None);
                m.reference(&["ObservationVersion"], input.observation, None);
            }
            m.many(RECORDS, &p.context);
            for output in &p.outputs {
                m.reference(&["FinancialLeg"], output.leg, None);
                m.reference(&["Organization"], output.value, None);
            }
        }
        AuthoritativeRecordV1::Review(review) => m.many(RECORDS, &review.targets),
        AuthoritativeRecordV1::Commitment(commitment) => m.commitment(commitment)?,
        AuthoritativeRecordV1::OccurrenceMatch(matched) => m.occurrence_match(matched),
        AuthoritativeRecordV1::Scenario(scenario) => {
            m.many(&["Commitment"], &scenario.commitments);
        }
        AuthoritativeRecordV1::ForecastRun(run) => {
            let request = &run.request;
            m.reference(&["Scenario"], request.scenario, None);
            for version in &request.commitment_versions {
                m.reference(&["Commitment"], version.id, Some(version.version));
            }
            for version in &request.assumption_versions {
                m.reference(
                    &["Assumption"],
                    scoped(run.id, version.id),
                    Some(version.version),
                );
            }
            let expanded = &run.expanded_inputs;
            for commitment in &expanded.commitments {
                m.reference(&["Commitment"], commitment.id, Some(commitment.version));
                m.commitment(commitment)?;
            }
            for occurrence in &expanded.occurrences {
                let commitment = occurrence.key.commitment_id;
                m.reference(&["Commitment"], commitment, None);
                m.planned_legs(&occurrence.legs, commitment)?;
            }
            for assumption in &expanded.assumptions {
                m.define(
                    "Assumption",
                    scoped(run.id, assumption.id),
                    assumption.version,
                    false,
                );
                m.optional(&["Organization"], assumption.category);
                m.many(&["FinancialLeg"], &assumption.exclusions);
                m.interpretation(&assumption.provenance);
            }
            for position in &expanded.starting_positions {
                m.many(RECORDS, &position.selected_basis);
                for matched in &position.inclusion_map {
                    m.occurrence_match(matched);
                }
            }
            for matched in &expanded.matches {
                m.occurrence_match(matched);
            }
            for output in &run.outputs {
                m.many(RECORDS, &output.matching_conflicts);
                for matched in &output.inclusion_maps {
                    m.occurrence_match(matched);
                }
            }
            m.content(&run.calendar_data.timezone_data)?;
        }
    }
    Ok(m)
}

/// A child identity is unique only within its parent.
fn scoped(parent: impl Display, id: impl Display) -> String {
    format!("{parent}/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use currents_types::{
        fx::{FxExchangeV1, FxRatesV1},
        ids::EventId,
        investments::{DisposalBasisV1, HoldingsSnapshotV1},
        ledger::RecognitionCorrectionRevisionV1,
        loans::LoanPaymentRecordV1,
        manual::ManualObservationV1,
        policy::DatasetPolicyRevisionV1,
    };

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
        // Each fee names its account, and the status names its quote,
        // validated or stated.
        let quote = serde_json::json!({"rate": {"per": id(1), "price": eur("9", 1)}, "quoted_at": day, "source": "synthetic-bank"});
        let statuses = [
            serde_json::json!({"kind": "Validated", "value": {"quote": quote, "increment": eur("1", 2), "exact": eur("90", 0), "remainder": eur("0", 0)}}),
            serde_json::json!({"kind": "Unresolved", "value": {"stated": {"quote": quote, "implied": eur("90", 0), "difference": eur("1", 0)}, "explanation": "synthetic"}}),
        ];
        for status in statuses {
            let mut exchange: FxExchangeV1 = serde_json::from_value(serde_json::json!({
                "id": id(7300),
                "schema_version": 1,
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
            for (kind, n) in [
                ("FinancialEvent", 7301),
                ("FinancialLeg", 7302),
                ("FinancialLeg", 7303),
                ("ObservationVersion", 7100),
                ("AddressedParseProduct", 7201),
                ("Recognition", 7304),
                ("Account", 7070),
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
            exchange.schema_version = 2;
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
                "rate": {"per": eur, "price": {"coefficient": "110", "scale": 2, "unit_id": usd}},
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
    fn disposal_basis_references_the_disposal_it_names() {
        let mut basis: DisposalBasisV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000008590",
            "schema_version": 1,
            "disposal": {"kind": "Sale", "value": "00000000-0000-0000-0000-000000008500"},
            "selection": {"kind": "Fifo"},
            "result": {"kind": "Partial", "value": {
                "quantity": {"coefficient": "0", "scale": 0, "unit_id": "00000000-0000-0000-0000-000000000001"},
                "carrying_cost": {"coefficient": "0", "scale": 0, "unit_id": "00000000-0000-0000-0000-000000000001"},
                "unknown_quantity": {"coefficient": "0", "scale": 0, "unit_id": "00000000-0000-0000-0000-000000000001"}
            }},
            "shares": [],
            "gain_account": "00000000-0000-0000-0000-000000008510",
            "recognition": "00000000-0000-0000-0000-000000008520"
        }))
        .unwrap();
        let names = |basis: &DisposalBasisV1, kind: &str| {
            describe(&AuthoritativeRecordV1::DisposalBasis(basis.clone()))
                .unwrap()
                .references
                .iter()
                .any(|r| r.kinds == [kind] && r.id == "00000000-0000-0000-0000-000000008500")
        };
        assert!(names(&basis, "Trade"));
        basis.disposal =
            DisposalV1::CashInLieu(EventId::new(uuid::Uuid::from_u128(0x8500)).unwrap());
        assert!(names(&basis, "FinancialEvent"));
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
        for (kind, owner, replaced) in [
            ("Adoption", "ActivityAdoption", "ReplacedAdoption"),
            ("LoanPayment", "LoanPayment", "ReplacedLoanPayment"),
        ] {
            let revision: RecognitionCorrectionRevisionV1 =
                serde_json::from_value(serde_json::json!({
                    "id": "00000000-0000-0000-0000-000000001450",
                    "schema_version": 3,
                    "prior_recognition": "00000000-0000-0000-0000-000000001304",
                    "replacement_recognition": "00000000-0000-0000-0000-000000001404",
                    "reason": "Synthetic resolution",
                    "remap_disposition": {"ReplacedLegs": {
                        "kind": kind,
                        "value": {"retired": retired, "replacement": replacement}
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
                        .any(|r| r.kinds == [owner] && r.id == id)
                );
            }
            assert!(
                m.definitions
                    .iter()
                    .any(|d| d.kind == replaced && d.id == retired)
            );
        }
    }
}
