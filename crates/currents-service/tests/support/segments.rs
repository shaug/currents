//! Account A anchored through the real encrypted service, and the drafts and
//! segment replacement requests the CUR-016 service tests build on it.
use super::{fixture, support, support_financial::*};
use currents_types::{
    evidence::ObservationKind,
    ids::AccountId,
    recognition::{ActivityRequestV1, OpeningBasisV1, SourceFacetBindingV1},
    segments::{MovementBackfillV1, SegmentBackfillV1, SegmentReplacementV1},
    state::DomainState,
};
use fixture::{KindMut, TermsMut};

pub(super) const ACCOUNT_A: u32 = 10;
pub(super) const EQUITY: u32 = 50;
pub(super) const EXPENSE: u32 = 30;

pub(super) fn account(n: u32) -> AccountId {
    fixture::id::<AccountId>(n)
}

/// The binding of evidence retained at genesis as observation `n`.
pub(super) fn retained(n: u32, value: i128) -> SourceFacetBindingV1 {
    SourceFacetBindingV1 {
        observation: fixture::id(n),
        parse_product: fixture::id(n + 1),
        facet: fixture::id(900),
        amount: fixture::amount(value),
    }
}

/// A posted draft on account `on` with its own value and booking dates.
pub(super) fn dated_draft(
    source: SourceFacetBindingV1,
    n: u32,
    on: u32,
    counter: u32,
    effective: &str,
    booking: &str,
) -> ActivityRequestV1 {
    let mut draft = fixture::posted(source, n, counter);
    let (effective, booking) = (fixture::date(effective), fixture::date(booking));
    let leg = &mut draft.legs[0].leg;
    leg.account_id = account(on);
    leg.effective = effective.clone();
    leg.posting = booking.clone();
    let terms = draft.terms_mut();
    terms.bookkeeping_date = booking.clone();
    terms.postings[0].account_id = account(on);
    for posting in &mut terms.postings {
        posting.effective = effective.clone();
        posting.posting = booking.clone();
    }
    draft
}

/// A posted opening of account `on`'s component at `cutoff`, naming `segment`.
pub(super) fn opening_draft(
    source: SourceFacetBindingV1,
    n: u32,
    on: u32,
    segment: u32,
    cutoff: &str,
) -> ActivityRequestV1 {
    let mut draft = dated_draft(source.clone(), n, on, EQUITY, cutoff, cutoff);
    draft.set_opening(OpeningBasisV1 {
        segment_id: fixture::id(segment),
        component_id: fixture::id(on + 1),
        amount: source.amount,
        cutoff: fixture::date(cutoff),
        evidence: source,
        included_activity: vec![],
    });
    draft
}

/// A replacement of segment 707 on account `on`: an opening from evidence
/// `base` (draft `base + 10`, successor `base + 17`) and one backfill to the
/// expense account from evidence `base + 100` (draft `base + 110`).
pub(super) fn replacement_request(
    on: u32,
    base: u32,
    opening: (i128, &str),
    backfill: (i128, &str, &str),
) -> SegmentReplacementV1 {
    SegmentReplacementV1 {
        prior_segment: fixture::id(707),
        opening: opening_draft(
            retained(base, opening.0),
            base + 10,
            on,
            base + 17,
            opening.1,
        ),
        approved_accounts: vec![account(on), account(EQUITY), account(EXPENSE)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![dated_draft(
                retained(base + 100, backfill.0),
                base + 110,
                on,
                EXPENSE,
                backfill.1,
                backfill.2,
            )],
            transfers: vec![],
            reemissions: vec![],
        }),
    }
}

/// Account A anchored at 3,300 USD at the end of 2026-11-01 through the real
/// encrypted service, with retained evidence for the replacement in the domain
/// test `cur_016_1_replacement_proves_old_boundary`: a 3,400 USD balance at
/// 2026-10-30 and a -100 USD movement on 2026-10-31.
pub(super) async fn anchored_a(path: &std::path::Path) -> (support::Fixture, DomainState) {
    anchored_with(
        path,
        &[
            (3000, 3400, "2026-10-30", ObservationKind::Balance),
            (3100, -100, "2026-10-31", ObservationKind::Movement),
        ],
    )
    .await
}

/// Account A anchored as in `anchored_a`, retaining `evidence` as
/// `(observation, amount, date, kind)` for a later replacement. Observations
/// with the same amount and date share one retained content and receipt, like
/// identical lines of one statement.
pub(super) async fn anchored_with(
    path: &std::path::Path,
    evidence: &[(u32, i128, &str, ObservationKind)],
) -> (support::Fixture, DomainState) {
    let evidence: Vec<_> = [(2900, 3300, "2026-11-01", ObservationKind::Balance)]
        .into_iter()
        .chain(evidence.iter().copied())
        .collect();
    let texts: Vec<_> = evidence
        .iter()
        .map(|(_, value, day, _)| format!("Synthetic evidence: {value} USD on {day}"))
        .collect();
    let retained_evidence: Vec<_> = evidence
        .iter()
        .zip(&texts)
        .map(|(&(n, value, day, kind), text)| RetainedEvidence {
            n,
            value,
            day,
            kind,
            text,
        })
        .collect();
    let (mut f, _) = bootstrap_with_evidence(path, &retained_evidence).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let opening = opening_draft(retained(2900, 3300), 700, ACCOUNT_A, 707, "2026-11-01");
    submit(
        &mut f,
        50_001,
        currents_protocol::OperationV1::AdoptActivity(opening),
    )
    .await;
    let old = f.state();
    (f, old)
}

pub(super) fn a_replacement() -> SegmentReplacementV1 {
    replacement_request(
        ACCOUNT_A,
        3000,
        (3400, "2026-10-30"),
        (-100, "2026-10-31", "2026-10-31"),
    )
}
