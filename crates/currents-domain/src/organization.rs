//! C10 owner organization: versioned definitions, notes and leg values.
//!
//! Definitions (party, alias, category, tag) and notes are
//! `OrganizationRecordV1` versions. A party, category or tag value on a leg is
//! an `OrganizationAssignmentV1` version. An edit appends the next version and
//! never changes an earlier one. `validate` holds every rule; the engine and
//! replay both apply it, so replay accepts exactly what the engine can plan.
use crate::reconciliation::derived_id;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct OrganizationEngine;

/// One owner change: definitions and notes to create or revise, then values
/// to set, replace or clear on legs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizationChangeV1 {
    pub records: Vec<OrganizationRecordV1>,
    pub values: Vec<LegValueRequestV1>,
}

/// The owner's value for one field on listed legs. `value` names a
/// definition's first version, and is `None` exactly when `action` is `Clear`.
/// `adopts` names the proposal the owner adopts, which suggested `value` on
/// every listed leg; the assignments' source then names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegValueRequestV1 {
    pub field: OrganizationFieldV1,
    pub legs: Vec<LegId>,
    pub value: Option<RecordId>,
    pub action: OverrideActionV1,
    pub adopts: Option<RecordId>,
}

/// The plan for one change, the legs `Preserve` left alone because they
/// already hold a value, and the legs whose resolved party the change alters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizationPreviewV1 {
    pub plan: DecisionPlan,
    pub skipped: Vec<LegId>,
    pub party_changes: Vec<LegId>,
}

/// Where a leg's value for one field comes from, in precedence order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OrganizationTierV1 {
    Owner,
    AccountRule,
    DatasetRule,
    Provider,
}

/// A leg's value for one field: the first tier's answer and the records it
/// came from, sorted, or unknown when no tier has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedFieldV1 {
    /// A definition's first version, or text a source reports.
    Known {
        tier: OrganizationTierV1,
        value: OrganizationValueV1,
        sources: Vec<RecordId>,
    },
    /// The tier holds different values. `sources` names every record behind
    /// them, such as each alias whose exact text matches and names another
    /// party, or each equal-priority rule.
    Conflict {
        tier: OrganizationTierV1,
        sources: Vec<RecordId>,
    },
    Unknown,
}

fn invalid() -> EngineError {
    EngineError::invalid()
}

pub(crate) fn kind_of(field: OrganizationFieldV1) -> OrganizationKind {
    match field {
        OrganizationFieldV1::Party => OrganizationKind::Party,
        OrganizationFieldV1::Category => OrganizationKind::Category,
        OrganizationFieldV1::Tag => OrganizationKind::Tag,
    }
}

fn assignments(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
) -> impl Iterator<Item = &OrganizationAssignmentV1> {
    records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::OrganizationAssignment(a) => Some(a),
        _ => None,
    })
}

/// An assignment's ID derives from its field, leg and the version it
/// supersedes, so a planned version names one record.
fn assignment_id(
    field: OrganizationFieldV1,
    leg: LegId,
    supersedes: Option<RecordId>,
) -> Result<RecordId, EngineError> {
    let bytes = serde_json::to_vec(&(field, leg, supersedes)).map_err(|_| invalid())?;
    Ok(derived_id(b"currents/organization-assignment/v1\0", &bytes))
}

impl OrganizationEngine {
    /// Preview one owner change. The plan holds the change's records, in
    /// request order, and changes no accounting. Each value on a leg is its
    /// own assignment: the next version of the leg's current one for that
    /// field, or a first version.
    pub fn set(
        state: &DomainState,
        change: &OrganizationChangeV1,
    ) -> Result<OrganizationPreviewV1, EngineError> {
        if change.records.is_empty() && change.values.is_empty() {
            return Err(invalid());
        }
        let mut records: Vec<AuthoritativeRecordV1> = change
            .records
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Organization)
            .collect();
        let mut skipped = Vec::new();
        for request in &change.values {
            let mut seen = BTreeSet::new();
            if request.legs.is_empty()
                || !request.legs.iter().all(|leg| seen.insert(*leg))
                || (request.action == OverrideActionV1::Clear) != request.value.is_none()
            {
                return Err(invalid());
            }
            for &leg in &request.legs {
                let prior = state.owner_assignment(leg, request.field);
                let held = prior.is_some_and(|a| a.value.is_some());
                match request.action {
                    OverrideActionV1::Preserve if held => {
                        skipped.push(leg);
                        continue;
                    }
                    // There is no value to release.
                    OverrideActionV1::Clear if !held => return Err(invalid()),
                    _ => {}
                }
                let supersedes = prior.map(|a| a.id);
                let version = match prior {
                    None => 1,
                    Some(a) => a.version.checked_add(1).ok_or_else(invalid)?,
                };
                records.push(AuthoritativeRecordV1::OrganizationAssignment(
                    OrganizationAssignmentV1 {
                        id: assignment_id(request.field, leg, supersedes)?,
                        schema_version: 1,
                        version,
                        supersedes,
                        field: request.field,
                        legs: vec![leg],
                        value: request.value,
                        override_action: request.action,
                        source: request
                            .adopts
                            .map_or(OrganizationSourceV1::Owner, OrganizationSourceV1::Proposal),
                    },
                ));
            }
        }
        let mut next = state.records.clone();
        for record in &records {
            if let Some(id) = id_of(record) {
                next.insert(id, record.clone());
            }
        }
        validate(&state.records, &next, &records)?;
        let party_changes = party_changes(state, &next, change)?;
        Ok(OrganizationPreviewV1 {
            plan: DecisionPlan {
                records,
                invalidations: vec![],
                accounting: AccountingIntent::NoEffect(NoEffectV1 {
                    reason: "Owner organization".into(),
                }),
            },
            skipped,
            party_changes,
        })
    }

    /// `leg`'s value for `field`: the owner's value, then the account rule
    /// tier, the dataset rule tier, the provider proposal, then unknown.
    pub fn resolve(
        state: &DomainState,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        Resolver::new(&state.records).resolve(leg, field)
    }

    /// The provider tier's answer alone for `leg` and `field`, which an owner
    /// value hides but never changes.
    pub fn provider(
        state: &DomainState,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        Resolver::new(&state.records).provider(leg, field)
    }
}

/// The legs whose resolved party differs between `state` and `next`. A new
/// or revised alias can change any leg's party; otherwise only the legs the
/// change sets a party on can change.
fn party_changes(
    state: &DomainState,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    change: &OrganizationChangeV1,
) -> Result<Vec<LegId>, EngineError> {
    let field = OrganizationFieldV1::Party;
    let legs: BTreeSet<LegId> = if change
        .records
        .iter()
        .any(|o| o.kind == OrganizationKind::Alias)
    {
        next.values()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::FinancialLeg(l) => Some(l.id),
                _ => None,
            })
            .collect()
    } else {
        change
            .values
            .iter()
            .filter(|request| request.field == field)
            .flat_map(|request| request.legs.iter().copied())
            .collect()
    };
    if legs.is_empty() {
        return Ok(vec![]);
    }
    let (before, after) = (Resolver::new(&state.records), Resolver::new(next));
    let mut changed = Vec::new();
    for leg in legs {
        if before.resolve(leg, field)? != after.resolve(leg, field)? {
            changed.push(leg);
        }
    }
    Ok(changed)
}

/// Indexes of one set of records for resolving leg values.
pub(crate) struct Resolver<'a> {
    records: &'a BTreeMap<RecordId, AuthoritativeRecordV1>,
    pub(crate) rules: crate::rules::RuleIndex<'a>,
    /// Each leg's latest owner assignment per field.
    owner: BTreeMap<(LegId, u8), &'a OrganizationAssignmentV1>,
    /// Each alias's latest version, by its exact text.
    aliases: BTreeMap<&'a str, Vec<&'a OrganizationRecordV1>>,
    /// Each observation version's revisions.
    revisions: BTreeMap<RecordId, Vec<RecordId>>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(records: &'a BTreeMap<RecordId, AuthoritativeRecordV1>) -> Self {
        let mut superseded = BTreeSet::new();
        let mut revisions: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
        for record in records.values() {
            match record {
                AuthoritativeRecordV1::Organization(o) => superseded.extend(o.supersedes),
                AuthoritativeRecordV1::OrganizationAssignment(a) => {
                    superseded.extend(a.supersedes);
                }
                AuthoritativeRecordV1::ObservationVersion(o) => {
                    if let Some(prior) = o.prior_version {
                        revisions.entry(prior).or_default().push(o.id);
                    }
                }
                _ => {}
            }
        }
        let mut owner = BTreeMap::new();
        for a in assignments(records) {
            if a.source.is_owner() && !superseded.contains(&a.id) {
                for leg in &a.legs {
                    owner.insert((*leg, a.field as u8), a);
                }
            }
        }
        let mut aliases: BTreeMap<&str, Vec<&OrganizationRecordV1>> = BTreeMap::new();
        for record in records.values() {
            if let AuthoritativeRecordV1::Organization(o) = record
                && o.kind == OrganizationKind::Alias
                && !superseded.contains(&o.id)
            {
                aliases.entry(o.text.as_str()).or_default().push(o);
            }
        }
        Self {
            records,
            rules: crate::rules::RuleIndex::new(records),
            owner,
            aliases,
            revisions,
        }
    }

    pub(crate) fn resolve(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        let owned = self
            .owner
            .get(&(leg, field as u8))
            .and_then(|a| Some((a.id, a.value?)));
        if let Some((record, value)) = owned {
            return Ok(ResolvedFieldV1::Known {
                tier: OrganizationTierV1::Owner,
                value: OrganizationValueV1::Reference(value),
                sources: vec![record],
            });
        }
        // With no owner value, or a cleared one, the next tier answers.
        for tier in [
            OrganizationTierV1::AccountRule,
            OrganizationTierV1::DatasetRule,
        ] {
            if let Some(found) = crate::rules::tier(self, leg, field, tier)? {
                return Ok(found);
            }
        }
        self.provider(leg, field)
    }

    /// `leg`'s record and the latest version of each observation its
    /// allocations bind, leaving out tombstones.
    pub(crate) fn observations(
        &self,
        leg: LegId,
    ) -> Result<(&'a FinancialLegV1, Vec<&'a ObservationVersionV1>), EngineError> {
        let Some(AuthoritativeRecordV1::FinancialLeg(record)) = self.records.get(&RecordId(leg.0))
        else {
            return Err(invalid());
        };
        let bound: BTreeSet<RecordId> = record.allocations.iter().map(|a| a.observation).collect();
        let mut found = Vec::new();
        for id in bound {
            let observation = self.latest(id)?;
            if observation.tombstone_of.is_none() {
                found.push(observation);
            }
        }
        Ok((record, found))
    }

    /// Each observation the leg's facets bind, read at its latest version,
    /// proposes a value: a party through every alias whose text exactly
    /// matches its `description`, or its `category` text. One distinct value
    /// is the answer; several are a conflict.
    fn provider(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        let (_, observations) = self.observations(leg)?;
        // Each distinct proposed value, and every record behind any of them.
        let mut values: Vec<OrganizationValueV1> = Vec::new();
        let mut sources = BTreeSet::new();
        let mut propose = |value: OrganizationValueV1, records: &[RecordId]| {
            if !values.contains(&value) {
                values.push(value);
            }
            sources.extend(records.iter().copied());
        };
        for observation in observations {
            let reported = |name: &str| {
                observation
                    .reported_fields
                    .iter()
                    .find(|f| f.name == name)
                    .and_then(|f| match &f.value {
                        SourceValue::Known(text) => Some(text.as_str()),
                        _ => None,
                    })
            };
            match field {
                OrganizationFieldV1::Party => {
                    let matched = reported("description").and_then(|text| self.aliases.get(text));
                    for alias in matched.into_iter().flatten() {
                        let party = alias.parent.ok_or_else(invalid)?;
                        propose(
                            OrganizationValueV1::Reference(party),
                            &[observation.id, alias.id],
                        );
                    }
                }
                OrganizationFieldV1::Category => {
                    if let Some(text) = reported("category") {
                        propose(OrganizationValueV1::Text(text.into()), &[observation.id]);
                    }
                }
                OrganizationFieldV1::Tag => {}
            }
        }
        let tier = OrganizationTierV1::Provider;
        let sources = sources.into_iter().collect();
        Ok(match (values.pop(), values.is_empty()) {
            (None, _) => ResolvedFieldV1::Unknown,
            (Some(value), true) => ResolvedFieldV1::Known {
                tier,
                value,
                sources,
            },
            (Some(_), false) => ResolvedFieldV1::Conflict { tier, sources },
        })
    }

    /// The latest explicit revision of observation version `id`.
    fn latest(&self, id: RecordId) -> Result<&'a ObservationVersionV1, EngineError> {
        let mut current = id;
        let mut seen = BTreeSet::from([current]);
        loop {
            match self.revisions.get(&current).map(Vec::as_slice) {
                None => break,
                Some([next]) if seen.insert(*next) => current = *next,
                // A fork or a cycle has no latest version.
                Some(_) => return Err(invalid()),
            }
        }
        match self.records.get(&current) {
            Some(AuthoritativeRecordV1::ObservationVersion(o)) => Ok(o),
            _ => Err(invalid()),
        }
    }
}

fn id_of(record: &AuthoritativeRecordV1) -> Option<RecordId> {
    match record {
        AuthoritativeRecordV1::Organization(o) => Some(o.id),
        AuthoritativeRecordV1::OrganizationAssignment(a) => Some(a.id),
        _ => None,
    }
}

fn organization(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    id: RecordId,
) -> Option<&OrganizationRecordV1> {
    match records.get(&id) {
        Some(AuthoritativeRecordV1::Organization(o)) => Some(o),
        _ => None,
    }
}

fn is_leg(records: &BTreeMap<RecordId, AuthoritativeRecordV1>, id: RecordId) -> bool {
    matches!(
        records.get(&id),
        Some(AuthoritativeRecordV1::FinancialLeg(_))
    )
}

/// Whether `value` names a definition a value of `field` can hold.
pub(crate) fn is_value(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    field: OrganizationFieldV1,
    value: RecordId,
) -> bool {
    first_version(records, value, kind_of(field))
}

/// A definition's first version, which values and parents name.
pub(crate) fn first_version(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    id: RecordId,
    kind: OrganizationKind,
) -> bool {
    organization(records, id).is_some_and(|o| o.supersedes.is_none() && o.kind == kind)
}

/// Each version's one successor. A second successor of one version is a fork.
fn successors(
    versions: impl Iterator<Item = (RecordId, Option<RecordId>)>,
) -> Result<BTreeMap<RecordId, RecordId>, EngineError> {
    let mut found = BTreeMap::new();
    for (id, supersedes) in versions {
        if let Some(prior) = supersedes
            && found.insert(prior, id).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(found)
}

/// Check every organization record and assignment in `records`, the new
/// records of one commit, against `next`, the records after that commit.
/// `prior` holds the records before it.
///
/// - Every new record has a fresh, distinct ID.
/// - A first version is version 1 and supersedes nothing. A revision is the
///   next version of the version it supersedes, which no other record
///   supersedes, and keeps its kind or field.
/// - A party, category or tag definition has no targets. A party has no
///   parent; a category or tag may name the first version of another of its
///   kind; an alias names a party's first version. No parent chain returns
///   to where it started. A note targets existing legs and has no parent.
/// - An assignment holds the owner's value on existing legs, set directly or
///   by adopting a proposal that an earlier commit recorded and that
///   suggests the value on each of its legs, or a rule's value. `Clear` names
///   no value and supersedes a version that holds one; any other action names
///   the first version of a definition of the field's kind, and `Preserve`
///   never supersedes a value. A revision keeps its predecessor's legs.
/// - Each leg has at most one latest owner assignment per field.
pub(crate) fn validate(
    prior: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let mut fresh = BTreeSet::new();
    let mut touched = BTreeSet::new();
    let mut organized = false;
    for record in records {
        let Some(id) = id_of(record) else {
            continue;
        };
        if id.0.is_nil()
            || prior.contains_key(&id)
            || !fresh.insert(id)
            || next.get(&id) != Some(record)
        {
            return Err(invalid());
        }
        match record {
            AuthoritativeRecordV1::Organization(o) => {
                definition(next, o)?;
                organized = true;
            }
            AuthoritativeRecordV1::OrganizationAssignment(a) => {
                assignment(next, a)?;
                crate::proposals::adopted(prior, a)?;
                touched.extend(a.legs.iter().map(|leg| (*leg, a.field as u8)));
            }
            _ => {}
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    let definitions: Vec<&OrganizationRecordV1> = next
        .values()
        .filter_map(|record| match record {
            AuthoritativeRecordV1::Organization(o) => Some(o),
            _ => None,
        })
        .collect();
    let next_definition = successors(definitions.iter().map(|o| (o.id, o.supersedes)))?;
    let next_assignment = successors(assignments(next).map(|a| (a.id, a.supersedes)))?;
    if organized {
        acyclic(next, &definitions, &next_definition)?;
    }
    // At most one latest owner assignment per leg and field.
    let mut current = BTreeSet::new();
    for a in assignments(next) {
        if !a.source.is_owner() || next_assignment.contains_key(&a.id) {
            continue;
        }
        for leg in &a.legs {
            let key = (*leg, a.field as u8);
            if touched.contains(&key) && !current.insert(key) {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// The rules one definition or note version must meet on its own.
fn definition(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    o: &OrganizationRecordV1,
) -> Result<(), EngineError> {
    // Allocations belong to the reporting split leaf, not this one.
    if !o.allocations.is_empty() || o.kind == OrganizationKind::ReportingAllocation {
        return Err(EngineError::version());
    }
    match o.supersedes {
        None if o.version == 1 => {}
        Some(prior) if prior != o.id => {
            let prior = organization(next, prior).ok_or_else(invalid)?;
            if prior.kind != o.kind || prior.version.checked_add(1) != Some(o.version) {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    let parent = |kind| o.parent.is_some_and(|p| first_version(next, p, kind));
    let valid = match o.kind {
        OrganizationKind::Party => o.targets.is_empty() && o.parent.is_none(),
        OrganizationKind::Category | OrganizationKind::Tag => {
            o.targets.is_empty() && (o.parent.is_none() || parent(o.kind))
        }
        OrganizationKind::Alias => o.targets.is_empty() && parent(OrganizationKind::Party),
        OrganizationKind::Note => {
            let mut seen = BTreeSet::new();
            o.parent.is_none()
                && !o.targets.is_empty()
                && o.targets
                    .iter()
                    .all(|t| seen.insert(*t) && is_leg(next, *t))
        }
        OrganizationKind::ReportingAllocation => false,
    };
    if !valid {
        return Err(invalid());
    }
    Ok(())
}

/// The rules one assignment version must meet on its own.
fn assignment(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    a: &OrganizationAssignmentV1,
) -> Result<(), EngineError> {
    // `rules::validate` holds a rule source to the plan of its rule version.
    if a.schema_version != 1 {
        return Err(EngineError::version());
    }
    let mut seen = BTreeSet::new();
    if a.legs.is_empty()
        || !a
            .legs
            .iter()
            .all(|leg| seen.insert(*leg) && is_leg(next, RecordId(leg.0)))
    {
        return Err(invalid());
    }
    let named = match (a.override_action, a.value) {
        (OverrideActionV1::Clear, None) => true,
        (OverrideActionV1::Clear, Some(_)) | (_, None) => false,
        (_, Some(value)) => first_version(next, value, kind_of(a.field)),
    };
    if !named {
        return Err(invalid());
    }
    let prior = match a.supersedes {
        None if a.version == 1 => None,
        Some(prior) if prior != a.id => match next.get(&prior) {
            Some(AuthoritativeRecordV1::OrganizationAssignment(p))
                if p.field == a.field
                    && p.source.is_owner()
                    && p.legs == a.legs
                    && p.version.checked_add(1) == Some(a.version) =>
            {
                Some(p)
            }
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    let held = prior.is_some_and(|p| p.value.is_some());
    match a.override_action {
        OverrideActionV1::Preserve if held => Err(invalid()),
        OverrideActionV1::Clear if !held => Err(invalid()),
        _ => Ok(()),
    }
}

/// No category, tag or alias parent chain, read through each definition's
/// latest version, returns to where it started.
fn acyclic(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    definitions: &[&OrganizationRecordV1],
    successor: &BTreeMap<RecordId, RecordId>,
) -> Result<(), EngineError> {
    let latest = |first: RecordId| -> Result<&OrganizationRecordV1, EngineError> {
        let mut id = first;
        for _ in 0..=definitions.len() {
            match successor.get(&id) {
                Some(next_id) => id = *next_id,
                None => return organization(next, id).ok_or_else(invalid),
            }
        }
        Err(invalid())
    };
    for start in definitions.iter().filter(|o| o.supersedes.is_none()) {
        let mut at = start.id;
        for _ in 0..=definitions.len() {
            match latest(at)?.parent {
                None => break,
                Some(parent) if parent == start.id => return Err(invalid()),
                Some(parent) => at = parent,
            }
        }
    }
    Ok(())
}
