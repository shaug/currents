//! Synthetic security transfer families: retained movement rows and a
//! family whose legs post quantity accounts against clearing in each leg's
//! unit.
use super::{
    fixture::{id, in_unit},
    transfer_fixtures::clearing_family,
};
use currents_types::{
    amount::Amount,
    associations::{AssociationRequestV1, RelationshipSourceRowV1},
    ids::{AccountId, CaptureId, UnitId},
};
use std::collections::BTreeMap;
/// Retained transfer rows `(record, date, amount, unit)`, each with one
/// movement facet.
pub(crate) fn movement_rows(rows: &[(&str, &str, &str, &str)]) -> Vec<RelationshipSourceRowV1> {
    rows.iter()
        .map(|(record, day, value, unit)| {
            serde_json::from_value(serde_json::json!({"source_record":record,
                "source_revision":"original","prior_revision":null,"status":"Posted",
                "effective":day,"facets":[{"lineage":"principal","role":"Movement",
                "group":"transfer-x","amount":value,"unit":unit}]}))
            .unwrap()
        })
        .collect()
}
/// A transfer family from `base` with one leg per `(account, row, unit,
/// clearing)`, each recognized against its clearing account on its row's
/// date, and one residual per unit.
pub(crate) fn security_family(
    capture: CaptureId,
    rows: &[RelationshipSourceRowV1],
    base: u32,
    legs: &[(u32, usize, u32, u32)],
) -> AssociationRequestV1 {
    let plain: Vec<(u32, usize)> = legs.iter().map(|&(on, row, ..)| (on, row)).collect();
    let mut family = clearing_family(capture, rows, base, &plain);
    let mut residuals = BTreeMap::<UnitId, Amount>::new();
    for (i, &(_, _, unit, clearing)) in legs.iter().enumerate() {
        let unit = id::<UnitId>(unit);
        let leg = &mut family.legs[i];
        leg.movement = in_unit(leg.movement, unit);
        family.revision.captured_allocations[i].allocated =
            in_unit(family.revision.captured_allocations[i].allocated, unit);
        for posting in &mut family.recognitions[i].postings {
            posting.amount = in_unit(posting.amount, unit);
            if posting.account_id == id::<AccountId>(80) {
                posting.account_id = id::<AccountId>(clearing);
            }
        }
        let zero = Amount::new(0, 0, unit).unwrap();
        let total = residuals.entry(unit).or_insert(zero);
        *total = total.checked_add(&leg.movement, "amount").unwrap();
    }
    family.revision.residuals = residuals
        .into_values()
        .map(|a| a.normalized().unwrap())
        .collect();
    family
}
