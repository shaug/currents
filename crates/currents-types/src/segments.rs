//! C08 segment replacement requests, which `SegmentEngine::replace` previews.
use crate::{
    associations::CapturedFacetBindingV1,
    dto,
    ids::{AccountId, AssociationId, LegId, RecognitionId, ReemissionId, SegmentId},
    investments::TradeRequestV1,
    ledger::RecognitionV1,
    recognition::ActivityRequestV1,
    tagged,
};
// Replace one component's active segment with an earlier or same-date opening
// and the movements between the two cutoffs. `prior_segment` is the active
// segment whose opening is retired. `opening` is a posted opening draft backed
// by balance evidence, whose `segment_id` names the successor segment.
// `approved_accounts` are exactly the accounts the plan touches, and
// `backfill` is what happened after the new cutoff and through the old one.
dto!(SegmentReplacementV1 { prior_segment:SegmentId, opening:ActivityRequestV1, approved_accounts:Vec<AccountId>, backfill:SegmentBackfillV1 });
// A replacement's backfill. A security quantity account's backfill is
// `Trades`: buys and sells of the account's position whose quantity leg falls
// after the new cutoff and through the old one, in plan order. Every other
// account's is posted `Movements`.
tagged!(SegmentBackfillV1 {
    Movements(MovementBackfillV1),
    Trades(Vec<TradeRequestV1>)
});
// Posted movements after the new cutoff and through the old one, in plan
// order, and the transfer families they join, one new revision each.
// `reemissions` hold one re-emission for each current recognition of each
// joined family; with the old opening, their originals are the closure the
// request names.
dto!(MovementBackfillV1 { movements:Vec<ActivityRequestV1>, transfers:Vec<TransferJoinV1>, reemissions:Vec<ReemissionV1> });
// A backfilled leg that joins an existing transfer family. `revision` is the
// fresh ID of the family's new revision, which follows `prior_revision`, the
// family's current one. `leg` is the backfilled leg the new revision adds.
// `source` is the relationship fact that places the leg in this family: a
// posted movement in the family's own capture source and group.
dto!(TransferJoinV1 {
    revision: AssociationId,
    prior_revision: AssociationId,
    leg: LegId,
    source: CapturedFacetBindingV1
});
// A transfer recognition reversed once and issued again with fresh
// recognition and posting IDs and unchanged economics. `id` is the fresh ID
// of the history record that links the two.
dto!(ReemissionV1 {
    id: ReemissionId,
    original: RecognitionId,
    replacement: RecognitionV1
});
