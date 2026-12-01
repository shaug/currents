//! Loan payments and their portions (C11).
use crate::{
    amount::Amount,
    dto,
    ids::{AccountId, ComponentId, EventId, LegId, LoanPaymentId, RecognitionId},
    ledger::{FinancialEventV1, InterpretationV1},
    policy::PolicyReferenceV1,
    recognition::{AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1, SourceFacetBindingV1},
    schema::Schema,
};
// The leg that moves a loan by a payment's principal, and the lender's
// movement row it binds when the owner retains one.
dto!(LoanPrincipalLegV1 { leg_id:LegId, source:Option<SourceFacetBindingV1> });
// The part of a loan payment its unknown portions leave unresolved, and the
// `UnresolvedEquity` account it posts to (C11).
dto!(LoanUnresolvedPortionV1 {
    account: AccountId,
    amount: Amount
});
// One adopted loan payment (C11): the loan, the event, the cash leg and its
// row, the principal leg, the portions, what the unknown portions leave
// unresolved, and the recognition that posts them.
dto!(LoanPaymentRecordV1 { id:LoanPaymentId, schema_version:u32, loan:ComponentId, event_id:EventId, cash:AdoptedFacetV1, principal_leg:Option<LoanPrincipalLegV1>, portions:LoanPortionsV1, unresolved:Option<LoanUnresolvedPortionV1>, recognition:RecognitionId, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
/// A principal or interest amount: `Known`, or `Unknown` until the owner
/// resolves it. It serializes as `SourceValue`'s two states of the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", content = "value", deny_unknown_fields)]
pub enum LoanAmountV1 {
    Known(Amount),
    Unknown,
}
impl LoanAmountV1 {
    /// The amount when it is known.
    pub fn known(self) -> Option<Amount> {
        match self {
            Self::Known(amount) => Some(amount),
            Self::Unknown => None,
        }
    }
}
impl Schema for LoanAmountV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["state","value"],"properties":{"state":{"const":"Known"},"value":Amount::schema()}},
            {"type":"object","additionalProperties":false,"required":["state"],"properties":{"state":{"const":"Unknown"}}}
        ]})
    }
}
// A loan payment's interest: the `ExpenseFlow` account it posts to and its
// amount.
dto!(LoanInterestV1 {
    account: AccountId,
    amount: LoanAmountV1
});
// One fee of a loan payment: the `ExpenseFlow` account it posts to and its
// amount, which is always known.
dto!(LoanFeeV1 {
    account: AccountId,
    amount: Amount
});
// What a loan payment pays: the principal, which posts to the loan, the
// interest and each fee.
dto!(LoanPortionsV1 { principal:LoanAmountV1, interest:LoanInterestV1, fees:Vec<LoanFeeV1> });
// An owner's adoption of a loan payment (C11). `cash` binds the paying
// account's movement row. `principal_leg` moves the loan by a principal that
// is not zero, and binds the lender's movement row when the owner retains one
// (ruling G6). `unresolved_account` is the `UnresolvedEquity` account that
// takes the rest of a payment with an unknown portion.
dto!(LoanPaymentV1 { schema_version:u32, id:LoanPaymentId, loan:ComponentId, event:FinancialEventV1, cash:AdoptedLegV1, principal_leg:Option<AdoptedLegV1>, portions:LoanPortionsV1, unresolved_account:Option<AccountId>, terms:RecognitionTermsV1, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
