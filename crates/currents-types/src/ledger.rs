//! Units, accounts, financial events and legs, recognitions and their corrections.
use crate::schema::Schema;
use crate::{
    amount::Amount,
    choices, dto,
    errors::EngineError,
    evidence::{CoverageV1, EvidenceAllocationV1, SourceAliasV1},
    ids::{
        AccountAliasId, AccountId, AdoptionId, ComponentId, CorrectionRevisionId, DisposalBasisId,
        EventId, LegId, LineageId, LoanPaymentId, LotTransferId, PostingId, RecognitionId,
        RecordId, ReemissionId, SegmentId, TradeId, UnitCatalogId, UnitId,
    },
    organization::OrganizationRemapV1,
    policy::{DatePolicyReferenceV1, OwnershipV1, PolicyReferenceV1},
    tagged,
    time::{DateScope, SourceValue, TemporalValue},
};
choices!(UnitKind {
    Currency,
    Security,
    Analytical
});
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitDefinition {
    pub id: UnitId,
    pub exponent: u8,
    pub native_code: String,
    pub kind: UnitKind,
}
dto!(UnitWire {
    id: UnitId,
    exponent: u8,
    native_code: String,
    kind: UnitKind
});
impl UnitDefinition {
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.exponent > 18
            || self.native_code.is_empty()
            || self.native_code.len() > 16
            || !self
                .native_code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            Err(EngineError::precision())
        } else {
            Ok(())
        }
    }
}
impl serde::Serialize for UnitDefinition {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        UnitWire {
            id: self.id,
            exponent: self.exponent,
            native_code: self.native_code.clone(),
            kind: self.kind,
        }
        .serialize(s)
    }
}
impl<'de> serde::Deserialize<'de> for UnitDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = UnitWire::deserialize(d)?;
        let v = Self {
            id: w.id,
            exponent: w.exponent,
            native_code: w.native_code,
            kind: w.kind,
        };
        v.validate().map_err(serde::de::Error::custom)?;
        Ok(v)
    }
}
impl Schema for UnitDefinition {
    fn schema() -> serde_json::Value {
        let mut s = UnitWire::schema();
        s["properties"]["exponent"]["maximum"] = serde_json::json!(18);
        s["properties"]["native_code"] =
            serde_json::json!({"type":"string","pattern":"^[A-Z0-9]{1,16}$"});
        s
    }
}
choices!(AccountClass {
    Asset,
    Liability,
    Income,
    Expense,
    Equity
});
choices!(NormalSign { Debit, Credit });
choices!(Lifecycle {
    Open,
    Closed,
    Unknown
});
choices!(RecognitionKind {
    Activity,
    Opening,
    Reversal,
    Replacement,
    Quantity
});
choices!(AuthorityKind {
    Owner,
    StandingRule,
    Source
});
choices!(DecisionKind {
    Interpretation,
    Recognition,
    Correction,
    Organization,
    Review,
    Reconciliation,
    Planning,
    Catalog,
    Policy
});
dto!(UnitCatalogV1 { id:UnitCatalogId, version:u32, units:Vec<UnitDefinition> });
dto!(AccountComponentV1 { id:ComponentId, account_id:AccountId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, ownership:OwnershipV1, coverage:Vec<CoverageV1>, opening_boundary:SourceValue<TemporalValue>, overlapping_components:Vec<ComponentId>, lifecycle:Lifecycle, display_name:String });
dto!(AccountAliasV1 {
    id: AccountAliasId,
    account_id: AccountId,
    alias: SourceAliasV1
});
dto!(InterpretationV1 { kind:DecisionKind, authority:AuthorityKind, evidence:Vec<RecordId>, reason:String });
dto!(FinancialEventV1 { id:EventId, legs:Vec<LegId>, interpretation:SourceValue<InterpretationV1> });
dto!(FinancialLegV1 { id:LegId, event_id:EventId, account_id:AccountId, movement:Amount, allocations:Vec<EvidenceAllocationV1>, effective:TemporalValue, posting:TemporalValue, unresolved_residual:SourceValue<Amount>, interpretation:SourceValue<InterpretationV1> });
dto!(PostingV1 {
    id: PostingId,
    account_id: AccountId,
    amount: Amount,
    effective: TemporalValue,
    posting: TemporalValue
});
dto!(RecognitionV1 { id:RecognitionId, lineage:LineageId, postings:Vec<PostingV1>, kind:RecognitionKind, evidence_allocations:Vec<EvidenceAllocationV1>, leg_ids:Vec<LegId>, scope:DateScope, bookkeeping_date:TemporalValue, date_policy:DatePolicyReferenceV1 });
dto!(RecognitionCorrectionRevisionV1 {
    id: CorrectionRevisionId,
    schema_version: u32,
    prior_recognition: RecognitionId,
    replacement_recognition: RecognitionId,
    reason: String,
    remap_disposition: RecognitionCorrectionRemapV1
});
/// What a correction does to its recognition's legs and interpretation. A
/// version-1 revision keeps the legs and interpretation and changes
/// identities only; a version-2 revision keeps the legs and records a new
/// interpretation. A version-3 revision retires the adoption or loan payment
/// that owns the legs and names the fresh one of the same kind that replaces
/// them for the same source facts. A version-4 revision retires a trade,
/// names the fresh trade of the same position and side that replaces it, and
/// lists each disposal basis the correction reverses, in disposal order, and
/// each lot transfer, by departure.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RecognitionCorrectionRemapV1 {
    UnchangedStableLegs,
    ReinterpretedStableLegs(StableLegsReinterpretationV1),
    ReplacedLegs(ReplacedLegsV1),
    ReplacedTrade {
        retired_trade: TradeId,
        replacement_trade: TradeId,
        retired_disposal_bases: Vec<DisposalBasisId>,
        retired_lot_transfers: Vec<LotTransferId>,
    },
}
// The adoption a leg correction retires and the fresh one that replaces it.
dto!(ReplacedAdoptionV1 {
    retired: AdoptionId,
    replacement: AdoptionId
});
// The loan payment a resolution retires and the fresh one that replaces it.
dto!(ReplacedLoanPaymentV1 {
    retired: LoanPaymentId,
    replacement: LoanPaymentId
});
// What owns the legs a version-3 correction replaces: activity adoptions or
// loan payments, never one of each.
tagged!(ReplacedLegsV1 { Adoption(ReplacedAdoptionV1), LoanPayment(ReplacedLoanPaymentV1) });
impl RecognitionCorrectionRemapV1 {
    /// The revision schema version this disposition requires.
    pub fn schema_version(&self) -> u32 {
        match self {
            Self::UnchangedStableLegs => 1,
            Self::ReinterpretedStableLegs(_) => 2,
            Self::ReplacedLegs(_) => 3,
            Self::ReplacedTrade { .. } => 4,
        }
    }
}
impl Schema for RecognitionCorrectionRemapV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf": [
            {"const": "UnchangedStableLegs"},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReinterpretedStableLegs"],
                "properties": {
                    "ReinterpretedStableLegs": StableLegsReinterpretationV1::schema()
                }
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReplacedLegs"],
                "properties": {
                    "ReplacedLegs": ReplacedLegsV1::schema()
                }
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReplacedTrade"],
                "properties": {
                    "ReplacedTrade": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": [
                            "retired_trade",
                            "replacement_trade",
                            "retired_disposal_bases",
                            "retired_lot_transfers"
                        ],
                        "properties": {
                            "retired_trade": TradeId::schema(),
                            "replacement_trade": TradeId::schema(),
                            "retired_disposal_bases": Vec::<DisposalBasisId>::schema(),
                            "retired_lot_transfers": Vec::<LotTransferId>::schema()
                        }
                    }
                }
            }
        ]})
    }
}
// The new interpretation of a recognition whose legs stay: the exact
// governing policy, the unresolved-equity account it names, if any, and every
// account whose balance the correction moves on some date.
dto!(StableLegsReinterpretationV1 {
    governing_policy: PolicyReferenceV1,
    unresolved_account: Option<AccountId>,
    changed_accounts: Vec<AccountId>
});
// One transfer recognition that a segment replacement reversed and issued
// again with fresh recognition and posting IDs and unchanged economics.
dto!(SegmentReemissionV1 {
    id: ReemissionId,
    schema_version: u32,
    segment: SegmentId,
    original: RecognitionId,
    replacement: RecognitionId
});
dto!(AccountingSegmentV1 { id:SegmentId, component:ComponentId, prior_segment:Option<SegmentId>, opening:RecognitionId, included_activity:Vec<RecognitionId>, replacement_closure:Vec<RecognitionId>, approved_accounts:Vec<AccountId>, residual_disposition:SourceValue<String> });
// `remapping` holds the owner's answer for each current organization record
// and assignment on a leg the correction retires.
dto!(CorrectionV1 { active_recognition:RecognitionId, replacement:Vec<RecognitionV1>, remapping:Vec<OrganizationRemapV1>, reason:String });
