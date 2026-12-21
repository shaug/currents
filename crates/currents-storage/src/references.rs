//! Role-specific identity/reference index. Provenance UUIDs are not record FKs.
use currents_types::{
    accounting::DateConversionPolicyV1,
    amount::Amount,
    associations::{
        AssociationRevisionV1, RELATIONSHIP_CORRECTION_MEDIA, RELATIONSHIP_SOURCE_MEDIA,
        RelationshipCaptureV1, RelationshipParseRevisionV1, RelationshipSourceRowV1,
    },
    errors::EngineError,
    evidence::{
        AddressedParseProductV1, ContentReferenceV1, EvidenceAllocationV1, ImportReceiptV1,
        ObservationVersionV1,
    },
    ids::{AccountId, CommitmentId, Digest, LegId, RecordId, UnitId},
    investments::{CorporateActionTermsV1, CorporateActionV1, LotSelectionV1, SecurityV1},
    ledger::{
        AccountingSegmentV1, FinancialLegV1, InterpretationV1, RecognitionCorrectionRemapV1,
        RecognitionV1, ReplacedLegsV1, UnitCatalogV1,
    },
    manual::ManualObservationV1,
    organization::{OrganizationAssignmentV1, OrganizationRecordV1, RuleDefinitionV1, RuleGrantV1},
    planning::{CommitmentV1, ForecastAssumptionV1, OccurrenceMatchV1, PlannedLegV1, ScenarioV1},
    policy::{DatasetDefinitionV1, DatasetPolicyV1, PolicyReferenceV1},
    recognition::{AccountCatalogRevisionV1, ActivityStatusV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::EffectsV1,
    state::{KINDS, RecordKind},
    time::ReadBasis,
    walk::{Walk, Walker},
};
use std::{collections::BTreeMap, fmt::Display, sync::LazyLock};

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
    /// The record's own ID, which defines it rather than refers to it.
    own: RecordId,
    /// The position of each walked reference that no stated reference has
    /// refined yet, by target ID.
    walked: BTreeMap<String, Vec<usize>>,
}
/// The addressable record families a bare record ID may name: every kind but
/// the dataset.
pub(crate) static RECORDS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    KINDS
        .iter()
        .copied()
        .filter(|kind| *kind != DatasetDefinitionV1::KIND)
        .collect()
});
/// The kinds of record an interpretation or a claim cites as evidence.
const EVIDENCE: &[&str] = &[
    ObservationVersionV1::KIND,
    ImportReceiptV1::KIND,
    AddressedParseProductV1::KIND,
    RelationshipCaptureV1::KIND,
    RelationshipParseRevisionV1::KIND,
];

/// Result effects use family existence, not changed-record or latest-version semantics.
/// The canonical commit carries them directly; they are not synthetic item rows.
/// Each account and amount effect has one permitted kind. Record and
/// invalidation effects name a record by ID alone, so exactly one of `RECORDS`
/// must define each.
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
            id: amount.unit_id().to_string(),
            version: None,
        }))
        .chain(
            effects
                .records
                .iter()
                .chain(&effects.invalidations)
                .map(|id| Reference {
                    kinds: RECORDS.iter().map(|kind| (*kind).into()).collect(),
                    id: id.to_string(),
                    version: None,
                }),
        )
}

impl Reference {
    /// Whether this names a record by ID alone: any kind in `RECORDS`, at its
    /// lowest version.
    pub(crate) fn kindless(&self) -> bool {
        self.version.is_none()
            && self
                .kinds
                .iter()
                .map(String::as_str)
                .eq(RECORDS.iter().copied())
    }
}

/// Every record, unit, account, amount and read basis in a record refers to
/// that record, unit or account, to the amount's unit, and to the basis's
/// dataset and unit catalog version. The record's own ID defines it instead.
/// Source identities, actor and grant IDs and opaque text are never references.
impl Walker for Metadata {
    fn account(&mut self, id: AccountId) {
        self.walked(&["Account"], id);
    }
    fn amount(&mut self, amount: &Amount) {
        self.unit(amount.unit_id());
    }
    fn basis(&mut self, basis: &ReadBasis) {
        self.walked(&[DatasetDefinitionV1::KIND], basis.dataset_id);
        self.reference(
            &["DatasetCatalog"],
            basis.dataset_id,
            Some(basis.unit_catalog_version),
        );
        self.prefixes.push(basis.through_commit.0);
    }
    fn record(&mut self, id: RecordId, kind: Option<&'static str>) {
        match kind {
            None => self.walked(&RECORDS, id),
            Some(kind) if self.own == id && kind == self.kind => {}
            Some(kind) => self.walked(&[kind], id),
        }
    }
    fn unit(&mut self, id: UnitId) {
        self.walked(&["Unit"], id);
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
    /// A walked reference to `id` as one of `kinds`. A record that holds an
    /// ID in several fields refers to it once.
    fn walked(&mut self, kinds: &[&str], id: impl Display) {
        let id = id.to_string();
        let walked = self.walked.entry(id.clone()).or_default();
        if walked.iter().any(|at| self.references[*at].kinds == kinds) {
            return;
        }
        walked.push(self.references.len());
        self.references.push(Reference {
            kinds: kinds.iter().map(|s| (*s).into()).collect(),
            id,
            version: None,
        });
    }
    /// A reference to `id` as one of `kinds`, at `version` when it states
    /// one. The walk knows no version and no role's narrower kinds, so this
    /// refines the narrowest walked reference to `id` that permits each of
    /// `kinds` instead of adding a second.
    fn reference(&mut self, kinds: &[&str], id: impl Display, version: Option<u32>) {
        let reference = Reference {
            kinds: kinds.iter().map(|s| (*s).into()).collect(),
            id: id.to_string(),
            version: version.map(i64::from),
        };
        let references = &mut self.references;
        let refined = self.walked.get_mut(&reference.id).and_then(|walked| {
            let (refined, _) = walked
                .iter()
                .enumerate()
                .filter(|(_, at)| {
                    let permitted = &references[**at].kinds;
                    kinds.iter().all(|kind| permitted.iter().any(|k| k == kind))
                })
                .min_by_key(|(_, at)| references[**at].kinds.len())?;
            Some(walked.swap_remove(refined))
        });
        match refined {
            Some(at) => references[at] = reference,
            None => references.push(reference),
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
        self.reference(
            &["DatasetPolicyVersion"],
            policy.identity,
            Some(policy.version),
        );
    }
    fn allocations(&mut self, allocations: &[EvidenceAllocationV1]) {
        for allocation in allocations {
            self.reference(
                &["Facet"],
                scoped(allocation.observation, allocation.facet),
                None,
            );
        }
    }
    fn adopted_source(&mut self, source: &SourceFacetBindingV1) {
        self.reference(&["Facet"], scoped(source.observation, source.facet), None);
    }
    /// A leg a record adopts, once, with the source facet it binds.
    fn adopted_leg(&mut self, leg: LegId, source: Option<&SourceFacetBindingV1>) {
        self.define("AdoptedFinancialLeg", leg, 0, false);
        if let Some(source) = source {
            self.adopted_source(source);
        }
    }
    fn interpretation(&mut self, interpretation: &InterpretationV1) {
        self.many(EVIDENCE, &interpretation.evidence);
    }
    fn selection(&mut self, selection: &LotSelectionV1) {
        if let LotSelectionV1::Explicit {
            attributed_choice, ..
        } = selection
        {
            self.interpretation(attributed_choice);
        }
    }
    fn planned_legs(&mut self, legs: &[PlannedLegV1], commitment: CommitmentId) {
        for leg in legs {
            self.define("PlannedLeg", scoped(commitment, leg.id), 0, true);
        }
    }
    /// Record `id` of `kind`, one revision on the shared shape. The first
    /// revision is its own identity at version 1. Each revision defines its
    /// `{kind}Link` under its identity, and each later one refers to its
    /// prior's link at the version before its own. An identity defines each
    /// `{kind}Version` once, so its revisions never fork or skip a version,
    /// and another record can name one by identity and version. A link is
    /// not `{kind}Revision`, which names the `DatasetPolicyRevision` kind.
    fn revision<I: Display + PartialEq + Copy>(
        &mut self,
        kind: &str,
        id: I,
        revision: &RevisionV1<I>,
    ) -> Result<(), EngineError> {
        let (identity, version) = (revision.identity, revision.version);
        let link = format!("{kind}Link");
        match (revision.prior, version.checked_sub(1)) {
            (None, Some(0)) if identity == id => {}
            (Some(prior), Some(before)) if before > 0 && prior != id && identity != id => {
                self.reference(&[&link], scoped(identity, prior), Some(before));
            }
            _ => return Err(EngineError::invalid()),
        }
        self.define(&link, scoped(identity, id), version, false);
        self.define(&format!("{kind}Version"), identity, version, false);
        Ok(())
    }
    /// A commitment defines its planned legs under its identity, so every
    /// revision may plan the same leg.
    fn commitment(&mut self, c: &CommitmentV1) -> Result<(), EngineError> {
        let identity = c.revision.identity;
        self.content(&c.calendar_data.timezone_data)?;
        self.planned_legs(&c.legs, identity);
        self.interpretation(&c.provenance);
        for exception in &c.exceptions {
            self.planned_legs(exception.action.legs(), identity);
        }
        Ok(())
    }
    fn occurrence_match(&mut self, m: &OccurrenceMatchV1) {
        let commitment = m.occurrence.commitment_id;
        self.reference(&["PlannedLeg"], scoped(commitment, m.planned_leg), None);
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
pub(crate) fn describe(record: &AuthoritativeRecordV1) -> Result<Metadata, EngineError> {
    if let AuthoritativeRecordV1::Decision(decision) = record
        && decision.schema_version != 1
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
        own: record.id(),
        walked: BTreeMap::new(),
    };
    m.define(kind, record.id(), record.version().unwrap_or(0), false);
    record.walk(&mut m);
    // Matching the enum makes a newly added variant a compile failure.
    match record {
        AuthoritativeRecordV1::AccountCatalogRevision(r) => {
            if RecordId::from(r.id) == r.component_id.into()
                || r.component_id != r.catalog.component_id
                || r.account_id != r.catalog.account_id
            {
                return Err(EngineError::invalid());
            }
            m.revision(AccountCatalogRevisionV1::KIND, r.id, &r.revision)?;
            // A component has one chain: its first revision defines the
            // component's chain once, and each later revision's prior
            // revises the same component.
            m.define(
                "CatalogComponentRevision",
                scoped(r.component_id, r.id),
                0,
                false,
            );
            match r.revision.prior {
                None => m.define("CatalogComponent", r.component_id, 0, false),
                Some(prior) => m.reference(
                    &["CatalogComponentRevision"],
                    scoped(r.component_id, prior),
                    None,
                ),
            }
        }
        AuthoritativeRecordV1::RelationshipParseRevision(p) => {
            RelationshipSourceRowV1::validate_all("row", std::slice::from_ref(&p.row))?;
            if RecordId::from(p.id) == p.receipt_id.into()
                || RecordId::from(p.id) == p.capture.into()
                || p.profile.media_type != RELATIONSHIP_CORRECTION_MEDIA
                || p.profile.byte_count.0 > 1_048_576
            {
                return Err(EngineError::invalid());
            }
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
            m.revision(AssociationRevisionV1::KIND, revision.id, &revision.revision)?;
            // The first revision defines the family's kind, and every
            // revision keeps it.
            let kind = scoped(revision.revision.identity, revision.kind.name());
            if revision.revision.prior.is_none() {
                m.define("AssociationKind", &kind, 0, false);
            }
            m.reference(&["AssociationKind"], &kind, None);
            for edge in &revision.allocations {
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
                    if let Some(prior) = posted.kind.prior_pending() {
                        m.reference(&["PendingAdoption"], prior, None);
                        m.define("PendingConsumption", prior, 0, false);
                    }
                }
            }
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
                m.adopted_source(&opening.evidence);
                for source in &opening.included_activity {
                    m.adopted_source(source);
                }
            }
        }
        AuthoritativeRecordV1::DateConversionPolicy(p) => {
            m.revision(DateConversionPolicyV1::KIND, p.id, &p.revision)?;
        }
        AuthoritativeRecordV1::FrozenAccountingManifest(manifest) => {
            if manifest.instructions.byte_count.0 > 67_108_864
                || manifest.result_expectations.native_operation_count.0 > 20_000
            {
                return Err(EngineError::invalid());
            }
            m.content(&manifest.instructions)?;
            m.prefixes.push(manifest.preconditions.through.0);
        }
        AuthoritativeRecordV1::DatasetPolicy(policy) => {
            m.revision(DatasetPolicyV1::KIND, policy.id, &policy.revision)?;
        }
        AuthoritativeRecordV1::UnitCatalog(catalog) => {
            m.revision(UnitCatalogV1::KIND, catalog.id, &catalog.revision)?;
            for unit in &catalog.units {
                m.define("Unit", unit.id, 0, true);
            }
        }
        AuthoritativeRecordV1::AccountComponent(component) => {
            m.define("Account", component.account_id, 0, true);
        }
        AuthoritativeRecordV1::ImportReceipt(receipt) => {
            for content in &receipt.contents {
                m.content(content)?;
            }
        }
        AuthoritativeRecordV1::ObservationVersion(observation) => {
            m.revision(
                ObservationVersionV1::KIND,
                observation.id,
                &observation.revision,
            )?;
            m.contents.push(Content {
                digest: observation.content_digest,
                size: None,
            });
        }
        AuthoritativeRecordV1::AddressedParseProduct(product) => {
            product.validate()?;
            let source = product.product.source_version_id;
            for facet in &product.product.facets {
                m.define("Facet", scoped(source, facet.lineage_key), 0, true);
            }
        }
        AuthoritativeRecordV1::FinancialLeg(leg) => m.allocations(&leg.allocations),
        AuthoritativeRecordV1::Decision(decision) => {
            if let Some(policy) = &decision.policy {
                m.policy(policy);
            }
        }
        AuthoritativeRecordV1::Recognition(recognition) => {
            m.allocations(&recognition.evidence_allocations);
            m.reference(
                &["DateConversionPolicyVersion"],
                recognition.date_policy.identity,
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
                    m.define("ReplacedAdoption", adoptions.retired, 0, false);
                }
                // A loan payment resolution names the two payments.
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(
                    payments,
                )) if payments.retired != payments.replacement => {
                    m.define("ReplacedLoanPayment", payments.retired, 0, false);
                }
                RecognitionCorrectionRemapV1::ReplacedLegs(_) => {
                    return Err(EngineError::invalid());
                }
                RecognitionCorrectionRemapV1::ReplacedTrade {
                    retired_trade,
                    replacement_trade,
                    ..
                } => {
                    if retired_trade == replacement_trade {
                        return Err(EngineError::invalid());
                    }
                }
                // An adoption retires once, by a leg correction or a
                // withdrawal.
                RecognitionCorrectionRemapV1::Withdrawn { adoption } => {
                    m.define("ReplacedAdoption", *adoption, 0, false);
                }
            }
            let withdrawn = matches!(
                r.remap_disposition,
                RecognitionCorrectionRemapV1::Withdrawn { .. }
            );
            if r.replacement_recognition == Some(r.prior_recognition)
                || withdrawn != r.replacement_recognition.is_none()
                || r.reason.trim().is_empty()
            {
                return Err(EngineError::invalid());
            }
            m.define(
                "RecognitionCorrectionSuccessor",
                r.prior_recognition,
                0,
                false,
            );
        }
        AuthoritativeRecordV1::SegmentReemission(r) => {
            if r.original == r.replacement {
                return Err(EngineError::invalid());
            }
            m.define("SegmentReemissionOriginal", r.original, 0, false);
        }
        AuthoritativeRecordV1::ReconciliationClaim(claim) => {
            m.many(EVIDENCE, &claim.evidence_dependencies);
            m.many(
                &[
                    RecognitionV1::KIND,
                    FinancialLegV1::KIND,
                    AssociationRevisionV1::KIND,
                    AccountingSegmentV1::KIND,
                    CorporateActionV1::KIND,
                ],
                &claim.accounting_dependencies,
            );
            m.allocations(&claim.matched_allocations);
        }
        AuthoritativeRecordV1::Security(security) => {
            m.revision(SecurityV1::KIND, security.id, &security.revision)?;
        }
        AuthoritativeRecordV1::Trade(trade) => {
            for facet in [&trade.cash, &trade.quantity].into_iter().flatten() {
                m.adopted_leg(facet.leg_id, Some(&facet.source));
            }
            m.policy(&trade.governing_policy);
            m.interpretation(&trade.interpretation);
        }
        AuthoritativeRecordV1::FxExchange(exchange) => {
            for side in [&exchange.source, &exchange.destination] {
                m.adopted_leg(side.leg_id, Some(&side.source));
            }
            m.policy(&exchange.governing_policy);
            m.interpretation(&exchange.interpretation);
        }
        AuthoritativeRecordV1::DisposalBasis(basis) => m.selection(&basis.selection),
        AuthoritativeRecordV1::LotTransfer(moved) => m.selection(&moved.selection),
        AuthoritativeRecordV1::Reinvestment(link) => {
            m.define("ReinvestedAdoption", link.adoption, 0, false);
            m.define("ReinvestedTrade", link.trade, 0, false);
        }
        AuthoritativeRecordV1::CorporateAction(action) => {
            // An unsupported action states neither list.
            if let CorporateActionTermsV1::Split(split) = &action.terms {
                for paid in &split.cash_in_lieu {
                    m.adopted_leg(paid.cash.leg_id, Some(&paid.cash.source));
                }
            }
            m.interpretation(&action.interpretation);
        }
        AuthoritativeRecordV1::ManualObservation(observation) => {
            m.revision(
                ManualObservationV1::KIND,
                observation.id,
                &observation.revision,
            )?;
            m.many(
                &[ImportReceiptV1::KIND, ObservationVersionV1::KIND],
                &observation.evidence,
            );
        }
        AuthoritativeRecordV1::LoanPayment(payment) => {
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
            // One correction retires each action, so a chain never forks.
            m.define(
                "SplitCorrectionSuccessor",
                correction.retired_action,
                0,
                false,
            );
        }
        AuthoritativeRecordV1::Organization(o) => {
            m.revision(OrganizationRecordV1::KIND, o.id, &o.revision)?;
        }
        AuthoritativeRecordV1::OrganizationAssignment(a) => {
            m.revision(OrganizationAssignmentV1::KIND, a.id, &a.revision)?;
        }
        AuthoritativeRecordV1::RuleDefinition(r) => {
            m.revision(RuleDefinitionV1::KIND, r.id, &r.revision)?;
        }
        AuthoritativeRecordV1::RuleGrant(g) => m.revision(RuleGrantV1::KIND, g.id, &g.revision)?,
        AuthoritativeRecordV1::Commitment(commitment) => {
            m.revision(CommitmentV1::KIND, commitment.id, &commitment.revision)?;
            m.commitment(commitment)?;
        }
        AuthoritativeRecordV1::Scenario(scenario) => {
            m.revision(ScenarioV1::KIND, scenario.id, &scenario.revision)?;
        }
        AuthoritativeRecordV1::ForecastAssumption(assumption) => {
            m.revision(
                ForecastAssumptionV1::KIND,
                assumption.id,
                &assumption.revision,
            )?;
            m.interpretation(&assumption.provenance);
        }
        AuthoritativeRecordV1::OccurrenceMatch(matched) => m.occurrence_match(matched),
        AuthoritativeRecordV1::ForecastRun(run) => {
            let request = &run.request;
            for version in &request.commitment_versions {
                m.reference(
                    &["CommitmentVersion"],
                    version.identity,
                    Some(version.version),
                );
            }
            for version in &request.assumption_versions {
                m.reference(
                    &["ForecastAssumptionVersion"],
                    version.identity,
                    Some(version.version),
                );
            }
            let expanded = &run.expanded_inputs;
            for commitment in &expanded.commitments {
                m.reference(
                    &[CommitmentV1::KIND],
                    commitment.id,
                    Some(commitment.revision.version),
                );
                m.commitment(commitment)?;
            }
            for occurrence in &expanded.occurrences {
                m.planned_legs(&occurrence.legs, occurrence.key.commitment_id);
            }
            for assumption in &expanded.assumptions {
                m.reference(
                    &[ForecastAssumptionV1::KIND],
                    assumption.id,
                    Some(assumption.revision.version),
                );
                m.interpretation(&assumption.provenance);
            }
            for position in &expanded.starting_positions {
                for matched in &position.inclusion_map {
                    m.occurrence_match(matched);
                }
            }
            for matched in &expanded.matches {
                m.occurrence_match(matched);
            }
            for output in &run.outputs {
                for matched in &output.inclusion_maps {
                    m.occurrence_match(matched);
                }
            }
            for data in &expanded.calendar_data {
                m.content(&data.timezone_data)?;
            }
        }
        // A definition's commit carries the household zone's TZif bytes.
        AuthoritativeRecordV1::Dataset(dataset) => {
            m.content(&dataset.household_calendar.timezone_data)?;
        }
        // The walk finds every reference these kinds hold.
        AuthoritativeRecordV1::FinancialEvent(_)
        | AuthoritativeRecordV1::DatasetPolicyRevision(_)
        | AuthoritativeRecordV1::AccountAlias(_)
        | AuthoritativeRecordV1::AccountingSegment(_)
        | AuthoritativeRecordV1::Position(_)
        | AuthoritativeRecordV1::FxRates(_)
        | AuthoritativeRecordV1::HoldingsSnapshot(_)
        | AuthoritativeRecordV1::ReconciliationDisposition(_)
        | AuthoritativeRecordV1::OrganizationProposal(_)
        | AuthoritativeRecordV1::AgentAccess(_)
        | AuthoritativeRecordV1::Review(_) => {}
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
        errors::ErrorClass,
        fx::{FxExchangeV1, FxRatesV1},
        ids::EventId,
        investments::{DisposalBasisV1, DisposalV1, HoldingsSnapshotV1},
        ledger::RecognitionCorrectionRevisionV1,
        loans::LoanPaymentRecordV1,
        policy::DatasetPolicyRevisionV1,
        recognition::PendingExpiryV1,
        records::ReviewRecordV1,
    };

    #[test]
    fn each_record_id_is_a_reference_once_but_not_the_own_id() {
        let id = |n: u32| format!("00000000-0000-0000-0000-{n:012}");
        let interpretation = serde_json::json!({"kind": "Interpretation", "authority": "Owner", "evidence": [id(9300)], "reason": "synthetic"});
        let expiry: PendingExpiryV1 = serde_json::from_value(serde_json::json!({
            "id": id(9500),
            "pending_adoption": id(9400),
            "interpretation": interpretation,
            "governing_policy": {"identity": id(700), "version": 2}
        }))
        .unwrap();
        let references = |record| {
            let mut references: Vec<_> = describe(&record)
                .unwrap()
                .references
                .into_iter()
                .map(|r| (r.kinds.join("|"), r.id, r.version))
                .collect();
            references.sort();
            references
        };
        // The walk finds the pending adoption and the policy's identity; the
        // expiry adds its role, the policy's version and the kinds evidence
        // may name.
        assert_eq!(
            references(AuthoritativeRecordV1::PendingExpiry(expiry)),
            [
                ("ActivityAdoption".into(), id(9400), None),
                ("DatasetPolicy".into(), id(700), None),
                ("DatasetPolicyVersion".into(), id(700), Some(2)),
                (EVIDENCE.join("|"), id(9300), None),
                ("PendingAdoption".into(), id(9400), None),
            ]
        );
        // A bare record ID may name any addressable kind, and a record that
        // holds it twice refers to it once.
        let review: ReviewRecordV1 = serde_json::from_value(serde_json::json!({
            "id": id(9600), "targets": [id(9300), id(9300)], "disposition": "Unreviewed", "reason": "synthetic"
        }))
        .unwrap();
        assert_eq!(
            references(AuthoritativeRecordV1::Review(review)),
            [(RECORDS.join("|"), id(9300), None)]
        );
    }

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
            "reporting_currency": null
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::DatasetPolicyRevision(revision)).unwrap();
        assert!(m.references.iter().any(
            |r| r.kinds == ["DatasetPolicy"] && r.id == "00000000-0000-0000-0000-000000000700"
        ));
    }

    /// The fixture record of `kind` as revision `version` of the record
    /// `identity` names, under `id`, after `prior`.
    fn revised(
        kind: &str,
        id: u32,
        identity: u32,
        version: u32,
        prior: Option<u32>,
    ) -> AuthoritativeRecordV1 {
        let uuid = |n: u32| serde_json::json!(format!("00000000-0000-0000-0000-{n:012}"));
        let records: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json"))
                .unwrap();
        let mut record = records.into_iter().find(|r| r["kind"] == kind).unwrap();
        record["value"]["id"] = uuid(id);
        record["value"]["revision"] = serde_json::json!({
            "identity": uuid(identity),
            "version": version,
            "prior": prior.map(uuid),
        });
        if kind == AssociationRevisionV1::KIND {
            // An association revision without a leg is refused.
            record["value"]["legs"] = serde_json::json!([uuid(1)]);
        }
        serde_json::from_value(record).unwrap()
    }

    fn defines(m: &Metadata, kind: &str, id: &str, version: i64) -> bool {
        m.definitions
            .iter()
            .any(|d| d.kind == kind && d.id == id && d.version == version)
    }

    #[test]
    fn rule_source_names_its_grant_once_as_a_rule_grant() {
        let id = |n: u32| format!("00000000-0000-0000-0000-{n:012}");
        let assignment: OrganizationAssignmentV1 = serde_json::from_value(serde_json::json!({
            "id": id(9700),
            "revision": {"identity": id(9700), "version": 1, "prior": null},
            "field": "Category",
            "legs": [id(9710)],
            "change": {"kind": "Set", "value": {"action": "Preserve", "value": {"kind": "Definition", "value": id(9720)}}},
            "source": {"kind": "Rule", "value": {"rule": id(9730), "version": 1, "grant": id(9740)}}
        }))
        .unwrap();
        let m = describe(&AuthoritativeRecordV1::OrganizationAssignment(assignment)).unwrap();
        let grants: Vec<_> = m.references.iter().filter(|r| r.id == id(9740)).collect();
        let [grant] = grants.as_slice() else {
            panic!("one reference to the grant, not {}", grants.len())
        };
        assert_eq!(
            (grant.kinds.as_slice(), grant.version),
            ([RuleGrantV1::KIND.to_string()].as_slice(), None)
        );
    }

    #[test]
    fn revisions_form_one_chain_per_identity() {
        let identity = "00000000-0000-0000-0000-000000000950";
        for kind in [
            CommitmentV1::KIND,
            DatasetPolicyV1::KIND,
            UnitCatalogV1::KIND,
            ScenarioV1::KIND,
            ForecastAssumptionV1::KIND,
            OrganizationRecordV1::KIND,
            OrganizationAssignmentV1::KIND,
            RuleDefinitionV1::KIND,
            RuleGrantV1::KIND,
            SecurityV1::KIND,
            AssociationRevisionV1::KIND,
            ObservationVersionV1::KIND,
            ManualObservationV1::KIND,
            AccountCatalogRevisionV1::KIND,
        ] {
            let (versions, links) = (format!("{kind}Version"), format!("{kind}Link"));
            // The first revision is its own identity at version 1.
            let first = describe(&revised(kind, 950, 950, 1, None)).unwrap();
            assert!(defines(&first, &versions, identity, 1), "{kind}");
            let own = scoped(identity, identity);
            assert!(defines(&first, &links, &own, 1), "{kind}");
            assert!(first.references.iter().all(|r| r.kinds != [links.as_str()]));
            // A later revision refers to its prior among the identity's
            // revisions, one version before its own, and to the identity's
            // first revision.
            let later = describe(&revised(kind, 952, 950, 3, Some(951))).unwrap();
            let revision = scoped(identity, "00000000-0000-0000-0000-000000000952");
            assert!(defines(&later, &versions, identity, 3), "{kind}");
            assert!(defines(&later, &links, &revision, 3), "{kind}");
            let prior = scoped(identity, "00000000-0000-0000-0000-000000000951");
            assert!(
                later
                    .references
                    .iter()
                    .any(|r| r.kinds == [links.as_str()] && r.id == prior && r.version == Some(2)),
                "{kind}"
            );
            assert!(
                later
                    .references
                    .iter()
                    .any(|r| r.kinds == [kind] && r.id == identity),
                "{kind}"
            );
            for (id, identity, version, prior) in [
                // A first revision that is not its identity, or not version 1.
                (951, 950, 1, None),
                (950, 950, 2, None),
                (950, 950, 0, None),
                // A first revision with a prior.
                (950, 950, 1, Some(949)),
                // A later revision without a prior, at version 1, that names
                // itself, or that is its identity.
                (951, 950, 2, None),
                (951, 950, 1, Some(950)),
                (951, 950, 2, Some(951)),
                (950, 950, 2, Some(949)),
            ] {
                let error = describe(&revised(kind, id, identity, version, prior))
                    .err()
                    .unwrap();
                assert_eq!(
                    (error.class, error.field.as_ref().map(|f| f.as_str())),
                    (ErrorClass::InvalidReference, None),
                    "{kind} {id} {identity} {version} {prior:?}"
                );
            }
        }
    }

    #[test]
    fn a_recognition_names_one_revision_of_a_date_policy_chain() {
        let id = |n: u32| format!("00000000-0000-0000-0000-{n:012}");
        let policy: DateConversionPolicyV1 = serde_json::from_value(serde_json::json!({
            "id": id(961),
            "revision": {"identity": id(960), "version": 2, "prior": id(960)},
            "conversion": {"kind": "CivilOnly"},
            "bookkeeping": "Explicit"
        }))
        .unwrap();
        // A later revision defines its version and refers to its prior.
        let m = describe(&AuthoritativeRecordV1::DateConversionPolicy(policy)).unwrap();
        assert!(m.definitions.iter().any(|d| {
            d.kind == "DateConversionPolicyVersion" && d.id == id(960) && d.version == 2
        }));
        assert!(m.references.iter().any(|r| {
            r.kinds == ["DateConversionPolicyLink"]
                && r.id == scoped(id(960), id(960))
                && r.version == Some(1)
        }));
        // A recognition refers to the revision by identity and version.
        let records: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json"))
                .unwrap();
        let mut recognition = records
            .into_iter()
            .find(|r| r["kind"] == "Recognition")
            .unwrap();
        recognition["value"]["date_policy"] =
            serde_json::json!({"identity": id(960), "version": 2});
        let m = describe(&serde_json::from_value(recognition).unwrap()).unwrap();
        assert!(m.references.iter().any(|r| {
            r.kinds == ["DateConversionPolicyVersion"] && r.id == id(960) && r.version == Some(2)
        }));
    }

    #[test]
    fn a_component_has_one_catalog_chain() {
        let component = "00000000-0000-0000-0000-000000000001";
        let kind = AccountCatalogRevisionV1::KIND;
        let first = describe(&revised(kind, 950, 950, 1, None)).unwrap();
        assert!(defines(&first, "CatalogComponent", component, 0));
        let later = describe(&revised(kind, 951, 950, 2, Some(950))).unwrap();
        assert!(
            later
                .definitions
                .iter()
                .all(|d| d.kind != "CatalogComponent")
        );
        let prior = scoped(component, "00000000-0000-0000-0000-000000000950");
        assert!(
            later
                .references
                .iter()
                .any(|r| r.kinds == ["CatalogComponentRevision"] && r.id == prior)
        );
    }

    #[test]
    fn manual_observation_references_component_and_evidence() {
        let mut observation: serde_json::Value =
            serde_json::to_value(revised(ManualObservationV1::KIND, 902, 902, 1, None)).unwrap();
        observation["value"]["component"] = "00000000-0000-0000-0000-000000000811".into();
        observation["value"]["evidence"] =
            serde_json::json!(["00000000-0000-0000-0000-000000000880"]);
        let m = describe(&serde_json::from_value(observation).unwrap()).unwrap();
        let refers = |kinds: &[&str], id: &str| {
            m.references
                .iter()
                .any(|r| r.kinds == kinds && r.id.ends_with(id))
        };
        assert!(refers(&["AccountComponent"], "811"));
        assert!(refers(&["ImportReceipt", "ObservationVersion"], "880"));
        assert!(refers(&["Unit"], "001"));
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
        let usd = |amount: &str| serde_json::json!({"coefficient": amount, "scale": 2, "unit_id": "00000000-0000-0000-0000-000000000001"});
        let principal = match principal {
            serde_json::Value::Null => principal,
            source_n => serde_json::json!({
                "leg_id": "00000000-0000-0000-0000-000000000922",
                "source": if source_n == 0 { serde_json::Value::Null } else { source(940) }
            }),
        };
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000920",
            "loan": "00000000-0000-0000-0000-000000000811",
            "event_id": "00000000-0000-0000-0000-000000000921",
            "cash": {"leg_id": "00000000-0000-0000-0000-000000000923", "source": source(930)},
            "principal_leg": principal,
            "portions": {
                "principal": {"state": "Known", "value": usd("70000")},
                "interest": {"account": "00000000-0000-0000-0000-000000000850", "amount": {"state": "Known", "value": usd("25000")}},
                "fees": [{"account": "00000000-0000-0000-0000-000000000860", "amount": usd("5000")}]
            },
            "unresolved": null,
            "recognition": "00000000-0000-0000-0000-000000000924",
            "interpretation": {"kind": "Interpretation", "authority": "Owner", "evidence": ["00000000-0000-0000-0000-000000000930"], "reason": "synthetic"},
            "governing_policy": {"identity": "00000000-0000-0000-0000-000000000700", "version": 1}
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
        for account in ["850", "860"] {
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
            let exchange: FxExchangeV1 = serde_json::from_value(serde_json::json!({
                "id": id(7300),
                "event_id": id(7301),
                "source": side(7302, 7100),
                "destination": side(7303, 7200),
                "fees": {"source": null, "destination": {"amount": eur("1", 0), "account": id(7070)}},
                "posted": eur("91", 0),
                "status": status,
                "recognition": id(7304),
                "interpretation": {"kind": "Interpretation", "authority": "Owner", "evidence": [id(7100)], "reason": "synthetic"},
                "governing_policy": {"identity": id(104), "version": 1}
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
        }
    }

    #[test]
    fn fx_rates_reference_their_receipt_observations_and_units() {
        let day = serde_json::json!({"kind": "Date", "civil": "2026-11-10", "original_text": "2026-11-10"});
        let usd = "00000000-0000-0000-0000-000000000001";
        let eur = "00000000-0000-0000-0000-000000007000";
        let rates: FxRatesV1 = serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000008090",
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
