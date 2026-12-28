//! C10 organization rules: owner rule versions, their bulk application, and
//! adoption under an owner's standing grant.
//!
//! A rule version is a `RuleDefinitionV1` revision on the shared revision
//! shape, and a rule's ID is its identity. Applying a version previews every
//! leg it matches. Its plan holds the version and
//! one assignment, sourced from that version, on each leg whose field it
//! changes. Replay recomputes the plan and accepts exactly it.
//!
//! A standing grant is a `RuleGrantV1` for one exact rule version. The
//! internal evaluator's `adopt` visits only the legs it is given, such as a
//! commit's new legs. On each one an active grant for the rule's current
//! version covers, it sets the rule's value, naming the grant. Every other
//! leg the rule would change goes back to the owner as a proposal. Replay
//! recomputes the adoption for the legs the commit names against the prior
//! commit and accepts exactly it.
//!
//! A client lists the current revision of each rule or each grant, one page
//! at a time under the C09 paging rules.
use crate::dependencies::stale;
use crate::history::paged;
use crate::organization::{
    ResolvedFieldV1, Resolver, adoptable, first_version, next_revision, resolved, revised,
};
use crate::paging::{Listing, Pager};
use crate::planning::current;
use crate::reconciliation::derived_id;
use crate::replay::{Overlay, both, written};
use currents_types::{
    errors::EngineError,
    evidence::{ObservationVersionV1, ReportedFieldV1},
    ids::{AssignmentId, LegId, ObservationId, RecordId, RuleId},
    ledger::FinancialLegV1,
    organization::{
        AssignedValueV1, OrganizationAssignmentV1, OrganizationFieldV1, OrganizationSourceV1,
        OrganizationTierV1, OverrideActionV1, RuleDefinitionV1, RuleGrantV1, RuleScopeV1,
        RuleSourceV1, RulesListingV1, RulesPageV1, ValueChangeV1,
    },
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::{DomainState, Records, Transition},
    time::{ReadBasis, SourceValue},
};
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
/// owner's standing grants. It visits each leg it is given that the version
/// matches and the rule has adopted no value on. Each list is in leg ID
/// order.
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
        let records = vec![AuthoritativeRecordV1::RuleGrant(grant.clone())];
        let written = written(&records);
        granted(
            state.records().into(),
            Overlay::new(state.records(), &written),
            grant,
        )?;
        Ok(no_effect(records, "Rule grant"))
    }

    /// The identity of each rule with a current version, in ID order: the
    /// rules the internal evaluator visits after an owner commit that
    /// writes legs.
    pub fn rules(state: &DomainState) -> Vec<RuleId> {
        let rules = state.records().of::<RuleDefinitionV1>();
        let identities: BTreeSet<RuleId> = rules.map(|r| r.revision.identity).collect();
        identities.into_iter().collect()
    }

    /// One page of what `listing` lists in `state`, starting after `cursor`:
    /// the current revision of each rule or each grant, sorted by identity.
    /// A revoked grant lists its revoking revision. Only the vector
    /// `listing` names holds items. A basis other than `state`'s commit is
    /// stale, and a cursor that another basis or listing issued is refused
    /// on `page_cursor`.
    pub fn list(
        state: &DomainState,
        basis: &ReadBasis,
        listing: RulesListingV1,
        cursor: Option<&str>,
    ) -> Result<RulesPageV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(stale());
        }
        let pager = |listing| Pager::new(listing, basis, &serde_json::Value::Null);
        let mut page = RulesPageV1 {
            rules: vec![],
            grants: vec![],
            next_cursor: None,
        };
        page.next_cursor = match listing {
            RulesListingV1::Rules => {
                let found = current::<RuleDefinitionV1>(state);
                let (items, next) = paged(&pager(Listing::Rules)?, cursor, found)?;
                page.rules = items;
                next
            }
            RulesListingV1::Grants => {
                let found = current::<RuleGrantV1>(state);
                let (items, next) = paged(&pager(Listing::Grants)?, cursor, found)?;
                page.grants = items;
                next
            }
        };
        Ok(page)
    }

    /// Adopt the latest version of `rule`, a rule's ID, on `legs` under the
    /// active grants. The internal evaluator passes the legs one commit
    /// wrote, so each run visits only those. Only the service's internal
    /// evaluator calls this; an owner change can never claim a grant.
    pub fn adopt(
        state: &DomainState,
        rule: RuleId,
        legs: &[LegId],
    ) -> Result<RuleAdoptionV1, EngineError> {
        adopt(state, rule, legs)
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

/// Each of `legs`, given in leg ID order, that `rule`, a version of rule
/// `family` in the resolver's records, visits: each leg it matches and each
/// leg the rule adopted a value on, even one a source revision no longer
/// matches, but never a leg a correction retired.
fn visit(
    state: &DomainState,
    resolver: &Resolver,
    rule: &RuleDefinitionV1,
    family: RuleId,
    legs: impl IntoIterator<Item = LegId>,
) -> Result<Vec<Visit>, EngineError> {
    let tier = tier_of(&rule.scope);
    let value = adoptable(rule.field, rule.adopted_value);
    let mut visits = Vec::new();
    for leg in legs {
        // No value can be set on a leg a correction retired.
        if crate::dependents::retired(state, leg) {
            continue;
        }
        let adopted = resolver.adopted(family, leg, rule.field);
        if adopted.is_none() && !resolver.matches(leg, rule)? {
            continue;
        }
        let held = resolver.resolve(leg, rule.field)?;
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
            if prior.change.value() == Some(&value) {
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
            held: HeldLegV1 { leg, held },
            adopted: adopted.is_some(),
            standing,
        });
    }
    Ok(visits)
}

/// The legs `visit` must see for `rule`, in leg ID order: each leg in the
/// rule's scope that binds an observation with a version that reports every
/// predicate field, or with no predicate, every leg in the scope. A leg an
/// earlier version of the rule set a value on matched then, and a revision
/// keeps the scope and predicate, so the reach holds it too. `visit` tests
/// the predicate against each observation's current version, so it passes
/// over a leg only an older observation version matched and the rule never
/// set. The cost grows with the legs the rule may match, not with every leg
/// in the records.
fn reach(records: &Records, rule: &RuleDefinitionV1) -> BTreeSet<LegId> {
    if rule.predicate.is_empty() {
        return match rule.scope {
            RuleScopeV1::Account(account) => records.legs_on(account).map(|l| l.id).collect(),
            RuleScopeV1::Dataset => records.of::<FinancialLegV1>().map(|l| l.id).collect(),
        };
    }
    let mut legs = BTreeSet::new();
    let observations: BTreeSet<ObservationId> = records
        .reporting(&rule.predicate)
        .map(|o| o.revision.identity)
        .collect();
    for observation in observations {
        for version in records.revisions(observation) {
            let bound = records
                .allocating(version.id)
                .filter(|leg| match rule.scope {
                    RuleScopeV1::Account(account) => leg.account_id == account,
                    RuleScopeV1::Dataset => true,
                });
            legs.extend(bound.map(|leg| leg.id));
        }
    }
    legs
}

fn propose(state: &DomainState, rule: &RuleDefinitionV1) -> Result<RulePreviewV1, EngineError> {
    let records = state.records();
    definition(records, rule)?;
    let defined = AuthoritativeRecordV1::RuleDefinition(rule.clone());
    let written = written(std::slice::from_ref(&defined));
    let next = Overlay::new(records, &written);
    let resolver = Resolver::new(next);
    let source = RuleSourceV1 {
        rule: rule.revision.identity,
        version: rule.revision.version,
        grant: None,
    };
    let mut plan = vec![defined];
    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    let mut conflicts = Vec::new();
    // The rule version adds no leg, observation or assignment, so the
    // state's records give its reach.
    let legs = reach(records, rule);
    for visit in visit(state, &resolver, rule, source.rule, legs)? {
        match visit.standing {
            Standing::Changes => {
                plan.push(assignment(rule, visit.held.leg, &source)?);
                changed.push(visit.held.leg);
            }
            Standing::Holds => skipped.push(visit.held),
            Standing::Conflicts => conflicts.push(visit.held),
        }
    }
    let plan = planned(state, plan, "Organization rule")?;
    Ok(RulePreviewV1 {
        plan,
        changed,
        skipped,
        conflicts,
    })
}

fn adopt(state: &DomainState, rule: RuleId, legs: &[LegId]) -> Result<RuleAdoptionV1, EngineError> {
    let records = state.records();
    let resolver = Resolver::new(records.into());
    let latest = records
        .current(rule)
        .ok_or_else(|| EngineError::refused("rule_id").naming(rule))?;
    let grants = active(records, rule, latest.revision.version);
    let mut plan = Vec::new();
    let mut adopted = Vec::new();
    let mut skipped = Vec::new();
    let mut proposals = Vec::new();
    let legs: BTreeSet<LegId> = legs.iter().copied().collect();
    for visit in visit(state, &resolver, latest, rule, legs)? {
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
                    version: latest.revision.version,
                    grant: Some(grant.id),
                };
                plan.push(assignment(latest, leg.id, &source)?);
                adopted.push(leg.id);
            }
        }
    }
    let plan = planned(state, plan, "Standing rule grant")?;
    Ok(RuleAdoptionV1 {
        plan,
        adopted,
        skipped,
        proposals,
    })
}

/// The assignment that sets `rule`'s value on `leg` from `source`: a first
/// revision and `Preserve`.
fn assignment(
    rule: &RuleDefinitionV1,
    leg: LegId,
    source: &RuleSourceV1,
) -> Result<AuthoritativeRecordV1, EngineError> {
    let id = assignment_id(rule.field, leg, source)?;
    Ok(AuthoritativeRecordV1::OrganizationAssignment(
        OrganizationAssignmentV1 {
            id,
            revision: next_revision(id, None)?,
            field: rule.field,
            legs: vec![leg],
            change: ValueChangeV1::Set {
                value: adoptable(rule.field, rule.adopted_value),
                action: OverrideActionV1::Preserve,
            },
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
/// `state` and the records themselves. It changes no accounting.
fn planned(
    state: &DomainState,
    records: Vec<AuthoritativeRecordV1>,
    reason: &str,
) -> Result<DecisionPlan, EngineError> {
    let written = written(&records);
    crate::organization::validate(state, Overlay::new(state.records(), &written), &records)?;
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

/// The grants that name `version` of `rule` and that no revision revokes:
/// first revisions that are still their grant's current revision, in record
/// ID order.
fn active(records: &Records, rule: RuleId, version: u32) -> Vec<&RuleGrantV1> {
    records
        .of::<RuleGrantV1>()
        .filter(|g| {
            g.rule_id == rule
                && g.rule_version == version
                && g.revision.prior.is_none()
                && records.current(g.id).is_some_and(|c| c.id == g.id)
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
/// - Its ID is fresh, and it is on the shared revision shape, as `revised`
///   checks.
/// - A later revision follows its rule's current revision and changes only
///   the adopted value: it keeps the scope, priority, predicate and field. So
///   a revision can change only the legs its predecessor matched, which its
///   preview visits. A rule with another predicate or priority is a new rule.
/// - Its value is the first version of a definition of the field's kind.
/// - Its predicate names each field once, with a known value.
fn definition(records: &Records, rule: &RuleDefinitionV1) -> Result<(), EngineError> {
    if records.contains_key(&rule.id.into()) {
        return Err(EngineError::refused("id").naming(rule.id));
    }
    if let Some(p) = revised(records.into(), rule.id, &rule.revision)? {
        let prior = p.id;
        if records.current(rule.revision.identity).map(|c| c.id) != Some(prior) {
            return Err(EngineError::refused("revision").naming(rule.id));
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
    }
    if !exact(&rule.predicate) {
        return Err(EngineError::refused("predicate").naming(rule.id));
    }
    if !first_version(records.into(), rule.adopted_value, rule.field) {
        return Err(EngineError::refused("adopted_value").naming(rule.adopted_value));
    }
    Ok(())
}

/// The rules one grant version must meet against `next`, the records after
/// its commit. `prior` holds the records before it.
///
/// - Its ID is fresh, and it is on the shared revision shape, as `revised`
///   checks.
/// - A first revision names a recorded version of a rule by the rule's
///   identity, at least one account and field, each once, and conditions
///   that name each field once with a known value.
/// - A later revision revokes the grant: it follows the first revision,
///   which no other revision follows, and keeps every other field.
fn granted(prior: Overlay<'_>, next: Overlay<'_>, grant: &RuleGrantV1) -> Result<(), EngineError> {
    if prior.contains_key(&grant.id.into()) {
        return Err(EngineError::refused("id").naming(grant.id));
    }
    match revised(next, grant.id, &grant.revision)? {
        None => {
            let rules = RuleIndex::new(next);
            if rules.latest(grant.rule_id).is_none() {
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
        Some(p) => {
            let successors = next
                .of::<RuleGrantV1>()
                .filter(|o| o.revision.prior == Some(p.id))
                .count();
            let revocation = RuleGrantV1 {
                id: grant.id,
                revision: grant.revision,
                ..p.clone()
            };
            if successors != 1 || p.revision.prior.is_some() || *grant != revocation {
                return Err(EngineError::refused("revision").naming(grant.id));
            }
        }
    }
    Ok(())
}

/// Replay accepts the rule records of one commit only as an engine planned
/// them. `transition` turns between the projections before and after the
/// commit, and `records` are the commit's new records.
///
/// - Each grant version meets `granted`.
/// - A rule version comes with exactly the plan `propose` gives for it
///   against the commit's other records.
/// - Rule assignments without a rule version are an adoption: the commit is
///   exactly the plan `adopt` gives for their rule and legs against the
///   prior projection, then its manifest, so each names a grant active at
///   the prior commit that covers its leg.
/// - Each record's ID is fresh.
pub(crate) fn validate(
    transition: &mut Transition,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let (prior, next) = both(transition);
    let next = next.records().into();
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
            let preview = transition.without(&ids, |base| propose(base, rule))?;
            if preview.plan.records != ruled {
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
        })) => {
            let legs: Vec<LegId> = ruled
                .iter()
                .filter_map(|record| match record {
                    AuthoritativeRecordV1::OrganizationAssignment(a) => Some(&a.legs),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect();
            match records {
                [
                    planned @ ..,
                    AuthoritativeRecordV1::FrozenAccountingManifest(_),
                ] if adopt(transition.prior(), *rule, &legs)?.plan.records == planned => Ok(()),
                _ => Err(EngineError::refused("records")),
            }
        }
        Some(_) => Err(EngineError::refused("source")),
    }
}

/// Indexes of rule versions in one set of records.
pub(crate) struct RuleIndex<'a> {
    /// Each rule's current version, by the rule's identity.
    latest: BTreeMap<RuleId, &'a RuleDefinitionV1>,
    /// Each version's record ID, by rule identity and version.
    versions: BTreeMap<(RuleId, u32), RuleId>,
}

impl<'a> RuleIndex<'a> {
    pub(crate) fn new(records: Overlay<'a>) -> Self {
        let definitions = records.of::<RuleDefinitionV1>();
        let superseded: BTreeSet<RuleId> = definitions
            .clone()
            .filter_map(|r| r.revision.prior)
            .collect();
        let mut index = Self {
            latest: BTreeMap::new(),
            versions: BTreeMap::new(),
        };
        for rule in definitions {
            let identity = rule.revision.identity;
            index
                .versions
                .insert((identity, rule.revision.version), rule.id);
            if !superseded.contains(&rule.id) {
                index.latest.insert(identity, rule);
            }
        }
        index
    }

    /// The current version of `rule`, a rule's identity.
    pub(crate) fn latest(&self, rule: RuleId) -> Option<&'a RuleDefinitionV1> {
        self.latest.get(&rule).copied()
    }
}

impl<'a> Resolver<'a> {
    /// `rule`'s current assignment of `field` on `leg`.
    pub(crate) fn adopted(
        &self,
        rule: RuleId,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<&'a OrganizationAssignmentV1> {
        let current = self.holding.current(leg, field);
        current.into_iter().rev().find(
            |a| matches!(&a.source, OrganizationSourceV1::Rule(source) if source.rule == rule),
        )
    }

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
        if let Some(a) = resolver.adopted(*rule, leg, field) {
            let OrganizationSourceV1::Rule(source) = &a.source else {
                return Err(EngineError::refused("source").naming(a.id));
            };
            let version = resolver
                .rules
                .versions
                .get(&(*rule, source.version))
                .ok_or_else(|| EngineError::refused("source").naming(a.id))?;
            let value = a
                .change
                .value()
                .cloned()
                .ok_or_else(|| EngineError::refused("change").naming(a.id))?;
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
