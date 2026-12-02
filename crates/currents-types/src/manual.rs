//! Owner observations of external assets and liabilities (C11).
use crate::{
    amount::Amount,
    dto,
    ids::{ComponentId, Fraction, ManualObservationId, RecordId},
    records::RevisionV1,
    time::{SourceValue, TemporalValue},
};
// One owner observation of a manual asset or liability with its request's
// values (C11). Its revision continues the observation the request replaces.
// It posts nothing.
dto!(ManualObservationV1 { id:ManualObservationId, revision:RevisionV1<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<Fraction> });
// An owner's dated observation of one external asset or liability (C11).
// `amount` is in the source's convention, so a liability's is the positive
// amount owed. `prior_observation` names the observation this one replaces.
dto!(ManualPositionV1 { id:ManualObservationId, prior_observation:Option<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<Fraction> });
