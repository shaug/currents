//! Owner observations of external assets and liabilities (C11).
use crate::{
    amount::Amount,
    dto,
    ids::{ComponentId, ManualObservationId, RecordId},
    policy::OwnershipShareV1,
    time::{SourceValue, TemporalValue},
};
// One owner observation of a manual asset or liability, exactly as its
// request states it (C11). It posts nothing.
dto!(ManualObservationV1 { id:ManualObservationId, schema_version:u32, prior_observation:Option<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<OwnershipShareV1> });
// An owner's dated observation of one external asset or liability (C11).
// `amount` is in the source's convention, so a liability's is the positive
// amount owed. `prior_observation` names the observation this one replaces.
dto!(ManualPositionV1 { schema_version:u32, id:ManualObservationId, prior_observation:Option<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<OwnershipShareV1> });
