//! C10 organization rules: owner rule versions, their bulk application, and
//! adoption under an owner's standing grant.
//!
//! A rule version is a `RuleDefinitionV1`. A rule's ID is its first
//! version's ID, and versions follow the organization version rules. Applying
//! a version previews every leg it matches. Its plan holds the version and
//! one assignment, sourced from that version, on each leg whose field it
//! changes. Replay recomputes the plan and accepts exactly it.
//!
//! A standing grant is a `RuleGrantV1` for one exact rule version. The
//! internal evaluator's `adopt` sets a rule's value, naming the grant, on each
//! leg an active grant for the rule's latest version covers. Every other leg
//! the rule would change goes back to the owner as a proposal. Replay
//! recomputes the adoption against the prior commit and accepts exactly it.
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

/// The internal evaluator's adoption of one rule's latest version under the
/// owner's standing grants. It visits each leg the version matches that the
/// rule has adopted no value on. Each list is in leg ID order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleAdoptionV1 {
    /// One assignment per adopted leg, naming its grant. It holds no records
    /// when nothing is adopted.
    pub plan: DecisionPlan,
    /// The legs the plan sets the field on.
    pub adopted: Vec<LegId>,
    /// The legs where the owner, a higher tier or a higher-priority rule
    /// holds the field.
    pub skipped: Vec<HeldLegV1>,
    /// The legs the owner reviews: no active grant covers the leg, or a rule
    /// of equal priority sets another value.
    pub proposals: Vec<HeldLegV1>,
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

    /// Plan one version of an owner's standing grant. The plan holds the
    /// version and changes no accounting.
    pub fn grant(state: &DomainState, grant: &RuleGrantV1) -> Result<DecisionPlan, EngineError> {
        let record = AuthoritativeRecordV1::RuleGrant(grant.clone());
        let mut next = state.records.clone();
        next.insert(grant.id.into(), record.clone());
        granted(&state.records, &next, grant)?;
        Ok(no_effect(vec![record], "Rule grant"))
    }

    /// Adopt the latest version of `rule`, a rule's ID, under the active
    /// grants. Only the service's internal evaluator calls this; an owner
    /// change can never claim a grant.
    pub fn adopt(state: &DomainState, rule: RuleId) -> Result<RuleAdoptionV1, EngineError> {
        adopt(state, rule)
    }
}

/// How one rule version stands on a leg it visits.
enum Standing {
    /// The version would set the field.
    Changes,
    /// Another value holds the field, or the rule's own equal one.
    Holds,
    /// A rule of equal priority sets another value, or the rule adopted
    /// another value.
    Conflicts,
}

/// One leg a rule version visits.
struct Visit {
    held: HeldLegV1,
    /// Whether the rule has adopted a value on the leg.
    adopted: bool,
    standing: Standing,
}

/// Each leg `rule`, a version of rule `family` in `records`, visits, in leg
/// ID order: each leg it matches and each leg the rule adopted a value on,
/// even one a source revision no longer matches, but never a leg a
/// correction retired.
fn visit(
    state: &DomainState,
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    resolver: &Resolver,
    rule: &RuleDefinitionV1,
    family: RuleId,
) -> Result<Vec<Visit>, EngineError> {
    let tier = tier_of(&rule.scope);
    let value = adoptable(rule.field, rule.adopted_value);
    // A correction retired these legs; no value can be set on them.
    let retired = crate::dependents::retired_legs(state);
    let mut visits = Vec::new();
    for record in records.values() {
        let AuthoritativeRecordV1::FinancialLeg(leg) = record else {
            continue;
        };
        if retired.contains(&leg.id) {
            continue;
        }
        let adopted = resolver.rules.adopted(family, leg.id, rule.field);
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
                (*tier, sources.contains(&rule.id.into()), false)
            }
            ResolvedFieldV1::Conflict { tier, sources } => {
                (*tier, sources.contains(&rule.id.into()), true)
            }
            ResolvedFieldV1::Unknown => {
                return Err(EngineError::refused("field").naming(rule.id));
            }
        };
        let standing = if holder < tier {
            Standing::Holds
        } else if let Some(prior) = adopted {
            if prior.value == Some(value.clone()) {
                Standing::Holds
            } else {
                Standing::Conflicts
            }
        } else if !wins {
            Standing::Holds
        } else if conflicted {
            Standing::Conflicts
        } else {
            Standing::Changes
        };
        visits.push(Visit {
            held: HeldLegV1 { leg: leg.id, held },
            adopted: adopted.is_some(),
            standing,
        });
    }
    Ok(visits)
}

fn propose(state: &DomainState, rule: &RuleDefinitionV1) -> Result<RulePreviewV1, EngineError> {
    let records = &state.records;
    definition(records, rule)?;
    let defined = AuthoritativeRecordV1::RuleDefinition(rule.clone());
    let mut next = records.clone();
    next.insert(rule.id.into(), defined.clone());
    let resolver = Resolver::new(&next);
    let source = RuleSourceV1 {
        rule: resolver
            .rules
            .family(rule.id)
            .ok_or_else(|| EngineError::refused("id").naming(rule.id))?,
        version: rule.version,
        grant: None,
    };
    let mut plan = vec![defined];
    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    let mut conflicts = Vec::new();
    for visit in visit(state, &next, &resolver, rule, source.rule)? {
        match visit.standing {
            Standing::Changes => {
                plan.push(assignment(rule, visit.held.leg, &source)?);
                changed.push(visit.held.leg);
            }
            Standing::Holds => skipped.push(visit.held),
            Standing::Conflicts => conflicts.push(visit.held),
        }
    }
    let plan = planned(state, &next, plan, "Organization rule")?;
    Ok(RulePreviewV1 {
        plan,
        changed,
        skipped,
        conflicts,
    })
}

fn adopt(state: &DomainState, rule: RuleId) -> Result<RuleAdoptionV1, EngineError> {
    let records = &state.records;
    let resolver = Resolver::new(records);
    let latest = match resolver.rules.family(rule) {
        Some(family) if family == rule => resolver.rules.latest(rule),
        _ => None,
    }
    .ok_or_else(|| EngineError::refused("rule_id").naming(rule))?;
    let grants = active(records, rule, latest.version);
    let mut plan = Vec::new();
    let mut adopted = Vec::new();
    let mut skipped = Vec::new();
    let mut proposals = Vec::new();
    for visit in visit(state, records, &resolver, latest, rule)? {
        if visit.adopted {
            continue;
        }
        match visit.standing {
            Standing::Holds => skipped.push(visit.held),
            Standing::Conflicts => proposals.push(visit.held),
            Standing::Changes => {
                let (leg, observations) = resolver.observations(visit.held.leg)?;
                let covering = grants
                    .iter()
                    .find(|g| covers(g, leg, &observations, latest.field));
                let Some(grant) = covering else {
                    proposals.push(visit.held);
                    continue;
                };
                let source = RuleSourceV1 {
                    rule,
                    version: latest.version,
                    grant: Some(grant.grant_id),
                };
                plan.push(assignment(latest, leg.id, &source)?);
                adopted.push(leg.id);
            }
        }
    }
    let plan = planned(state, records, plan, "Standing rule grant")?;
    Ok(RuleAdoptionV1 {
        plan,
        adopted,
        skipped,
        proposals,
    })
}

/// The assignment that sets `rule`'s value on `leg` from `source`: version
/// 1 and `Preserve`.
fn assignment(
    rule: &RuleDefinitionV1,
    leg: LegId,
    source: &RuleSourceV1,
) -> Result<AuthoritativeRecordV1, EngineError> {
    Ok(AuthoritativeRecordV1::OrganizationAssignment(
        OrganizationAssignmentV1 {
            id: assignment_id(rule.field, leg, source)?,
            schema_version: 1,
            version: 1,
            supersedes: None,
            field: rule.field,
            legs: vec![leg],
            value: Some(adoptable(rule.field, rule.adopted_value)),
            override_action: OverrideActionV1::Preserve,
            source: OrganizationSourceV1::Rule(source.clone()),
        },
    ))
}

/// A rule assignment's ID derives from its field, leg and source.
fn assignment_id(
    field: OrganizationFieldV1,
    leg: LegId,
    source: &RuleSourceV1,
) -> Result<AssignmentId, EngineError> {
    let bytes = serde_json::to_vec(&(field, leg, source))
        .map_err(|_| EngineError::refused("field").naming(leg))?;
    derived_id(b"currents/rule-assignment/v1\0", &bytes)
}

/// `records` as a plan after the organization rules accept them against
/// `next` and its assignments. It changes no accounting.
fn planned(
    state: &DomainState,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: Vec<AuthoritativeRecordV1>,
    reason: &str,
) -> Result<DecisionPlan, EngineError> {
    let mut next = next.clone();
    for record in &records {
        if let AuthoritativeRecordV1::OrganizationAssignment(a) = record {
            next.insert(a.id.into(), record.clone());
        }
    }
    crate::organization::validate(state, &next, &records)?;
    Ok(no_effect(records, reason))
}

fn no_effect(records: Vec<AuthoritativeRecordV1>, reason: &str) -> DecisionPlan {
    DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: reason.into(),
        }),
    }
}

/// The grants whose latest version is not revoked and names `version` of
/// `rule`, in record ID order.
fn active(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    rule: RuleId,
    version: u32,
) -> Vec<&RuleGrantV1> {
    let grants = records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::RuleGrant(g) => Some(g),
        _ => None,
    });
    let superseded: BTreeSet<RuleGrantId> = grants.clone().filter_map(|g| g.supersedes).collect();
    grants
        .filter(|g| {
            !superseded.contains(&g.id)
                && !g.revoked
                && g.rule_id == rule
                && g.rule_version == version
        })
        .collect()
}

/// Whether `grant` covers `field` on `leg`: the leg is on one of its
/// accounts, the field is one of its operation kinds, and one observation
/// the leg binds reports every condition exactly.
fn covers(
    grant: &RuleGrantV1,
    leg: &FinancialLegV1,
    observations: &[&ObservationVersionV1],
    field: OrganizationFieldV1,
) -> bool {
    grant.accounts.contains(&leg.account_id)
        && grant.operation_kinds.contains(&field)
        && reports(observations, &grant.conditions)
}

/// Whether one of `observations` reports every one of `fields` exactly. No
/// fields need no observation.
fn reports(observations: &[&ObservationVersionV1], fields: &[ReportedFieldV1]) -> bool {
    fields.is_empty()
        || observations
            .iter()
            .any(|o| fields.iter().all(|f| o.reported_fields.contains(f)))
}

/// Whether `fields` names each field once, with a known value.
fn exact(fields: &[ReportedFieldV1]) -> bool {
    let mut names = BTreeSet::new();
    fields
        .iter()
        .all(|f| names.insert(f.name.as_str()) && matches!(f.value, SourceValue::Known(_)))
}

/// Whether `items` is nonempty and holds no item twice.
fn distinct<T: PartialEq>(items: &[T]) -> bool {
    !items.is_empty()
        && items
            .iter()
            .enumerate()
            .all(|(at, item)| items.iter().position(|other| other == item) == Some(at))
}

/// The rules one rule version must meet against the records before it.
///
/// - Its ID is fresh.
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
    if records.contains_key(&rule.id.into()) {
        return Err(EngineError::refused("id").naming(rule.id));
    }
    match rule.supersedes {
        None if rule.version == 1 => {}
        Some(prior) => {
            let Some(AuthoritativeRecordV1::RuleDefinition(p)) = records.get(&prior.into()) else {
                return Err(EngineError::refused("supersedes").naming(prior));
            };
            let forked = records.values().any(|record| {
                matches!(record, AuthoritativeRecordV1::RuleDefinition(o) if o.supersedes == Some(prior))
            });
            if forked {
                return Err(EngineError::refused("supersedes").naming(prior));
            }
            if p.scope != rule.scope {
                return Err(EngineError::refused("scope").naming(prior));
            }
            if p.priority != rule.priority {
                return Err(EngineError::refused("priority").naming(prior));
            }
            if p.predicate != rule.predicate {
                return Err(EngineError::refused("predicate").naming(prior));
            }
            if p.field != rule.field {
                return Err(EngineError::refused("field").naming(prior));
            }
            if p.version.checked_add(1) != Some(rule.version) {
                return Err(EngineError::refused("version").naming(prior));
            }
        }
        None => return Err(EngineError::refused("version").naming(rule.id)),
    }
    if !exact(&rule.predicate) {
        return Err(EngineError::refused("predicate").naming(rule.id));
    }
    if !first_version(records, rule.adopted_value, kind_of(rule.field)) {
        return Err(EngineError::refused("adopted_value").naming(rule.adopted_value));
    }
    Ok(())
}

/// The rules one grant version must meet against `next`, the records after
/// its commit. `prior` holds the records before it.
///
/// - Its ID is fresh.
/// - A first version is version 1, is not revoked, and its grant ID is its
///   own record ID. It names a recorded version of a rule by the rule's ID,
///   at least one account and field, each once, and conditions that name
///   each field once with a known value.
/// - A revision is the next version of a grant version that no other record
///   supersedes and that is not revoked. It revokes the grant and keeps every
///   other field.
fn granted(
    prior: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    grant: &RuleGrantV1,
) -> Result<(), EngineError> {
    if prior.contains_key(&grant.id.into()) {
        return Err(EngineError::refused("id").naming(grant.id));
    }
    match grant.supersedes {
        None => {
            let rules = RuleIndex::new(next);
            if grant.version != 1 {
                return Err(EngineError::refused("version").naming(grant.id));
            }
            if grant.revoked {
                return Err(EngineError::refused("revoked").naming(grant.id));
            }
            if grant.grant_id != GrantId::from(grant.id) {
                return Err(EngineError::refused("grant_id").naming(grant.id));
            }
            if rules.family(grant.rule_id) != Some(grant.rule_id) {
                return Err(EngineError::refused("rule_id").naming(grant.id));
            }
            if !rules
                .versions
                .contains_key(&(grant.rule_id, grant.rule_version))
            {
                return Err(EngineError::refused("rule_version").naming(grant.id));
            }
            if !distinct(&grant.accounts) {
                return Err(EngineError::refused("accounts").naming(grant.id));
            }
            if !distinct(&grant.operation_kinds) {
                return Err(EngineError::refused("operation_kinds").naming(grant.id));
            }
            if !exact(&grant.conditions) {
                return Err(EngineError::refused("conditions").naming(grant.id));
            }
        }
        Some(supersedes) => {
            let Some(AuthoritativeRecordV1::RuleGrant(p)) = next.get(&supersedes.into()) else {
                return Err(EngineError::refused("supersedes").naming(supersedes));
            };
            let successors = next
                .values()
                .filter(|record| {
                    matches!(record, AuthoritativeRecordV1::RuleGrant(o) if o.supersedes == Some(supersedes))
                })
                .count();
            let revocation = RuleGrantV1 {
                id: grant.id,
                version: p
                    .version
                    .checked_add(1)
                    .ok_or_else(|| EngineError::refused("version").naming(grant.id))?,
                supersedes: Some(p.id),
                revoked: true,
                ..p.clone()
            };
            if successors != 1 || p.revoked {
                return Err(EngineError::refused("supersedes").naming(supersedes));
            }
            if *grant != revocation {
                return Err(EngineError::refused("revoked").naming(grant.id));
            }
        }
    }
    Ok(())
}

/// Replay accepts the rule records of one commit only as an engine planned
/// them. `state` is the prefix before the commit, `next` the records after
/// it and `records` the commit's new records.
///
/// - Each grant version meets `granted`.
/// - A rule version comes with exactly the plan `propose` gives for it
///   against the commit's other records.
/// - Rule assignments without a rule version are an adoption: the commit is
///   exactly the plan `adopt` gives for their rule against `state`, then its
///   manifest, so each names a grant active at the prior commit that covers
///   its leg.
/// - Each record's ID is fresh.
pub(crate) fn validate(
    state: &DomainState,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let prior = &state.records;
    let mut ruled = Vec::new();
    let mut ids = Vec::new();
    for record in records {
        let id: RecordId = match record {
            AuthoritativeRecordV1::RuleGrant(g) => g.id.into(),
            AuthoritativeRecordV1::RuleDefinition(r) => r.id.into(),
            AuthoritativeRecordV1::OrganizationAssignment(a)
                if matches!(a.source, OrganizationSourceV1::Rule(_)) =>
            {
                a.id.into()
            }
            _ => continue,
        };
        if prior.contains_key(&id) || ids.contains(&id) {
            return Err(EngineError::refused("id").naming(id));
        }
        ids.push(id);
        match record {
            AuthoritativeRecordV1::RuleGrant(g) => granted(prior, next, g)?,
            _ => ruled.push(record.clone()),
        }
    }
    match ruled.first() {
        None => Ok(()),
        Some(AuthoritativeRecordV1::RuleDefinition(rule)) => {
            // The prefix with the commit's other records.
            let mut base = state.clone();
            base.records = next.clone();
            for id in &ids {
                base.records.remove(id);
            }
            if propose(&base, rule)?.plan.records != ruled {
                return Err(EngineError::refused("id").naming(rule.id));
            }
            Ok(())
        }
        Some(AuthoritativeRecordV1::OrganizationAssignment(OrganizationAssignmentV1 {
            source:
                OrganizationSourceV1::Rule(RuleSourceV1 {
                    rule,
                    grant: Some(_),
                    ..
                }),
            ..
        })) => match records {
            [
                planned @ ..,
                AuthoritativeRecordV1::FrozenAccountingManifest(_),
            ] if adopt(state, *rule)?.plan.records == planned => Ok(()),
            _ => Err(EngineError::refused("records")),
        },
        Some(_) => Err(EngineError::refused("source")),
    }
}

/// Indexes of rule versions and rule assignments in one set of records.
pub(crate) struct RuleIndex<'a> {
    /// Each rule's latest version, by the rule's ID.
    latest: BTreeMap<RuleId, &'a RuleDefinitionV1>,
    /// Each version's rule ID.
    families: BTreeMap<RuleId, RuleId>,
    /// Each version's record ID, by rule ID and version.
    versions: BTreeMap<(RuleId, u32), RuleId>,
    /// Each current rule assignment, by leg, field and rule ID.
    adoptions: BTreeMap<(LegId, u8, RuleId), &'a OrganizationAssignmentV1>,
}

impl<'a> RuleIndex<'a> {
    pub(crate) fn new(records: &'a BTreeMap<RecordId, AuthoritativeRecordV1>) -> Self {
        let definitions: BTreeMap<RuleId, &RuleDefinitionV1> = records
            .values()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::RuleDefinition(r) => Some((r.id, r)),
                _ => None,
            })
            .collect();
        let mut superseded = BTreeSet::<RecordId>::new();
        for record in records.values() {
            match record {
                AuthoritativeRecordV1::RuleDefinition(r) => {
                    superseded.extend(r.supersedes.map(RecordId::from));
                }
                AuthoritativeRecordV1::OrganizationAssignment(a) => {
                    superseded.extend(a.supersedes.map(RecordId::from));
                }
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
            if !superseded.contains(&(*id).into()) {
                index.latest.insert(at.id, rule);
            }
        }
        for record in records.values() {
            if let AuthoritativeRecordV1::OrganizationAssignment(a) = record
                && let OrganizationSourceV1::Rule(source) = &a.source
                && !superseded.contains(&a.id.into())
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
    pub(crate) fn family(&self, id: RuleId) -> Option<RuleId> {
        self.families.get(&id).copied()
    }

    /// The latest version of `rule`, a rule's ID.
    pub(crate) fn latest(&self, rule: RuleId) -> Option<&'a RuleDefinitionV1> {
        self.latest.get(&rule).copied()
    }

    /// `rule`'s current assignment of `field` on `leg`.
    pub(crate) fn adopted(
        &self,
        rule: RuleId,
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
    reports(observations, &rule.predicate)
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
    let rules: Vec<(&RuleId, &&RuleDefinitionV1)> = resolver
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
                return Err(EngineError::refused("source").naming(a.id));
            };
            let version = resolver
                .rules
                .versions
                .get(&(*rule, source.version))
                .ok_or_else(|| EngineError::refused("source").naming(a.id))?;
            let value = a
                .value
                .clone()
                .ok_or_else(|| EngineError::refused("value").naming(a.id))?;
            candidates.push((latest.priority, value, vec![a.id.into(), (*version).into()]));
        } else if matched(record, &observations, latest) {
            let value = adoptable(field, latest.adopted_value);
            candidates.push((latest.priority, value, vec![latest.id.into()]));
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
