//! C10 owner organization: versioned definitions, notes and leg values.
//!
//! Definitions (party, alias, category, tag) and notes are
//! `OrganizationRecordV1` versions. A party, category or tag value on a leg is
//! an `OrganizationAssignmentV1` version: one definition, a set of tags, or a
//! split of the leg's amount among categories. An edit appends the next
//! version and never changes an earlier one. `validate` holds every rule; the
//! engine and replay both apply it, so replay accepts exactly what the engine
//! can plan.
use crate::reconciliation::derived_id;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct OrganizationEngine;

/// One owner change: definitions and notes to create or revise, then values
/// to set, replace or clear on legs. `authority` and `grant` are the
/// provenance the caller claims. Only the owner, with no grant, can make a
/// change; standing-rule authority belongs to the internal rule evaluator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizationChangeV1 {
    pub records: Vec<OrganizationRecordV1>,
    pub values: Vec<LegValueRequestV1>,
    pub authority: AuthorityKind,
    pub grant: Option<GrantId>,
}

/// The owner's value for one field on listed legs. `value` is `None` exactly
/// when `action` is `Clear`. `adopts` names the proposal the owner adopts,
/// which suggested `value` on every listed leg; the assignments' source then
/// names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegValueRequestV1 {
    pub field: OrganizationFieldV1,
    pub legs: Vec<LegId>,
    pub value: Option<LegValueV1>,
    pub action: OverrideActionV1,
    pub adopts: Option<ProposalId>,
}

/// A value the owner asks each listed leg to hold. The engine finds a split's
/// portions from each leg's own amount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegValueV1 {
    /// A party's or category's first version.
    Definition(OrganizationId),
    /// Tag first versions, in any order.
    Tags(Vec<OrganizationId>),
    /// Each category's exact portion of the leg's signed amount.
    Amounts(Vec<CategoryPortionV1>),
    /// Each category's weight. Portions round to the unit's scale by the
    /// largest remainder.
    Ratios(Vec<CategoryRatioV1>),
}

/// The legs a category or tag selects, in leg ID order, and the exact total
/// per unit, in unit ID order, of their amounts or matching portions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionV1 {
    pub legs: Vec<LegId>,
    pub totals: Vec<Amount>,
}

/// The plan for one change, the legs `Preserve` left alone because they
/// already hold an owner or rule value, and the legs whose resolved party the
/// change alters.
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
    /// The leg's tags, a set sorted by ID.
    Tags {
        tier: OrganizationTierV1,
        tags: Vec<OrganizationId>,
        sources: Vec<RecordId>,
    },
    /// The leg's amount split among categories, sorted by category.
    Split {
        tier: OrganizationTierV1,
        portions: Vec<CategoryPortionV1>,
        sources: Vec<RecordId>,
    },
    Unknown,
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
pub(crate) fn assignment_id(
    field: OrganizationFieldV1,
    leg: LegId,
    supersedes: Option<AssignmentId>,
) -> Result<AssignmentId, EngineError> {
    let bytes = serde_json::to_vec(&(field, leg, supersedes))
        .map_err(|_| EngineError::refused("field").naming(leg))?;
    derived_id(b"currents/organization-assignment/v1\0", &bytes)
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
            return Err(EngineError::refused("values"));
        }
        if change.authority != AuthorityKind::Owner {
            return Err(EngineError::refused("authority"));
        }
        if change.grant.is_some() {
            return Err(EngineError::refused("grant"));
        }
        let resolver = Resolver::new(&state.records);
        let mut records: Vec<AuthoritativeRecordV1> = change
            .records
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Organization)
            .collect();
        let mut skipped = Vec::new();
        for request in &change.values {
            let mut seen = BTreeSet::new();
            if request.legs.is_empty() || !request.legs.iter().all(|leg| seen.insert(*leg)) {
                return Err(EngineError::refused("values.legs"));
            }
            if (request.action == OverrideActionV1::Clear) != request.value.is_none() {
                return Err(EngineError::refused("values.value"));
            }
            for &leg in &request.legs {
                let prior = state.owner_assignment(leg, request.field);
                let held = prior.is_some_and(|a| a.value.is_some());
                match request.action {
                    OverrideActionV1::Preserve
                        if held || rule_held(&resolver, leg, request.field)? =>
                    {
                        skipped.push(leg);
                        continue;
                    }
                    // There is no value to release.
                    OverrideActionV1::Clear if !held => {
                        return Err(EngineError::refused("values.action").naming(leg));
                    }
                    _ => {}
                }
                let supersedes = prior.map(|a| a.id);
                let version = match prior {
                    None => 1,
                    Some(a) => a
                        .version
                        .checked_add(1)
                        .ok_or_else(|| EngineError::refused("values.legs").naming(leg))?,
                };
                let value = match &request.value {
                    None => None,
                    Some(value) => Some(assigned(&state.records, leg, value)?),
                };
                records.push(AuthoritativeRecordV1::OrganizationAssignment(
                    OrganizationAssignmentV1 {
                        id: assignment_id(request.field, leg, supersedes)?,
                        schema_version: 1,
                        version,
                        supersedes,
                        field: request.field,
                        legs: vec![leg],
                        value,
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
        validate(state, &next, &records)?;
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

    /// The legs whose resolved value falls under `definition`, a category's
    /// or tag's first version, or under any definition beneath it. A leg
    /// counts once, with its whole amount, or for a split, with the sum of
    /// its portions under `definition`.
    pub fn select(
        state: &DomainState,
        definition: OrganizationId,
    ) -> Result<SelectionV1, EngineError> {
        let records = &state.records;
        let field = match organization(records, definition) {
            Some(o) if o.supersedes.is_none() && o.kind == OrganizationKind::Category => {
                OrganizationFieldV1::Category
            }
            Some(o) if o.supersedes.is_none() && o.kind == OrganizationKind::Tag => {
                OrganizationFieldV1::Tag
            }
            _ => return Err(EngineError::refused("definition").naming(definition)),
        };
        let under = descendants(records, definition);
        let resolver = Resolver::new(records);
        let mut legs = Vec::new();
        let mut totals: BTreeMap<UnitId, Amount> = BTreeMap::new();
        for record in records.values() {
            let AuthoritativeRecordV1::FinancialLeg(leg) = record else {
                continue;
            };
            let matched = match resolver.resolve(leg.id, field)? {
                ResolvedFieldV1::Known {
                    value: OrganizationValueV1::Reference(value),
                    ..
                } if under.contains(&value) => Some(leg.movement),
                ResolvedFieldV1::Tags { tags, .. } if tags.iter().any(|t| under.contains(t)) => {
                    Some(leg.movement)
                }
                ResolvedFieldV1::Split { portions, .. } => {
                    let mut sum = None;
                    for portion in portions.iter().filter(|p| under.contains(&p.category)) {
                        sum = Some(match sum {
                            None => portion.amount,
                            Some(sum) => portion.amount.checked_add(&sum)?,
                        });
                    }
                    sum
                }
                _ => None,
            };
            if let Some(amount) = matched {
                legs.push(leg.id);
                let total = match totals.get(&amount.unit_id) {
                    None => amount,
                    Some(total) => total.checked_add(&amount)?,
                };
                totals.insert(amount.unit_id, total);
            }
        }
        Ok(SelectionV1 {
            legs,
            totals: totals
                .into_values()
                .map(Amount::normalized)
                .collect::<Result<_, _>>()?,
        })
    }
}

/// The value an assignment on `leg` stores for `value`. Tags and a split's
/// categories are sorted; `validate` refuses a duplicate.
fn assigned(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    leg: LegId,
    value: &LegValueV1,
) -> Result<AssignedValueV1, EngineError> {
    Ok(match value {
        LegValueV1::Definition(id) => AssignedValueV1::Definition(*id),
        LegValueV1::Tags(tags) => {
            let mut tags = tags.clone();
            tags.sort();
            AssignedValueV1::Tags(tags)
        }
        LegValueV1::Amounts(portions) => {
            let (amount, _) = leg_amount(records, leg, "values.legs")?;
            let mut portions = portions
                .iter()
                .map(|p| {
                    Ok(CategoryPortionV1 {
                        category: p.category,
                        amount: p.amount.normalized()?,
                    })
                })
                .collect::<Result<Vec<_>, EngineError>>()?;
            portions.sort_by_key(|p| p.category);
            AssignedValueV1::Split(CategorySplitV1 {
                portions,
                ratios: vec![],
                remainder: Amount::new(0, 0, amount.unit_id)?,
                rule: SplitRuleV1::ExactAmounts,
            })
        }
        LegValueV1::Ratios(ratios) => {
            let (amount, exponent) = leg_amount(records, leg, "values.legs")?;
            let mut ratios = ratios.clone();
            ratios.sort_by_key(|r| r.category);
            AssignedValueV1::Split(by_ratio(amount, exponent, ratios, "values.value")?)
        }
    })
}

/// A leg's signed amount and its unit's scale.
fn leg_amount(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    leg: LegId,
    field: &'static str,
) -> Result<(Amount, u8), EngineError> {
    let Some(AuthoritativeRecordV1::FinancialLeg(record)) = records.get(&leg.into()) else {
        return Err(EngineError::refused(field).naming(leg));
    };
    let unit = crate::catalog::unit_in(records, record.movement.unit_id)?;
    Ok((record.movement, unit.exponent))
}

/// `amount` split by `ratios`, in category order. Each share rounds toward
/// zero at scale `exponent`; the remainder goes one smallest unit at a time
/// to the largest fractional remainders, and a stable sort leaves ties in
/// category order.
fn by_ratio(
    amount: Amount,
    exponent: u8,
    ratios: Vec<CategoryRatioV1>,
    field: &'static str,
) -> Result<CategorySplitV1, EngineError> {
    let total = amount.checked_rescale(exponent)?;
    let sign = total.coefficient.signum();
    let magnitude = total
        .coefficient
        .checked_abs()
        .ok_or_else(|| EngineError::refused(field))?;
    let weights = ratios
        .iter()
        .try_fold(0i128, |sum, r| sum.checked_add(i128::from(r.weight)))
        .ok_or_else(|| EngineError::refused(field))?;
    // Each share's whole smallest units and its fraction over `weights`.
    let mut shares = Vec::with_capacity(ratios.len());
    for ratio in &ratios {
        let exact = magnitude
            .checked_mul(i128::from(ratio.weight))
            .ok_or_else(|| EngineError::refused(field))?;
        let whole = exact
            .checked_div(weights)
            .ok_or_else(|| EngineError::refused(field))?;
        let fraction = exact
            .checked_rem(weights)
            .ok_or_else(|| EngineError::refused(field))?;
        shares.push((whole, fraction));
    }
    let allotted = shares
        .iter()
        .try_fold(0i128, |sum, (whole, _)| sum.checked_add(*whole))
        .ok_or_else(|| EngineError::refused(field))?;
    let left = magnitude
        .checked_sub(allotted)
        .ok_or_else(|| EngineError::refused(field))?;
    let mut order: Vec<usize> = (0..shares.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(shares.get(i).map(|s| s.1)));
    let extra: BTreeSet<usize> = order
        .into_iter()
        .take(usize::try_from(left).map_err(|_| EngineError::refused(field))?)
        .collect();
    let signed = |units: i128| -> Result<Amount, EngineError> {
        let coefficient = units
            .checked_mul(sign)
            .ok_or_else(|| EngineError::refused(field))?;
        Amount::new(coefficient, exponent, amount.unit_id)?.normalized()
    };
    let mut portions = Vec::with_capacity(ratios.len());
    for (i, (ratio, (whole, _))) in ratios.iter().zip(shares).enumerate() {
        let units = if extra.contains(&i) {
            whole
                .checked_add(1)
                .ok_or_else(|| EngineError::refused(field))?
        } else {
            whole
        };
        portions.push(CategoryPortionV1 {
            category: ratio.category,
            amount: signed(units)?,
        });
    }
    Ok(CategorySplitV1 {
        portions,
        ratios,
        remainder: signed(left)?,
        rule: SplitRuleV1::LargestRemainder,
    })
}

/// `root` and every definition whose parent chain, read through each
/// definition's latest version, reaches it, by first version.
fn descendants(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    root: OrganizationId,
) -> BTreeSet<OrganizationId> {
    let definitions: Vec<&OrganizationRecordV1> = records
        .values()
        .filter_map(|record| match record {
            AuthoritativeRecordV1::Organization(o) => Some(o),
            _ => None,
        })
        .collect();
    let superseded: BTreeSet<OrganizationId> =
        definitions.iter().filter_map(|o| o.supersedes).collect();
    // Each definition's latest parent, keyed by its first version.
    let mut parents = BTreeMap::new();
    for latest in definitions.iter().filter(|o| !superseded.contains(&o.id)) {
        let mut first = *latest;
        for _ in 0..definitions.len() {
            match first
                .supersedes
                .and_then(|prior| organization(records, prior))
            {
                Some(prior) => first = prior,
                None => break,
            }
        }
        if let Some(parent) = latest.parent {
            parents.insert(first.id, parent);
        }
    }
    let mut under = BTreeSet::from([root]);
    loop {
        let found = under.len();
        for (child, parent) in &parents {
            if under.contains(parent) {
                under.insert(*child);
            }
        }
        if under.len() == found {
            return under;
        }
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
    revisions: BTreeMap<ObservationId, Vec<ObservationId>>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(records: &'a BTreeMap<RecordId, AuthoritativeRecordV1>) -> Self {
        let mut superseded = BTreeSet::<RecordId>::new();
        let mut revisions: BTreeMap<ObservationId, Vec<ObservationId>> = BTreeMap::new();
        for record in records.values() {
            match record {
                AuthoritativeRecordV1::Organization(o) => {
                    superseded.extend(o.supersedes.map(RecordId::from));
                }
                AuthoritativeRecordV1::OrganizationAssignment(a) => {
                    superseded.extend(a.supersedes.map(RecordId::from));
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
            if a.source.is_owner() && !superseded.contains(&a.id.into()) {
                for leg in &a.legs {
                    owner.insert((*leg, a.field as u8), a);
                }
            }
        }
        let mut aliases: BTreeMap<&str, Vec<&OrganizationRecordV1>> = BTreeMap::new();
        for record in records.values() {
            if let AuthoritativeRecordV1::Organization(o) = record
                && o.kind == OrganizationKind::Alias
                && !superseded.contains(&o.id.into())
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
            .and_then(|a| Some((a.id, a.value.as_ref()?)));
        if let Some((record, value)) = owned {
            return Ok(resolved(
                OrganizationTierV1::Owner,
                value,
                vec![record.into()],
            ));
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
        let Some(AuthoritativeRecordV1::FinancialLeg(record)) = self.records.get(&leg.into())
        else {
            return Err(EngineError::refused("legs").naming(leg));
        };
        let bound: BTreeSet<ObservationId> =
            record.allocations.iter().map(|a| a.observation).collect();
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
                        let party = alias
                            .parent
                            .ok_or_else(|| EngineError::refused("parent").naming(alias.id))?;
                        propose(
                            OrganizationValueV1::Reference(party),
                            &[observation.id.into(), alias.id.into()],
                        );
                    }
                }
                OrganizationFieldV1::Category => {
                    if let Some(text) = reported("category") {
                        propose(
                            OrganizationValueV1::Text(text.into()),
                            &[observation.id.into()],
                        );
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
    fn latest(&self, id: ObservationId) -> Result<&'a ObservationVersionV1, EngineError> {
        let mut current = id;
        let mut seen = BTreeSet::from([current]);
        loop {
            match self.revisions.get(&current).map(Vec::as_slice) {
                None => break,
                Some([next]) if seen.insert(*next) => current = *next,
                // A fork or a cycle has no latest version.
                Some(_) => return Err(EngineError::refused("prior_version").naming(current)),
            }
        }
        match self.records.get(&current.into()) {
            Some(AuthoritativeRecordV1::ObservationVersion(o)) => Ok(o),
            _ => Err(EngineError::refused("prior_version").naming(current)),
        }
    }
}

/// Whether a rule tier holds a value for `field` on `leg`: one the rule
/// adopted, or one its matching version sets. An owner `Preserve` leaves the
/// leg alone, as it does an owner value.
fn rule_held(
    resolver: &Resolver,
    leg: LegId,
    field: OrganizationFieldV1,
) -> Result<bool, EngineError> {
    Ok(match resolver.resolve(leg, field)? {
        ResolvedFieldV1::Known { tier, .. }
        | ResolvedFieldV1::Tags { tier, .. }
        | ResolvedFieldV1::Split { tier, .. } => matches!(
            tier,
            OrganizationTierV1::AccountRule | OrganizationTierV1::DatasetRule
        ),
        ResolvedFieldV1::Conflict { .. } | ResolvedFieldV1::Unknown => false,
    })
}

fn id_of(record: &AuthoritativeRecordV1) -> Option<RecordId> {
    match record {
        AuthoritativeRecordV1::Organization(o) => Some(o.id.into()),
        AuthoritativeRecordV1::OrganizationAssignment(a) => Some(a.id.into()),
        _ => None,
    }
}

fn organization(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    id: OrganizationId,
) -> Option<&OrganizationRecordV1> {
    match records.get(&id.into()) {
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
    value: OrganizationId,
) -> bool {
    first_version(records, value, kind_of(field))
}

/// The value an assignment holds when it adopts `value` suggested for
/// `field`: a set of that one tag, or that definition.
pub(crate) fn adoptable(field: OrganizationFieldV1, value: OrganizationId) -> AssignedValueV1 {
    match field {
        OrganizationFieldV1::Tag => AssignedValueV1::Tags(vec![value]),
        OrganizationFieldV1::Party | OrganizationFieldV1::Category => {
            AssignedValueV1::Definition(value)
        }
    }
}

/// The resolved field for `value`, held in `tier` and coming from `sources`.
pub(crate) fn resolved(
    tier: OrganizationTierV1,
    value: &AssignedValueV1,
    sources: Vec<RecordId>,
) -> ResolvedFieldV1 {
    match value {
        AssignedValueV1::Definition(value) => ResolvedFieldV1::Known {
            tier,
            value: OrganizationValueV1::Reference(*value),
            sources,
        },
        AssignedValueV1::Tags(tags) => ResolvedFieldV1::Tags {
            tier,
            tags: tags.clone(),
            sources,
        },
        AssignedValueV1::Split(split) => ResolvedFieldV1::Split {
            tier,
            portions: split.portions.clone(),
            sources,
        },
    }
}

/// A definition's first version, which values and parents name.
pub(crate) fn first_version(
    records: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    id: OrganizationId,
    kind: OrganizationKind,
) -> bool {
    organization(records, id).is_some_and(|o| o.supersedes.is_none() && o.kind == kind)
}

/// Each version's one successor. A second successor of one version is a fork.
fn successors<T: Id + Into<RecordId>>(
    versions: impl Iterator<Item = (T, Option<T>)>,
) -> Result<BTreeMap<T, T>, EngineError> {
    let mut found = BTreeMap::new();
    for (id, supersedes) in versions {
        if let Some(prior) = supersedes
            && found.insert(prior, id).is_some()
        {
            return Err(EngineError::refused("supersedes").naming(id));
        }
    }
    Ok(found)
}

/// Check every organization record and assignment in `records`, the new
/// records of one commit, against `next`, the records after that commit.
/// `state` is the prefix before it.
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
///   no value and supersedes a version that holds one; any other action holds
///   a value `holdable` accepts, and `Preserve` never supersedes a value. An
///   owner `Preserve` never sets a leg where `state` holds a rule value. A
///   revision keeps its predecessor's legs. No assignment holds a leg that
///   `state` retired: one a reversed recognition names and no live one does.
/// - Each leg has at most one latest owner assignment per field.
pub(crate) fn validate(
    state: &DomainState,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let prior = &state.records;
    let mut retired = None;
    let mut before = None;
    let mut fresh = BTreeSet::new();
    let mut touched = BTreeSet::new();
    let mut organized = false;
    for record in records {
        let Some(id) = id_of(record) else {
            continue;
        };
        if prior.contains_key(&id) || !fresh.insert(id) || next.get(&id) != Some(record) {
            return Err(EngineError::refused("id").naming(id));
        }
        match record {
            AuthoritativeRecordV1::Organization(o) => {
                definition(next, o)?;
                organized = true;
            }
            AuthoritativeRecordV1::OrganizationAssignment(a) => {
                assignment(next, a)?;
                crate::proposals::adopted(prior, a)?;
                let retired = retired.get_or_insert_with(|| crate::dependents::retired_legs(state));
                if a.legs.iter().any(|leg| retired.contains(leg)) {
                    return Err(EngineError::refused("legs").naming(a.id));
                }
                if a.source.is_owner() && a.override_action == OverrideActionV1::Preserve {
                    let before = before.get_or_insert_with(|| Resolver::new(prior));
                    for leg in &a.legs {
                        if is_leg(prior, (*leg).into()) && rule_held(before, *leg, a.field)? {
                            return Err(EngineError::refused("override_action").naming(a.id));
                        }
                    }
                }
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
                return Err(EngineError::refused("legs").naming(a.id));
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
            let prior = organization(next, prior)
                .ok_or_else(|| EngineError::refused("supersedes").naming(o.id))?;
            if prior.kind != o.kind || prior.version.checked_add(1) != Some(o.version) {
                return Err(EngineError::refused("supersedes").naming(o.id));
            }
        }
        _ => return Err(EngineError::refused("supersedes").naming(o.id)),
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
                    .all(|t| seen.insert(*t) && is_leg(next, (*t).into()))
        }
        OrganizationKind::ReportingAllocation => false,
    };
    if !valid {
        let field = match o.kind {
            OrganizationKind::Note if o.parent.is_none() => "targets",
            OrganizationKind::Note => "parent",
            _ if !o.targets.is_empty() => "targets",
            _ => "parent",
        };
        return Err(EngineError::refused(field).naming(o.id));
    }
    Ok(())
}

/// The rules one assignment version must meet on its own.
fn assignment(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    a: &OrganizationAssignmentV1,
) -> Result<(), EngineError> {
    // `rules::validate` holds a rule source to the plan of its rule version
    // or adoption.
    if a.schema_version != 1 {
        return Err(EngineError::version());
    }
    let mut seen = BTreeSet::new();
    if a.legs.is_empty()
        || !a
            .legs
            .iter()
            .all(|leg| seen.insert(*leg) && is_leg(next, (*leg).into()))
    {
        return Err(EngineError::refused("legs").naming(a.id));
    }
    match (a.override_action, &a.value) {
        (OverrideActionV1::Clear, None) => {}
        (OverrideActionV1::Clear, Some(_)) | (_, None) => {
            return Err(EngineError::refused("value").naming(a.id));
        }
        (_, Some(value)) => holdable(next, a, value)?,
    }
    let prior = match a.supersedes {
        None if a.version == 1 => None,
        Some(prior) if prior != a.id => match next.get(&prior.into()) {
            Some(AuthoritativeRecordV1::OrganizationAssignment(p))
                if p.field == a.field
                    && p.source.is_owner()
                    && p.legs == a.legs
                    && p.version.checked_add(1) == Some(a.version) =>
            {
                Some(p)
            }
            _ => return Err(EngineError::refused("supersedes").naming(a.id)),
        },
        _ => return Err(EngineError::refused("supersedes").naming(a.id)),
    };
    let held = prior.is_some_and(|p| p.value.is_some());
    match a.override_action {
        OverrideActionV1::Preserve if held => {
            Err(EngineError::refused("override_action").naming(a.id))
        }
        OverrideActionV1::Clear if !held => {
            Err(EngineError::refused("override_action").naming(a.id))
        }
        _ => Ok(()),
    }
}

/// The rules a value meets for the assignment's field. A party holds one
/// definition. A category holds one definition or, on one leg, a split. A
/// tag holds a nonempty set. Every named definition is the first version of
/// one of the field's kind, and tags and split categories are strictly
/// ascending.
fn holdable(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    a: &OrganizationAssignmentV1,
    value: &AssignedValueV1,
) -> Result<(), EngineError> {
    let kind = kind_of(a.field);
    let named = value.definitions();
    let shaped = match (a.field, value) {
        (OrganizationFieldV1::Tag, AssignedValueV1::Tags(tags)) => !tags.is_empty(),
        (
            OrganizationFieldV1::Party | OrganizationFieldV1::Category,
            AssignedValueV1::Definition(_),
        ) => true,
        (OrganizationFieldV1::Category, AssignedValueV1::Split(split)) => match a.legs.as_slice() {
            [leg] => exact_split(next, *leg, split)?,
            _ => false,
        },
        _ => false,
    };
    if !shaped
        || !named.windows(2).all(|pair| pair.first() < pair.get(1))
        || !named.iter().all(|id| first_version(next, *id, kind))
    {
        return Err(EngineError::refused("value").naming(a.id));
    }
    Ok(())
}

/// Whether `split` divides `leg`'s signed amount exactly into at least two
/// portions. Each portion is in the leg's unit, representable at its scale,
/// and zero or of the leg's sign. An `ExactAmounts` split has no ratios and
/// a zero remainder; a `LargestRemainder` split is exactly what its ratios,
/// each a positive weight on a portion's category, give.
fn exact_split(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    leg: LegId,
    split: &CategorySplitV1,
) -> Result<bool, EngineError> {
    let (amount, exponent) = leg_amount(next, leg, "legs")?;
    if split.portions.len() < 2 {
        return Ok(false);
    }
    let mut sum = Amount::new(0, 0, amount.unit_id)?;
    for portion in &split.portions {
        let sign = portion.amount.coefficient.signum();
        if portion.amount.unit_id != amount.unit_id
            || portion.amount.checked_rescale(exponent).is_err()
            || (sign != 0 && sign != amount.coefficient.signum())
        {
            return Ok(false);
        }
        sum = sum.checked_add(&portion.amount)?;
    }
    if sum.normalized()? != amount.normalized()? {
        return Ok(false);
    }
    Ok(match split.rule {
        SplitRuleV1::ExactAmounts => {
            split.ratios.is_empty() && split.remainder == Amount::new(0, 0, amount.unit_id)?
        }
        SplitRuleV1::LargestRemainder => {
            split.ratios.len() == split.portions.len()
                && split
                    .ratios
                    .iter()
                    .zip(&split.portions)
                    .all(|(r, p)| r.weight > 0 && r.category == p.category)
                && by_ratio(amount, exponent, split.ratios.clone(), "value")? == *split
        }
    })
}

/// No category, tag or alias parent chain, read through each definition's
/// latest version, returns to where it started.
fn acyclic(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    definitions: &[&OrganizationRecordV1],
    successor: &BTreeMap<OrganizationId, OrganizationId>,
) -> Result<(), EngineError> {
    let latest = |first: OrganizationId| -> Result<&OrganizationRecordV1, EngineError> {
        let mut id = first;
        for _ in 0..=definitions.len() {
            match successor.get(&id) {
                Some(next_id) => id = *next_id,
                None => {
                    return organization(next, id)
                        .ok_or_else(|| EngineError::refused("parent").naming(id));
                }
            }
        }
        Err(EngineError::refused("parent").naming(first))
    };
    for start in definitions.iter().filter(|o| o.supersedes.is_none()) {
        let mut at = start.id;
        for _ in 0..=definitions.len() {
            match latest(at)?.parent {
                None => break,
                Some(parent) if parent == start.id => {
                    return Err(EngineError::refused("parent").naming(start.id));
                }
                Some(parent) => at = parent,
            }
        }
    }
    Ok(())
}
