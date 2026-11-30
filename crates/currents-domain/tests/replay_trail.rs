//! Replay with an audit trail accepts and refuses exactly what replay with
//! full audits does. Each commit here is admitted both ways by
//! `admission::admit`, which panics when the two disagree. The cases are the
//! ones the trail must not clear on its own: a new record that an earlier
//! adoption's audit reads, and an adoption that reuses owned evidence.
use currents_domain::recognition::RecognitionEngine;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan},
    errors::ErrorClass,
    ids::RecordId,
    recognition::ActivityRequestV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::{admit, admitted, planned, unposted};

/// The expense account the fixture's purchases debit.
const EXPENSE: u32 = 30;

/// A replayed state holding one purchase adopted from observation 8000.
fn adopted() -> (DomainState, ActivityRequestV1) {
    let mut state = monetary_state();
    // Native paths the frozen batches can post to.
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let binding = evidence(&mut state, 8000, 9600, None);
    let request = posted(binding, 8050, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    (admitted(&state, &plan), request)
}

#[test]
fn a_second_adoption_is_admitted_both_ways() {
    let (mut state, _) = adopted();
    let binding = evidence(&mut state, 8100, 4000, None);
    let request = posted(binding, 8150, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(next.records().contains_key(&id(8150)));
}

#[test]
fn imported_evidence_is_adopted_in_the_next_commit_both_ways() {
    let (state, _) = adopted();
    // Observation 8100 and its parse product arrive in their own commit.
    let mut scratch = state.clone();
    let binding = evidence(&mut scratch, 8100, 4000, None);
    let imported = [id::<RecordId>(8100), id(8101)].map(|n| scratch.records()[&n].clone());
    let state = admit(&state, &unposted(&state, imported.to_vec())).unwrap();
    let request = posted(binding, 8150, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(next.records().contains_key(&id(8150)));
}

#[test]
fn an_adoption_of_owned_evidence_is_refused_both_ways() {
    let (state, first) = adopted();
    let request = posted(first.legs[0].sources[0].clone(), 8150, EXPENSE);
    // The planner refuses it, so plan it where the purchase is not adopted.
    let mut forged = state.clone();
    forged.records_mut().retain(|_, record| {
        !matches!(
            record,
            AuthoritativeRecordV1::ActivityAdoption(_) | AuthoritativeRecordV1::Recognition(_)
        )
    });
    let plan = RecognitionEngine::adopt(&forged, &request).unwrap();
    assert!(admit(&state, &planned(&state, &plan)).is_err());
}

#[test]
fn a_recognition_in_an_adopted_lineage_is_refused_both_ways() {
    let (state, first) = adopted();
    let mut recognition = recognized(&first);
    recognition.id = id(8300);
    recognition.leg_ids = vec![];
    recognition.evidence_allocations = vec![];
    for (n, posting) in recognition.postings.iter_mut().enumerate() {
        posting.id = id(8301 + u32::try_from(n).unwrap());
    }
    // It posts natively and binds no evidence, so only the audit can refuse it.
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::Recognition(recognition.clone())],
        invalidations: vec![],
        accounting: AccountingIntent::Recognitions(vec![recognition]),
    };
    // Freezing refuses a known lineage, so freeze where it is unknown.
    let mut forged = state.clone();
    forged
        .records_mut()
        .retain(|_, record| !matches!(record, AuthoritativeRecordV1::Recognition(_)));
    let error = admit(&state, &planned(&forged, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn a_reparse_of_adopted_evidence_is_audited_in_full_both_ways() {
    let (state, _) = adopted();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records().get(&id(8001))
    else {
        panic!("the purchase's parse product")
    };
    // The same facet again: every adoption still audits.
    let mut same = product.clone();
    same.id = id(8002);
    let next = admit(
        &state,
        &unposted(
            &state,
            vec![AuthoritativeRecordV1::AddressedParseProduct(same)],
        ),
    )
    .unwrap();
    assert!(next.records().contains_key(&id(8002)));
    // A new facet key for the adopted fact: the purchase's audit fails.
    let mut other = product.clone();
    other.id = id(8003);
    other.product.facets[0].lineage_key = id(901);
    assert!(
        admit(
            &state,
            &unposted(
                &state,
                vec![AuthoritativeRecordV1::AddressedParseProduct(other)]
            ),
        )
        .is_err()
    );
}
