//! Owner-declared links from refund legs to the purchase leg they refund. A
//! link changes no accounting: each refund stays new activity at its own date
//! (C07). Readers learn which refunds are linked only through `linked`.
use currents_types::{
    associations::AssociationRevisionV1, evidence::RelationshipKind, ids::LegId, state::DomainState,
};
use std::collections::{BTreeMap, BTreeSet};

/// The current revision of each `Refund` family whose legs are all still
/// live. Its first leg is the purchase, and each later leg is a refund of it.
/// A family that names a retired leg links nothing until the owner revises it
/// onto live legs, and it does not hold its legs against a new family.
pub(crate) fn linking(state: &DomainState) -> Vec<AssociationRevisionV1> {
    let none = BTreeSet::new();
    let reversed = state.accounting().map_or(&none, |index| &index.reversed);
    let live = |id: &LegId| {
        state
            .records()
            .find(*id)
            .is_some_and(|leg| crate::dependencies::live(state, reversed, leg))
    };
    crate::associations::current_heads(state)
        .into_values()
        .filter(|head| head.kind == RelationshipKind::Refund && head.legs.iter().all(live))
        .collect()
}

/// Each refund leg of a `linking` family, mapped to its purchase leg.
pub fn linked(state: &DomainState) -> BTreeMap<LegId, LegId> {
    links(linking(state))
}

/// Each refund leg of `families`, mapped to its family's purchase leg.
pub(crate) fn links(
    families: impl IntoIterator<Item = AssociationRevisionV1>,
) -> BTreeMap<LegId, LegId> {
    let mut links = BTreeMap::new();
    for family in families {
        if let Some((purchase, refunds)) = family.legs.split_first() {
            links.extend(refunds.iter().map(|refund| (*refund, *purchase)));
        }
    }
    links
}
