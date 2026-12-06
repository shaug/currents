//! Portable planning without accounting or persistence authority.
pub mod calendar;
pub mod commitments;
pub mod compare;
pub mod forecast;
pub mod recurrence;
pub mod scenarios;
pub mod variable;

use currents_types::{errors::EngineError, ids::RecordId, records::RevisionV1};

/// Checks that `revision`, of the record stored under `id`, follows `prior`,
/// the current revision of its identity with the ID it is stored under. The
/// first revision is its own identity at version 1 with no prior; each later
/// one names the current revision as its prior, under an ID of its own, at
/// the next version (C02).
pub(crate) fn follows<I: Copy + PartialEq + Into<RecordId>>(
    prior: Option<(RecordId, &RevisionV1<I>)>,
    id: I,
    revision: &RevisionV1<I>,
) -> Result<(), EngineError> {
    let refused = |field| Err(EngineError::refused(field));
    let Some((prior_id, p)) = prior else {
        return if revision.identity != id {
            refused("revision.identity")
        } else if revision.prior.is_some() {
            refused("revision.prior")
        } else if revision.version != 1 {
            refused("revision.version")
        } else {
            Ok(())
        };
    };
    if revision.identity != p.identity {
        return refused("revision.identity");
    }
    if revision.prior.map(Into::into) != Some(prior_id) || id.into() == prior_id {
        return refused("revision.prior");
    }
    let next = p
        .version
        .checked_add(1)
        .ok_or_else(EngineError::precision)?;
    if revision.version != next {
        return refused("revision.version");
    }
    Ok(())
}
