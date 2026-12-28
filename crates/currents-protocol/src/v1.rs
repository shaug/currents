//! Stable command bodies never contain live authorization or accepted identities/times.
use currents_types::{
    associations::AssociationRequestV1,
    dto,
    errors::{EngineError, ErrorClass, Health},
    fx::FxRequestV1,
    ids::{
        AccountId, ClientId, CommandId, CommitSeq, ComponentId, Count, DatasetId, Digest, GrantId,
        InstanceId, LegId, PositionId, RecordId, SessionId, UnitId,
    },
    investments::{
        AccountValuationV1, AllocationV1, CorporateActionRequestV1, DisposalBasisRequestV1,
        LotTransferRequestV1, LotV1, PositionV1, ReinvestmentRequestV1, ReportedValueV1,
        SecurityDeclarationV1, SecurityV1, SplitCorrectionRequestV1, TradeRequestV1, UnrealizedV1,
    },
    ledger::{CorrectionRequestV1, DecisionKind},
    loans::LoanPaymentV1,
    manual::ManualPositionV1,
    organization::{
        OrganizationChangeV1, ProposalInputFieldV1, ProposedValueV1, RuleAdoptionRequestV1,
        RuleDefinitionV1, RuleGrantV1, RulesListingV1, RulesPageV1,
    },
    planning::{
        CivilDateV1, CommitmentV1, ForecastAssumptionV1, ForecastComparisonRequestV1,
        ForecastComparisonV1, ForecastRequestV1, ForecastRunV1, OccurrenceMatchV1,
        PlanningListingV1, PlanningPageV1, RecurrenceProposalV1, ScenarioV1, VariableAssumptionV1,
    },
    policy::{DatasetV1, DeclareCurrencyV1, DefineDatasetV1, SetAgentAccessV1, SetDatasetPolicyV1},
    queries::{
        AccountScope, DirectoryRequestV1, DirectoryV1, ExplanationV1, HistoryFilterV1,
        HistoryResponseV1, PositionResponseV1, ReportRequestV1, ReportResponseV1, ReviewFilterV1,
        ReviewResponseV1, UnadoptedPageV1,
    },
    recognition::{ActivityRequestV1, CatalogPageV1, CatalogRequestV1, PendingExpiryV1},
    reconciliation::{
        ClaimQueryV1, ClaimReadV1, ClaimsPageV1, ClaimsQueryV1, ConfirmReconciliationV1,
        DisputeReconciliationV1, ReconciliationRequestV1,
    },
    requests::{AdoptInterpretationV1, ImportFormatsV1, PublishImportV1, ReviewDispositionV1},
    results::{CommandResultV1, EffectsV1},
    schema::Schema,
    segments::SegmentReplacementV1,
    tagged,
    time::ReadBasis,
    walk::{Walk, Walker},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolVersion;
impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u32(1)
    }
}
impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if u32::deserialize(d)? != 1 {
            return Err(serde::de::Error::custom("unsupported protocol version"));
        }
        Ok(Self)
    }
}
impl Schema for ProtocolVersion {
    fn schema() -> serde_json::Value {
        serde_json::json!({"const":1})
    }
}
impl Walk for ProtocolVersion {
    fn walk(&self, _: &mut dyn Walker) {}
}
tagged!(OperationV1 {
 SetDatasetPolicy(SetDatasetPolicyV1), PublishImport(PublishImportV1), AdoptInterpretation(AdoptInterpretationV1), SetReviewDisposition(ReviewDispositionV1), EvaluateReconciliation(ReconciliationRequestV1), ConfirmReconciliation(ConfirmReconciliationV1), DisputeReconciliation(DisputeReconciliationV1), SetCommitment(CommitmentV1), SetScenario(ScenarioV1), SetForecastAssumption(ForecastAssumptionV1), SetOccurrenceMatch(OccurrenceMatchV1), SaveForecast(ForecastRunV1), SetAccountCatalog(CatalogRequestV1), AdoptActivity(ActivityRequestV1), ExpirePending(PendingExpiryV1), AssociateLegs(AssociationRequestV1), RecordManualPosition(ManualPositionV1), RecordLoanPayment(LoanPaymentV1), RecordFxExchange(FxRequestV1), DeclareSecurity(SecurityDeclarationV1), DeclarePosition(PositionV1), RecordTrade(TradeRequestV1), AdoptDisposalBasis(DisposalBasisRequestV1), TransferLots(LotTransferRequestV1), RecordCorporateAction(CorporateActionRequestV1), CorrectSplit(SplitCorrectionRequestV1), SetOrganization(OrganizationChangeV1), SetRule(RuleDefinitionV1), SetRuleGrant(RuleGrantV1), AdoptRuleValues(RuleAdoptionRequestV1), CorrectRecognition(CorrectionRequestV1), ReplaceAccountingSegment(SegmentReplacementV1), RecordReinvestment(Box<ReinvestmentRequestV1>), ReviseSecurity(SecurityV1), ProposeOrganization(ProposeOrganizationV1), SetAgentAccess(SetAgentAccessV1), DefineDataset(DefineDatasetV1), DeclareCurrency(DeclareCurrencyV1)
});
// An agent's organization proposal for `legs`: the source fields and rule
// context it read, and the result it states for them. The planner gives this
// result to `OrganizationEngine::propose` as the producer's.
dto!(ProposeOrganizationV1 { legs:Vec<LegId>, inputs:Vec<ProposalInputFieldV1>, context:Vec<RecordId>, model:String, model_version:String, outputs:Vec<ProposalOutputV1>, confidence:u32, note:String });
// What a proposal's producer may claim: a value, or a grant, which the engine
// refuses.
tagged!(ProposalOutputV1 {
    Value(ProposedValueV1),
    Grant(GrantId)
});
dto!(CommandBodyV1 {
    protocol_version: ProtocolVersion,
    dataset_id: DatasetId,
    command_id: CommandId,
    expected_head: CommitSeq,
    operation: OperationV1
});
/// Intentionally neither Serialize nor Debug: bearer bytes cannot enter a history DTO.
/// ```compile_fail,E0277
/// fn cannot_record(auth: currents_protocol::AuthorizationEnvelope) {
///     let _ = currents_protocol::canonical_bytes(&auth);
/// }
/// ```
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationEnvelope {
    pub session: SessionId,
    pub capability: String,
    #[serde(deserialize_with = "currents_types::schema::required")]
    pub approval: Option<String>,
}
/// One client request. Like [`AuthorizationEnvelope`], it has no Serialize
/// or Debug; [`encode_request`] writes it for transport.
#[derive(Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum RequestV1 {
    Preview(CommandBodyV1),
    Submit {
        body: CommandBodyV1,
        authorization: AuthorizationEnvelope,
    },
    Query(QueryV1),
    GetCommandResult {
        dataset_id: DatasetId,
        command_id: CommandId,
        digest: Digest,
    },
    Cancel {
        dataset_id: DatasetId,
        command_id: CommandId,
        digest: Digest,
    },
    StageEvidence(EvidenceChunkV1),
    Directory(DirectoryRequestV1),
}
/// The canonical bytes of `request`, which a client sends to the service.
pub fn encode_request(request: &RequestV1) -> Result<Vec<u8>, EngineError> {
    crate::canonical_bytes(&WireRequest::from(request))
}
// The serializable form of `RequestV1`, private so that only
// `encode_request` writes a request and no history DTO can hold one.
#[derive(Serialize)]
#[serde(tag = "kind", content = "value")]
enum WireRequest<'a> {
    Preview(&'a CommandBodyV1),
    Submit {
        body: &'a CommandBodyV1,
        authorization: WireAuthorization<'a>,
    },
    Query(&'a QueryV1),
    GetCommandResult {
        dataset_id: DatasetId,
        command_id: CommandId,
        digest: Digest,
    },
    Cancel {
        dataset_id: DatasetId,
        command_id: CommandId,
        digest: Digest,
    },
    StageEvidence(&'a EvidenceChunkV1),
    Directory(&'a DirectoryRequestV1),
}
#[derive(Serialize)]
struct WireAuthorization<'a> {
    session: SessionId,
    capability: &'a str,
    approval: Option<&'a str>,
}
impl<'a> From<&'a RequestV1> for WireRequest<'a> {
    fn from(request: &'a RequestV1) -> Self {
        match request {
            RequestV1::Preview(body) => Self::Preview(body),
            RequestV1::Submit {
                body,
                authorization,
            } => Self::Submit {
                body,
                authorization: WireAuthorization {
                    session: authorization.session,
                    capability: &authorization.capability,
                    approval: authorization.approval.as_deref(),
                },
            },
            RequestV1::Query(query) => Self::Query(query),
            RequestV1::GetCommandResult {
                dataset_id,
                command_id,
                digest,
            } => Self::GetCommandResult {
                dataset_id: *dataset_id,
                command_id: *command_id,
                digest: *digest,
            },
            RequestV1::Cancel {
                dataset_id,
                command_id,
                digest,
            } => Self::Cancel {
                dataset_id: *dataset_id,
                command_id: *command_id,
                digest: *digest,
            },
            RequestV1::StageEvidence(chunk) => Self::StageEvidence(chunk),
            RequestV1::Directory(request) => Self::Directory(request),
        }
    }
}
// Each query kind's payload holds the basis it reads at and the scope or
// filter its owner defines.
dto!(PositionQueryV1 {
    basis: ReadBasis,
    scope: AccountScope
});
dto!(HistoryQueryV1 {
    basis: ReadBasis,
    filter: HistoryFilterV1
});
dto!(ExplainQueryV1 {
    basis: ReadBasis,
    component: ComponentId
});
dto!(ReviewQueryV1 {
    basis: ReadBasis,
    filter: ReviewFilterV1
});
dto!(ReportQueryV1 {
    basis: ReadBasis,
    request: ReportRequestV1
});
dto!(SuggestionQueryV1 {
    basis: ReadBasis,
    account: AccountId
});
// The investment reads hold their engine's arguments under its names (C11).
dto!(ValuationQueryV1 {
    basis: ReadBasis,
    accounts: Vec<AccountId>,
    currency: UnitId,
    on: CivilDateV1
});
dto!(AccountHistoryQueryV1 {
    basis: ReadBasis,
    accounts: Vec<AccountId>
});
dto!(PositionHistoryQueryV1 {
    basis: ReadBasis,
    position: PositionId
});
dto!(LotsQueryV1 {
    basis: ReadBasis,
    position: PositionId,
    on: CivilDateV1
});
dto!(UnrealizedQueryV1 {
    basis: ReadBasis,
    position: PositionId,
    currency: UnitId,
    on: CivilDateV1
});
// The imported rows that no record cites yet, one page at a time (C09).
// `page_cursor` is the `next_cursor` of the page before.
dto!(UnadoptedQueryV1 {
    basis: ReadBasis,
    page_cursor: Option<String>
});
// The dataset's setup at the basis: its timezone, reporting currency and
// unit catalog, and the latest version of its two policies.
dto!(DatasetQueryV1 { basis: ReadBasis });
// The current revision of each commitment, forecast assumption or scenario,
// or each saved forecast run, as `listing` names, one page at a time (C09).
// `page_cursor` is the `next_cursor` of the page before.
dto!(PlanningQueryV1 {
    basis: ReadBasis,
    listing: PlanningListingV1,
    page_cursor: Option<String>
});
// The staged import formats a client can name in a `PublishImport`.
dto!(ImportFormatsQueryV1 { basis: ReadBasis });
// The current catalog entry of each account component, one page at a time
// (C09). `page_cursor` is the `next_cursor` of the page before.
dto!(CatalogQueryV1 { basis:ReadBasis, page_cursor:Option<String> });
// The current revision of each organization rule or each rule grant, as
// `listing` names, one page at a time (C09). `page_cursor` is the
// `next_cursor` of the page before.
dto!(RulesQueryV1 {
    basis: ReadBasis,
    listing: RulesListingV1,
    page_cursor: Option<String>
});
tagged!(QueryV1 { QueryPosition(PositionQueryV1), QueryHistory(HistoryQueryV1), Explain(ExplainQueryV1), QueryReview(ReviewQueryV1), RunForecast(ForecastRequestV1), CompareForecast(ForecastComparisonRequestV1), QueryClaim(ClaimQueryV1), QueryReport(ReportQueryV1), QuerySuggestions(SuggestionQueryV1), QueryValuation(ValuationQueryV1), QueryAllocation(ValuationQueryV1), QueryAccountHistory(AccountHistoryQueryV1), QueryPositionHistory(PositionHistoryQueryV1), QueryLots(LotsQueryV1), QueryUnrealized(UnrealizedQueryV1), QueryUnadopted(UnadoptedQueryV1), QueryDataset(DatasetQueryV1), QueryPlanning(PlanningQueryV1), QueryImportFormats(ImportFormatsQueryV1), QueryCatalog(CatalogQueryV1), QueryClaims(ClaimsQueryV1), QueryRules(RulesQueryV1) });
impl QueryV1 {
    /// The basis the query reads at.
    pub fn basis(&self) -> &ReadBasis {
        match self {
            Self::QueryPosition(query) => &query.basis,
            Self::QueryHistory(query) => &query.basis,
            Self::Explain(query) => &query.basis,
            Self::QueryReview(query) => &query.basis,
            Self::RunForecast(request) => &request.basis,
            Self::CompareForecast(query) => &query.basis,
            Self::QueryClaim(query) => &query.basis,
            Self::QueryReport(query) => &query.basis,
            Self::QuerySuggestions(query) => &query.basis,
            Self::QueryValuation(query) | Self::QueryAllocation(query) => &query.basis,
            Self::QueryAccountHistory(query) => &query.basis,
            Self::QueryPositionHistory(query) => &query.basis,
            Self::QueryLots(query) => &query.basis,
            Self::QueryUnrealized(query) => &query.basis,
            Self::QueryUnadopted(query) => &query.basis,
            Self::QueryDataset(query) => &query.basis,
            Self::QueryPlanning(query) => &query.basis,
            Self::QueryImportFormats(query) => &query.basis,
            Self::QueryCatalog(query) => &query.basis,
            Self::QueryClaims(query) => &query.basis,
            Self::QueryRules(query) => &query.basis,
        }
    }
}
dto!(ApprovalScopeV1 { accounts:Vec<AccountId>, operation:DecisionKind });
// `skipped` lists the legs a `Preserve` set or a rule version leaves alone,
// `party_changes` the legs whose resolved party an organization change
// alters, and `conflicts` the legs where a rule version meets another value
// of equal priority. Each list holds the first `PREVIEW_SAMPLE_LEGS` of its
// legs in leg ID order, and the count beside it holds the total. Each list
// is empty and each count zero for every other command. The closure digest
// binds every leg.
dto!(PreviewV1 { digest:Digest, expected_head:CommitSeq, effects:EffectsV1, warnings:Vec<ErrorClass>, approval_scope:ApprovalScopeV1, skipped:Vec<LegId>, skipped_count:Count, party_changes:Vec<LegId>, party_changes_count:Count, conflicts:Vec<LegId>, conflicts_count:Count, closure_digest:Digest });
/// The most legs each of a preview's leg lists shows.
pub const PREVIEW_SAMPLE_LEGS: usize = 1000;
// One account's recurrence proposals and its variable-rate estimate for
// each known category, which the query stores nowhere.
dto!(SuggestionsV1 { recurrence:Vec<RecurrenceProposalV1>, variable_rates:Vec<VariableAssumptionV1> });
tagged!(QueryOutputV1 { Position(PositionResponseV1), History(HistoryResponseV1), Explanation(ExplanationV1), Review(ReviewResponseV1), Forecast(ForecastRunV1), ForecastComparison(ForecastComparisonV1), Claim(ClaimReadV1), Report(ReportResponseV1), Suggestions(SuggestionsV1), Valuation(AccountValuationV1), Allocation(AllocationV1), ReportedValues(Vec<ReportedValueV1>), Lots(Vec<LotV1>), Unrealized(UnrealizedV1), Unadopted(UnadoptedPageV1), Dataset(DatasetV1), Planning(PlanningPageV1), ImportFormats(ImportFormatsV1), Catalog(CatalogPageV1), Claims(ClaimsPageV1), Rules(RulesPageV1) });
dto!(QueryResponseV1 { processed_head:CommitSeq, basis:ReadBasis, health:Vec<Health>, output:QueryOutputV1 });
// The answer to one `RequestV1`: `Preview` answers a preview, `Result` a
// submit, result lookup or cancel, `Query` a query, `Staged` an evidence
// chunk and `Directory` a directory request. `Error` answers any request the
// owner refused.
tagged!(ResponseV1 { Preview(PreviewV1), Result(CommandResultV1), Query(QueryResponseV1), Staged(StagedEvidenceV1), Error(EngineError), Directory(DirectoryV1) });
/// The most evidence bytes one chunk carries. Their hexadecimal text, twice
/// as long, leaves room for the rest of a 1 MiB message.
pub const MAX_EVIDENCE_CHUNK_BYTES: usize = 256 * 1024;
const MAX_EVIDENCE_CHUNK_TEXT: usize = 2 * MAX_EVIDENCE_CHUNK_BYTES;
/// One chunk's evidence bytes: at least one and at most
/// [`MAX_EVIDENCE_CHUNK_BYTES`], written as lowercase hexadecimal. Debug
/// shows only the length, so evidence never reaches a log.
#[derive(Clone, PartialEq, Eq)]
pub struct EvidenceBytesV1(Vec<u8>);
impl EvidenceBytesV1 {
    /// `bytes`, or `None` when they are empty or too many for one chunk.
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty() && bytes.len() <= MAX_EVIDENCE_CHUNK_BYTES).then_some(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl std::fmt::Debug for EvidenceBytesV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EvidenceBytesV1({} bytes)", self.0.len())
    }
}
impl Serialize for EvidenceBytesV1 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(
            &self
                .0
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        )
    }
}
impl<'de> Deserialize<'de> for EvidenceBytesV1 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let invalid = || serde::de::Error::custom("invalid evidence bytes");
        let text = String::deserialize(d)?;
        if text.len() > MAX_EVIDENCE_CHUNK_TEXT
            || !text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
            return Err(invalid());
        };
        let bytes = pairs
            .iter()
            .map(|pair| {
                std::str::from_utf8(pair)
                    .ok()
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            })
            .collect::<Option<Vec<u8>>>()
            .ok_or_else(invalid)?;
        Self::new(bytes).ok_or_else(invalid)
    }
}
impl Schema for EvidenceBytesV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","pattern":"^(?:[0-9a-f]{2})+$","maxLength":MAX_EVIDENCE_CHUNK_TEXT})
    }
}
impl Walk for EvidenceBytesV1 {
    fn walk(&self, _: &mut dyn Walker) {}
}
// One chunk of an evidence file a client stages for import: the file's
// SHA-256 digest and length in bytes, and this chunk's byte offset and bytes.
dto!(EvidenceChunkV1 {
    dataset_id: DatasetId,
    file: Digest,
    length: Count,
    offset: Count,
    bytes: EvidenceBytesV1
});
// How many bytes of a staged file the owner holds, counted from its start.
dto!(StagedEvidenceV1 {
    file: Digest,
    received: Count
});
/// A file on the owner's machine that host maintenance reads or writes: an
/// absolute path of at most 4,096 bytes with no NUL byte.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ArchivePathV1(String);
/// Debug output never shows the path.
impl std::fmt::Debug for ArchivePathV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ArchivePathV1(..)")
    }
}
impl ArchivePathV1 {
    const MAX_BYTES: usize = 4096;
    /// `path`, or `None` when it is relative, too long or holds a NUL byte.
    pub fn new(path: String) -> Option<Self> {
        (path.starts_with('/') && path.len() <= Self::MAX_BYTES && !path.contains('\0'))
            .then_some(Self(path))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for ArchivePathV1 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?)
            .ok_or_else(|| serde::de::Error::custom("invalid archive path"))
    }
}
impl Schema for ArchivePathV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","pattern":"^/[^\\u0000]*$","maxLength":Self::MAX_BYTES})
    }
}
impl Walk for ArchivePathV1 {
    fn walk(&self, _: &mut dyn Walker) {}
}
// Host maintenance requests (C13). Only authorized host maintenance accepts
// them. None is a command body, so none enters history.
dto!(ArchiveRequestV1 {
    basis: ReadBasis,
    destination: ArchivePathV1
});
dto!(VerifyRequestV1 {
    archive: ArchivePathV1
});
dto!(RebuildRequestV1 {
    dataset_id: DatasetId
});
dto!(MigrateRequestV1 {
    dataset_id: DatasetId,
    target_version: u32
});
tagged!(MaintenanceRequestV1 { Export(ArchiveRequestV1), Verify(VerifyRequestV1), Rebuild(RebuildRequestV1), Migrate(MigrateRequestV1) });
pub use currents_types::archive::ArchiveKindV1;
// What one export wrote or one verification proved about an archive file:
// the wire form of C13's `ArchiveReport`. `encrypted_bytes` is the file's
// size and `archive_digest` the SHA-256 of its bytes.
dto!(ArchiveReportV1 {
    kind: ArchiveKindV1,
    dataset_id: Option<DatasetId>,
    cutoff: CommitSeq,
    records: Count,
    encrypted_bytes: Count,
    archive_digest: Digest,
    journal_hash: Digest,
    domain_hash: Digest
});
// What one rebuild found: the replay's commit `through`, its posting and
// domain hashes as `journal_hash` and `domain_hash`, the replayed
// projection's snapshot hash, and the snapshot hash of the projection the
// rebuild replaced, or none when the service held no projection at the
// head. The two snapshot hashes differ when the replaced projection did not
// match full replay.
dto!(RebuildReportV1 {
    dataset_id: DatasetId,
    through: CommitSeq,
    journal_hash: Digest,
    domain_hash: Digest,
    state_hash: Digest,
    prior_state_hash: Option<Digest>
});
// The answer to one `MaintenanceRequestV1`, which only the host receives.
// `Archive` answers an export or a verification, `Rebuilt` a rebuild, and
// `Error` any request the owner refused.
tagged!(MaintenanceResponseV1 { Archive(ArchiveReportV1), Rebuilt(RebuildReportV1), Error(EngineError) });
/// Host-supplied context. There is intentionally no Deserialize implementation.
pub struct RequestContext {
    pub authenticated_client: ClientId,
    pub session: SessionId,
    pub grant_id: GrantId,
    pub instance_id: InstanceId,
}
/// Host adapter, not an ambient clock and not a caller timestamp.
pub trait TrustedClock {
    fn now(&self) -> currents_types::time::OffsetDateTime;
}
impl Schema for AuthorizationEnvelope {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["session","capability","approval"],"properties":{"session":SessionId::schema(),"capability":String::schema(),"approval":Option::<String>::schema()}})
    }
}
impl Schema for RequestV1 {
    fn schema() -> serde_json::Value {
        use serde_json::json;
        let variant = |kind: &str, value: serde_json::Value| json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":kind},"value":value}});
        json!({"oneOf":[
            variant("Preview",CommandBodyV1::schema()),
            variant("Submit",json!({"type":"object","additionalProperties":false,"required":["body","authorization"],"properties":{"body":CommandBodyV1::schema(),"authorization":AuthorizationEnvelope::schema()}})),
            variant("Query",QueryV1::schema()),
            variant("GetCommandResult",json!({"type":"object","additionalProperties":false,"required":["dataset_id","command_id","digest"],"properties":{"dataset_id":DatasetId::schema(),"command_id":CommandId::schema(),"digest":Digest::schema()}})),
            variant("Cancel",json!({"type":"object","additionalProperties":false,"required":["dataset_id","command_id","digest"],"properties":{"dataset_id":DatasetId::schema(),"command_id":CommandId::schema(),"digest":Digest::schema()}})),
            variant("StageEvidence",EvidenceChunkV1::schema()),
            variant("Directory",DirectoryRequestV1::schema())
        ]})
    }
}
