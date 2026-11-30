//! Loan payments and their portions (C11).
use crate::{
    amount::Amount,
    choices, dto,
    ids::{AccountId, ComponentId, EventId, LegId, LoanPaymentId, RecognitionId},
    ledger::{FinancialEventV1, InterpretationV1},
    policy::PolicyReferenceV1,
    recognition::{AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1, SourceFacetBindingV1},
    time::SourceValue,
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
// row, the principal leg, each portion's class, account and amount, what the
// unknown portions leave unresolved, and the recognition that posts them.
dto!(LoanPaymentRecordV1 { id:LoanPaymentId, schema_version:u32, loan:ComponentId, event_id:EventId, cash:AdoptedFacetV1, principal_leg:Option<LoanPrincipalLegV1>, portions:Vec<LoanPortionV1>, unresolved:Option<LoanUnresolvedPortionV1>, recognition:RecognitionId, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
// What one portion of a loan payment pays.
choices!(LoanPortionClassV1 {
    Principal,
    Interest,
    Fee
});
// One portion of a loan payment: its class, the account it posts to and its
// amount. The principal posts to the loan; interest and each fee post to an
// `ExpenseFlow` account.
dto!(LoanPortionV1 { class:LoanPortionClassV1, account:AccountId, amount:SourceValue<Amount> });
// An owner's adoption of a loan payment whose split is known (C11). `cash`
// binds the paying account's movement row. `principal_leg` moves the loan by
// a principal that is not zero, and binds the lender's movement row when the
// owner retains one (ruling G6). `portions` lists the principal, then the
// interest, then each fee. `unresolved_account` is the `UnresolvedEquity`
// account that takes the rest of a payment with an unknown portion.
dto!(LoanPaymentV1 { schema_version:u32, id:LoanPaymentId, loan:ComponentId, event:FinancialEventV1, cash:AdoptedLegV1, principal_leg:Option<AdoptedLegV1>, portions:Vec<LoanPortionV1>, unresolved_account:Option<AccountId>, terms:RecognitionTermsV1, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
