//! Owner-declared links from refund legs to the purchase leg they refund. A
//! link changes no accounting: each refund stays new activity at its own date
//! (C07). Readers learn which refunds are linked only through `linked`.
use currents_types::{
    associations::AssociationRevisionV1, evidence::RelationshipKind, ids::LegId, state::DomainState,
};
use std::collections::{BTreeMap, BTreeSet};

/// The current revision of each `Refund` family. Its first leg is the
/// purchase, and each later leg is a refund of it.
pub(crate) fn families(state: &DomainState) -> impl Iterator<Item = AssociationRevisionV1> {
    crate::associations::current_heads(state)
        .into_values()
        .filter(|head| head.kind == RelationshipKind::Refund)
}

/// Each refund leg of a current `Refund` family whose legs are all still
/// live, mapped to its purchase leg. A family that names a retired leg links
/// nothing until the owner revises it onto live legs.
pub fn linked(state: &DomainState) -> BTreeMap<LegId, LegId> {
    let none = BTreeSet::new();
    let reversed = state.accounting().map_or(&none, |index| &index.reversed);
    let live = |id: &LegId| {
        state
            .records()
            .find(*id)
            .is_some_and(|leg| crate::dependencies::live(state, reversed, leg))
    };
    let mut links = BTreeMap::new();
    for family in families(state) {
        if let Some((purchase, refunds)) = family.legs.split_first()
            && family.legs.iter().all(live)
        {
            links.extend(refunds.iter().map(|refund| (*refund, *purchase)));
        }
    }
    links
}
