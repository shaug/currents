//! C10 organization rules: owner rule versions and their bulk application.
//!
//! A rule version is a `RuleDefinitionV1`. A rule's ID is its first
//! version's ID, and versions follow the organization version rules. Applying
//! a version previews every leg it matches. Its plan holds the version and
//! one assignment, sourced from that version, on each leg whose field it
//! changes. Replay recomputes the plan and accepts exactly it.
use crate::organization::{
    OrganizationTierV1, ResolvedFieldV1, Resolver, adoptable, first_version, kind_of, resolved,
};
use crate::reconciliation::derived_id;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct RuleEvaluator;

/// A leg the rule version leaves alone, and its field's value there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldLegV1 {
    pub leg: LegId,
    pub held: ResolvedFieldV1,
}

/// The owner's bulk preview of one rule version. Each list is in leg ID
/// order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RulePreviewV1 {
    pub plan: DecisionPlan,
    /// The legs the plan sets the field on.
    pub changed: Vec<LegId>,
    /// The legs where the owner, a higher tier, a higher-priority rule or the
    /// rule's own equal adopted value holds the field.
    pub skipped: Vec<HeldLegV1>,
    /// The legs where a rule of equal priority sets another value, or where
    /// the value an earlier version adopted differs from this version's.
    pub conflicts: Vec<HeldLegV1>,
}

fn invalid() -> EngineError {
    EngineError::invalid()
}

fn tier_of(scope: &RuleScopeV1) -> OrganizationTierV1 {
    match scope {
        RuleScopeV1::Account(_) => OrganizationTierV1::AccountRule,
        RuleScopeV1::Dataset => OrganizationTierV1::DatasetRule,
    }
}

impl RuleEvaluator {
    /// Preview one rule version. Its plan holds the version, then one
    /// assignment per changed leg, and changes no accounting.
    pub fn propose(
        state: &DomainState,
        rule: &RuleDefinitionV1,
    ) -> Result<RulePreviewV1, EngineError> {
        propose(state, rule)
    }
}

fn propose(state: &DomainState, rule: &RuleDefinitionV1) -> Result<RulePreviewV1, EngineError> {
    let records = &state.records;
    definition(records, rule)?;
    let defined = AuthoritativeRecordV1::RuleDefinition(rule.clone());
    let mut next = records.clone();
    next.insert(rule.id, defined.clone());
    let resolver = Resolver::new(&next);
    let source = RuleSourceV1 {
        rule: resolver.rules.family(rule.id).ok_or_else(invalid)?,
        version: rule.version,
        grant: None,
    };
    let tier = tier_of(&rule.scope);
    let value = adoptable(rule.field, rule.adopted_value);
    let mut plan = vec![defined];
    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    let mut conflicts = Vec::new();
    // A correction retired these legs; no value can be set on them.
    let retired = crate::dependents::retired_legs(state);
    for record in next.values() {
        let AuthoritativeRecordV1::FinancialLeg(leg) = record else {
            continue;
        };
        if retired.contains(&leg.id) {
            continue;
        }
        // A leg the rule adopted a value on stays in the preview even when a
        // source revision means it no longer matches.
        let adopted = resolver.rules.adopted(source.rule, leg.id, rule.field);
        if adopted.is_none() && !resolver.matches(leg.id, rule)? {
            continue;
        }
        let held = resolver.resolve(leg.id, rule.field)?;
        // The tier that holds the field, whether this version is among its
        // winners, and whether they disagree.
        let (holder, wins, conflicted) = match &held {
            ResolvedFieldV1::Known { tier, sources, .. }
            | ResolvedFieldV1::Tags { tier, sources, .. }
            | ResolvedFieldV1::Split { tier, sources, .. } => {
                (*tier, sources.contains(&rule.id), false)
            }
            ResolvedFieldV1::Conflict { tier, sources } => {
                (*tier, sources.contains(&rule.id), true)
            }
            ResolvedFieldV1::Unknown => return Err(invalid()),
        };
        let listed = HeldLegV1 { leg: leg.id, held };
        if holder < tier {
            skipped.push(listed);
        } else if let Some(prior) = adopted {
            if prior.value == Some(value.clone()) {
                skipped.push(listed);
            } else {
                conflicts.push(listed);
            }
        } else if !wins {
            skipped.push(listed);
        } else if conflicted {
            conflicts.push(listed);
        } else {
            changed.push(leg.id);
            plan.push(AuthoritativeRecordV1::OrganizationAssignment(
                OrganizationAssignmentV1 {
                    id: assignment_id(rule.field, leg.id, &source)?,
                    schema_version: 1,
                    version: 1,
                    supersedes: None,
                    field: rule.field,
                    legs: vec![leg.id],
                    value: Some(value.clone()),
                    override_action: OverrideActionV1::Preserve,
                    source: OrganizationSourceV1::Rule(source.clone()),
                },
            ));
        }
    }
    for record in &plan[1..] {
        if let AuthoritativeRecordV1::OrganizationAssignment(a) = record {
            next.insert(a.id, record.clone());
        }
    }
    crate::organization::validate(state, &next, &plan)?;
    Ok(RulePreviewV1 {
        plan: DecisionPlan {
            records: plan,
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Organization rule".into(),
            }),
        },
        changed,
        skipped,
        conflicts,
    })
}

/// A rule assignment's ID derives from its field, leg and rule version.
fn assignment_id(
    field: OrganizationFieldV1,
    leg: LegId,
    source: &RuleSourceV1,
) -> Result<RecordId, EngineError> {
    let bytes = serde_json::to_vec(&(field, leg, source)).map_err(|_| invalid())?;
    Ok(derived_id(b"currents/rule-assignment/v1\0", &bytes))
}

/// The rules one rule version must meet against the records before it.
///
/// - Its ID is fresh and not nil.
/// - A first version is version 1. A revision is the next version of its
///   family's latest version and changes only the adopted value: it keeps
///   the scope, priority, predicate and field. So a revision can change only
///   the legs its predecessor matched, which its preview visits. A rule with
///   another predicate or priority is a new rule.
/// - Its value is the first version of a definition of the field's kind.
/// - Its predicate names each field once, with a known value.
fn definition(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    rule: &RuleDefinitionV1,
) -> Result<(), EngineError> {
    if rule.id.0.is_nil() || records.contains_key(&rule.id) {
        return Err(invalid());
    }
    match rule.supersedes {
        None if rule.version == 1 => {}
        Some(prior) => {
            let Some(AuthoritativeRecordV1::RuleDefinition(p)) = records.get(&prior) else {
                return Err(invalid());
            };
            let forked = records.values().any(|record| {
                matches!(record, AuthoritativeRecordV1::RuleDefinition(o) if o.supersedes == Some(prior))
            });
            if forked
                || p.scope != rule.scope
                || p.priority != rule.priority
                || p.predicate != rule.predicate
                || p.field != rule.field
                || p.version.checked_add(1) != Some(rule.version)
            {
                return Err(invalid());
            }
        }
        None => return Err(invalid()),
    }
    let mut names = BTreeSet::new();
    let predicate = rule
        .predicate
        .iter()
        .all(|f| names.insert(f.name.as_str()) && matches!(f.value, SourceValue::Known(_)));
    if !predicate || !first_version(records, rule.adopted_value, kind_of(rule.field)) {
        return Err(invalid());
    }
    Ok(())
}

/// Replay accepts a rule version only with exactly the plan `propose` gives
/// for it against the commit's other records, and a rule assignment only in
/// that plan. Each of their IDs is fresh. `state` is the prefix before the
/// commit, `next` the records after it and `records` the commit's new
/// records.
pub(crate) fn validate(
    state: &DomainState,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let prior = &state.records;
    let mut ruled = Vec::new();
    let mut ids = Vec::new();
    for record in records {
        let id = match record {
            AuthoritativeRecordV1::RuleDefinition(r) => r.id,
            AuthoritativeRecordV1::OrganizationAssignment(a)
                if matches!(a.source, OrganizationSourceV1::Rule(_)) =>
            {
                a.id
            }
            _ => continue,
        };
        if prior.contains_key(&id) {
            return Err(invalid());
        }
        ids.push(id);
        ruled.push(record.clone());
    }
    let rule = match ruled.first() {
        None => return Ok(()),
        Some(AuthoritativeRecordV1::RuleDefinition(rule)) => rule,
        Some(_) => return Err(invalid()),
    };
    // The prefix with the commit's other records.
    let mut base = state.clone();
    base.records = next.clone();
    for id in &ids {
        base.records.remove(id);
    }
    if propose(&base, rule)?.plan.records != ruled {
        return Err(invalid());
    }
    Ok(())
}

/// Indexes of rule versions and rule assignments in one set of records.
pub(crate) struct RuleIndex<'a> {
    /// Each rule's latest version, by the rule's ID.
    latest: BTreeMap<RecordId, &'a RuleDefinitionV1>,
    /// Each version's rule ID.
    families: BTreeMap<RecordId, RecordId>,
    /// Each version's record ID, by rule ID and version.
    versions: BTreeMap<(RecordId, u32), RecordId>,
    /// Each current rule assignment, by leg, field and rule ID.
    adoptions: BTreeMap<(LegId, u8, RecordId), &'a OrganizationAssignmentV1>,
}

impl<'a> RuleIndex<'a> {
    pub(crate) fn new(records: &'a BTreeMap<RecordId, AuthoritativeRecordV1>) -> Self {
        let definitions: BTreeMap<RecordId, &RuleDefinitionV1> = records
            .values()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::RuleDefinition(r) => Some((r.id, r)),
                _ => None,
            })
            .collect();
        let mut superseded = BTreeSet::new();
        for record in records.values() {
            match record {
                AuthoritativeRecordV1::RuleDefinition(r) => superseded.extend(r.supersedes),
                AuthoritativeRecordV1::OrganizationAssignment(a) => superseded.extend(a.supersedes),
                _ => {}
            }
        }
        let mut index = Self {
            latest: BTreeMap::new(),
            families: BTreeMap::new(),
            versions: BTreeMap::new(),
            adoptions: BTreeMap::new(),
        };
        for (id, rule) in &definitions {
            // Walk back to the first version; a broken or cyclic chain has no
            // rule.
            let mut at = *rule;
            for _ in 0..definitions.len() {
                match at.supersedes.map(|prior| definitions.get(&prior)) {
                    Some(Some(prior)) => at = prior,
                    _ => break,
                }
            }
            if at.supersedes.is_some() {
                continue;
            }
            index.families.insert(*id, at.id);
            index.versions.insert((at.id, rule.version), *id);
            if !superseded.contains(id) {
                index.latest.insert(at.id, rule);
            }
        }
        for record in records.values() {
            if let AuthoritativeRecordV1::OrganizationAssignment(a) = record
                && let OrganizationSourceV1::Rule(source) = &a.source
                && !superseded.contains(&a.id)
            {
                for leg in &a.legs {
                    index
                        .adoptions
                        .insert((*leg, a.field as u8, source.rule), a);
                }
            }
        }
        index
    }

    /// The ID of the rule that version `id` belongs to.
    pub(crate) fn family(&self, id: RecordId) -> Option<RecordId> {
        self.families.get(&id).copied()
    }

    /// `rule`'s current assignment of `field` on `leg`.
    pub(crate) fn adopted(
        &self,
        rule: RecordId,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<&'a OrganizationAssignmentV1> {
        self.adoptions.get(&(leg, field as u8, rule)).copied()
    }
}

impl Resolver<'_> {
    /// Whether `rule` matches `leg`: the leg is in the rule's scope, and one
    /// observation it binds reports every predicate field exactly.
    pub(crate) fn matches(&self, leg: LegId, rule: &RuleDefinitionV1) -> Result<bool, EngineError> {
        let (record, observations) = self.observations(leg)?;
        Ok(matched(record, &observations, rule))
    }
}

fn matched(
    leg: &FinancialLegV1,
    observations: &[&ObservationVersionV1],
    rule: &RuleDefinitionV1,
) -> bool {
    if let RuleScopeV1::Account(account) = rule.scope
        && leg.account_id != account
    {
        return false;
    }
    rule.predicate.is_empty()
        || observations
            .iter()
            .any(|o| rule.predicate.iter().all(|f| o.reported_fields.contains(f)))
}

/// `leg`'s value for `field` in one rule tier, or `None` when no rule there
/// holds it. Each rule whose latest version is in the tier and sets the field
/// holds the value it adopted on the leg, or else, when its latest version
/// matches the leg, that version's value. The highest priority, read from each
/// rule's latest version, wins. One distinct value is the answer, `Known` for
/// a definition and `Tags` for a tag, and several are a `Conflict`. The sources are each winning rule's assignment and the version
/// that adopted it, or its matching version.
pub(crate) fn tier(
    resolver: &Resolver,
    leg: LegId,
    field: OrganizationFieldV1,
    tier: OrganizationTierV1,
) -> Result<Option<ResolvedFieldV1>, EngineError> {
    let rules: Vec<(&RecordId, &&RuleDefinitionV1)> = resolver
        .rules
        .latest
        .iter()
        .filter(|(_, latest)| latest.field == field && tier_of(&latest.scope) == tier)
        .collect();
    if rules.is_empty() {
        return Ok(None);
    }
    let (record, observations) = resolver.observations(leg)?;
    let mut candidates: Vec<(u32, AssignedValueV1, Vec<RecordId>)> = Vec::new();
    for (rule, latest) in rules {
        if let Some(a) = resolver.rules.adopted(*rule, leg, field) {
            let OrganizationSourceV1::Rule(source) = &a.source else {
                return Err(invalid());
            };
            let version = resolver
                .rules
                .versions
                .get(&(*rule, source.version))
                .ok_or_else(invalid)?;
            let value = a.value.clone().ok_or_else(invalid)?;
            candidates.push((latest.priority, value, vec![a.id, *version]));
        } else if matched(record, &observations, latest) {
            let value = adoptable(field, latest.adopted_value);
            candidates.push((latest.priority, value, vec![latest.id]));
        }
    }
    let Some(top) = candidates.iter().map(|c| c.0).max() else {
        return Ok(None);
    };
    let mut values = Vec::new();
    let mut sources = BTreeSet::new();
    for (priority, value, records) in candidates {
        if priority == top {
            if !values.contains(&value) {
                values.push(value);
            }
            sources.extend(records);
        }
    }
    let sources = sources.into_iter().collect();
    Ok(Some(match values.as_slice() {
        [value] => resolved(tier, value, sources),
        _ => ResolvedFieldV1::Conflict { tier, sources },
    }))
}
