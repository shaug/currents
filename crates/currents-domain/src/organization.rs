//! C10 owner organization: versioned definitions, notes and leg values.
//!
//! Definitions (party, alias, category, tag) and notes are
//! `OrganizationRecordV1` revisions. A party, category or tag value on a leg
//! is an `OrganizationAssignmentV1` revision: one definition, a set of tags, or
//! a split of the leg's amount among categories. Both are on the shared
//! revision shape. An edit appends the next revision and never changes an
//! earlier one. `validate` holds every rule; the
//! engine and replay both apply it, so replay accepts exactly what the engine
//! can plan.
use crate::reconciliation::derived_id;
use crate::replay::{Overlay, both, written};
use currents_types::rounding::largest_remainder;
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::ObservationVersionV1,
    ids::{
        AssignmentId, Fraction, Id, LegId, ObservationId, OrganizationId, RecordId, RuleGrantId,
        UnitId,
    },
    ledger::{AuthorityKind, FinancialLegV1},
    organization::{
        AssignedValueV1, CategoryPortionV1, CategoryRatioV1, CategorySplitV1, LegValueV1,
        LegValuesV1, OrganizationAssignmentV1, OrganizationChangeV1, OrganizationFieldV1,
        OrganizationKindV1, OrganizationRecordV1, OrganizationSourceV1, OrganizationTierV1,
        OrganizationValueV1, OverrideActionV1, OwnerValue, ResolvedValueV1, SplitRuleV1,
        ValueChangeV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::{DomainState, KindId, Records, Revised, Transition},
    time::SourceValue,
};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

pub struct OrganizationEngine;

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

impl ResolvedFieldV1 {
    /// The records behind the value, sorted.
    pub fn sources(&self) -> &[RecordId] {
        match self {
            Self::Known { sources, .. }
            | Self::Conflict { sources, .. }
            | Self::Tags { sources, .. }
            | Self::Split { sources, .. } => sources,
            Self::Unknown => &[],
        }
    }
}

/// The wire form of a resolved value: the value without its sources.
impl From<ResolvedFieldV1> for ResolvedValueV1 {
    fn from(field: ResolvedFieldV1) -> Self {
        match field {
            ResolvedFieldV1::Known { tier, value, .. } => Self::Known { tier, value },
            ResolvedFieldV1::Conflict { tier, .. } => Self::Conflict { tier },
            ResolvedFieldV1::Tags { tier, tags, .. } => Self::Tags { tier, tags },
            ResolvedFieldV1::Split { tier, portions, .. } => Self::Split { tier, portions },
            ResolvedFieldV1::Unknown => Self::Unknown,
        }
    }
}

/// An assignment's ID derives from its field, leg and its prior revision, so
/// a planned revision names one record.
pub(crate) fn assignment_id(
    field: OrganizationFieldV1,
    leg: LegId,
    prior: Option<AssignmentId>,
) -> Result<AssignmentId, EngineError> {
    let bytes = serde_json::to_vec(&(field, leg, prior))
        .map_err(|_| EngineError::refused("field").naming(leg))?;
    derived_id(b"currents/organization-assignment/v1\0", &bytes)
}

/// The revision of record `id`: the first, whose identity is `id`, or the
/// one after `prior`, a record and its revision.
pub(crate) fn next_revision<I: Copy>(
    id: I,
    prior: Option<(I, &RevisionV1<I>)>,
) -> Result<RevisionV1<I>, EngineError> {
    match prior {
        None => Ok(RevisionV1::first(id)),
        Some((prior, revision)) => revision.after(prior).ok_or_else(EngineError::precision),
    }
}

impl OrganizationEngine {
    /// Preview one owner change. The plan holds the change's records, in
    /// request order, and changes no accounting. Each value on a leg is its
    /// own assignment: the next revision of the leg's current one for that
    /// field, or a first revision.
    ///
    /// The change names no authority or grant. The command route passes
    /// `authority`, the authority of its authenticated session, and `grant`,
    /// the standing-rule grant the change acts under, which is `None` for the
    /// owner's own change. Only the owner, under no standing-rule grant, can
    /// make a change. Standing-rule authority belongs to the internal rule
    /// evaluator.
    pub fn set(
        state: &DomainState,
        change: &OrganizationChangeV1,
        authority: AuthorityKind,
        grant: Option<RuleGrantId>,
    ) -> Result<OrganizationPreviewV1, EngineError> {
        if authority != AuthorityKind::Owner || grant.is_some() {
            return Err(EngineError {
                class: ErrorClass::Unauthorized,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Authenticate,
                detail: None,
            });
        }
        if change.records.is_empty() && change.values.is_empty() {
            return Err(EngineError::refused("values"));
        }
        let resolver = Resolver::new(state.records().into());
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
            for &leg in &request.legs {
                let prior = resolver.owner(leg, request.field);
                let held = prior.is_some_and(|a| a.change.value().is_some());
                match request.change {
                    ValueChangeV1::Set {
                        action: OverrideActionV1::Preserve,
                        ..
                    } if held || rule_held(&resolver, leg, request.field)? => {
                        skipped.push(leg);
                        continue;
                    }
                    // There is no value to release.
                    ValueChangeV1::Clear if !held => {
                        return Err(EngineError::refused("values.change").naming(leg));
                    }
                    _ => {}
                }
                let id = assignment_id(request.field, leg, prior.map(|a| a.id))?;
                let revision = next_revision(id, prior.map(|a| (a.id, &a.revision)))?;
                let change = match &request.change {
                    ValueChangeV1::Set { value, action } => ValueChangeV1::Set {
                        value: assigned(state.records().into(), leg, value)?,
                        action: *action,
                    },
                    ValueChangeV1::Clear => ValueChangeV1::Clear,
                };
                records.push(AuthoritativeRecordV1::OrganizationAssignment(
                    OrganizationAssignmentV1 {
                        id,
                        revision,
                        field: request.field,
                        legs: vec![leg],
                        change,
                        source: request
                            .adopts
                            .map_or(OrganizationSourceV1::Owner, OrganizationSourceV1::Proposal),
                    },
                ));
            }
        }
        let written = written(&records);
        let next = Overlay::new(state.records(), &written);
        validate(state, next, &records)?;
        let party_changes = party_changes(&resolver, next, change)?;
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

    /// The indexes of `state`'s records that `resolve`, `provider`,
    /// `owner_assignment` and `owner_value` read. Building them reads every
    /// rule version, and the first party read reads every alias, so a caller
    /// that reads many legs builds one resolver for all of them. Each read
    /// of a leg reads that leg's own assignments.
    pub fn resolver(state: &DomainState) -> Resolver<'_> {
        Resolver::new(state.records().into())
    }

    /// `leg`'s value for `field`: the owner's value, then the account rule
    /// tier, the dataset rule tier, the provider proposal, then unknown.
    pub fn resolve(
        resolver: &Resolver,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        resolver.resolve(leg, field)
    }

    /// `leg`'s resolved party, category and tags, as `resolve` resolves
    /// them, and the description its source reported.
    pub fn values(resolver: &Resolver, leg: LegId) -> Result<LegValuesV1, EngineError> {
        let fields = resolver.fields(leg)?;
        resolver.values(leg, fields)
    }

    /// The provider tier's answer alone for `leg` and `field`, which an owner
    /// value hides but never changes.
    pub fn provider(
        resolver: &Resolver,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        resolver.provider(leg, field)
    }

    /// The latest version of the owner's `field` assignment that holds `leg`,
    /// including one that adopts a proposal or clears the value.
    pub fn owner_assignment<'a>(
        resolver: &Resolver<'a>,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<&'a OrganizationAssignmentV1> {
        resolver.owner(leg, field)
    }

    /// The owner's current value of `field` on `leg`: the latest owner
    /// assignment that holds the leg, unless it clears the value.
    pub fn owner_value(
        resolver: &Resolver,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<OwnerValue> {
        let current = resolver.owner(leg, field)?;
        Some(OwnerValue {
            record: current.id,
            version: current.revision.version,
            value: current.change.value()?.clone(),
        })
    }

    /// The legs whose resolved value falls under `definition`, a category's
    /// or tag's first version, or under any definition beneath it. A leg
    /// counts once, with its whole amount, or for a split, with the sum of
    /// its portions under `definition`.
    pub fn select(
        state: &DomainState,
        definition: OrganizationId,
    ) -> Result<SelectionV1, EngineError> {
        let records = state.records();
        let field = match records
            .find(definition)
            .map(|o| (o.revision.prior, &o.kind))
        {
            Some((None, OrganizationKindV1::Category { .. })) => OrganizationFieldV1::Category,
            Some((None, OrganizationKindV1::Tag { .. })) => OrganizationFieldV1::Tag,
            _ => return Err(EngineError::refused("definition").naming(definition)),
        };
        let under = descendants(records, definition);
        let resolver = Resolver::new(records.into());
        let mut legs = Vec::new();
        let mut totals: BTreeMap<UnitId, Amount> = BTreeMap::new();
        for leg in records.of::<FinancialLegV1>() {
            let resolved = resolver.resolve(leg.id, field)?;
            if let Some(amount) = matched(leg.movement, &resolved, &under)? {
                legs.push(leg.id);
                let total = match totals.get(&amount.unit_id()) {
                    None => amount,
                    Some(total) => total.checked_add(&amount, "movement")?,
                };
                totals.insert(amount.unit_id(), total);
            }
        }
        Ok(SelectionV1 {
            legs,
            totals: totals.into_values().collect(),
        })
    }
}

/// What a leg with `movement` counts under the definitions in `under`, given
/// its resolved category or tags: its whole movement for a `Known` reference
/// or a tag set with any of them, the sum of a split's portions under them,
/// or none. `select` and the history register share this rule.
pub(crate) fn matched(
    movement: Amount,
    resolved: &ResolvedFieldV1,
    under: &BTreeSet<OrganizationId>,
) -> Result<Option<Amount>, EngineError> {
    Ok(match resolved {
        ResolvedFieldV1::Known {
            value: OrganizationValueV1::Reference(value),
            ..
        } if under.contains(value) => Some(movement),
        ResolvedFieldV1::Tags { tags, .. } if tags.iter().any(|t| under.contains(t)) => {
            Some(movement)
        }
        ResolvedFieldV1::Split { portions, .. } => {
            let mut sum = None;
            for portion in portions.iter().filter(|p| under.contains(&p.category)) {
                sum = Some(match sum {
                    None => portion.amount,
                    Some(sum) => portion.amount.checked_add(&sum, "portions")?,
                });
            }
            sum
        }
        _ => None,
    })
}

/// The value an assignment on `leg` stores for `value`. Tags and a split's
/// categories are sorted; `validate` refuses a duplicate.
fn assigned(
    records: Overlay<'_>,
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
            let mut portions = portions.clone();
            portions.sort_by_key(|p| p.category);
            AssignedValueV1::Split(CategorySplitV1 {
                portions,
                ratios: vec![],
                remainder: Amount::zero(amount.unit_id()),
                rule: SplitRuleV1::ExactAmounts,
            })
        }
        LegValueV1::Ratios(ratios) => {
            let (amount, exponent) = leg_amount(records, leg, "values.legs")?;
            let mut ratios = ratios.clone();
            ratios.sort_by_key(|r| r.category);
            AssignedValueV1::Split(by_ratio(amount, exponent, ratios, "values.change")?)
        }
    })
}

/// A leg's signed amount and its unit's scale.
fn leg_amount(
    records: Overlay<'_>,
    leg: LegId,
    field: &'static str,
) -> Result<(Amount, u8), EngineError> {
    let Some(record) = records.find(leg) else {
        return Err(EngineError::refused(field).naming(leg));
    };
    let unit = crate::catalog::unit_in(records, record.movement.unit_id())?;
    Ok((record.movement, unit.exponent))
}

/// `amount` split by `ratios`, in category order, by largest remainder at
/// scale `exponent`. A tie goes to the earlier category.
fn by_ratio(
    amount: Amount,
    exponent: u8,
    ratios: Vec<CategoryRatioV1>,
    field: &'static str,
) -> Result<CategorySplitV1, EngineError> {
    let total = amount.coefficient_at(exponent)?;
    let sign = total.signum();
    let magnitude = total
        .checked_abs()
        .ok_or_else(|| EngineError::refused(field))?;
    let split = largest_remainder(magnitude, &weights(&ratios, field)?, field)
        .map_err(|_| EngineError::refused(field))?;
    let signed = |units: i128| -> Result<Amount, EngineError> {
        let coefficient = units
            .checked_mul(sign)
            .ok_or_else(|| EngineError::refused(field))?;
        Amount::new(coefficient, exponent, amount.unit_id())
    };
    let mut portions = Vec::with_capacity(ratios.len());
    for (ratio, units) in ratios.iter().zip(split.shares) {
        portions.push(CategoryPortionV1 {
            category: ratio.category,
            amount: signed(units)?,
        });
    }
    Ok(CategorySplitV1 {
        portions,
        ratios,
        remainder: signed(split.remainder)?,
        rule: SplitRuleV1::LargestRemainder,
    })
}

/// Each ratio's share written over the shares' least common denominator.
/// Each share is positive, and the shares sum to exactly one.
fn weights(ratios: &[CategoryRatioV1], field: &'static str) -> Result<Vec<i128>, EngineError> {
    let refused = |_| EngineError::refused(field);
    let common = Fraction::common_denominator(ratios.iter().map(|r| r.share)).map_err(refused)?;
    let weights = ratios
        .iter()
        .map(|r| r.share.numerator_over(common, field))
        .collect::<Result<Vec<i128>, EngineError>>()
        .map_err(refused)?;
    let sum = weights.iter().try_fold(0i128, |sum, w| sum.checked_add(*w));
    if weights.iter().any(|w| *w < 1) || sum != Some(common) {
        return Err(EngineError::refused(field));
    }
    Ok(weights)
}

/// `root` and every definition whose parent chain, read through each
/// definition's current revision, reaches it, by identity.
pub(crate) fn descendants(records: &Records, root: OrganizationId) -> BTreeSet<OrganizationId> {
    // Each definition's current parent, by identity.
    let parents: BTreeMap<OrganizationId, OrganizationId> = records
        .of::<OrganizationRecordV1>()
        .filter(|o| o.revision.prior.is_none())
        .filter_map(|o| Some((o.id, records.current(o.id)?.kind.parent()?)))
        .collect();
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

/// The legs whose resolved party differs between `before`, the resolver of
/// the records before the change, and `next`. A new or revised alias can
/// change any leg's party; otherwise only the legs the change sets a party on
/// can change.
fn party_changes(
    before: &Resolver,
    next: Overlay<'_>,
    change: &OrganizationChangeV1,
) -> Result<Vec<LegId>, EngineError> {
    let field = OrganizationFieldV1::Party;
    let legs: BTreeSet<LegId> = if change
        .records
        .iter()
        .any(|o| matches!(o.kind, OrganizationKindV1::Alias { .. }))
    {
        next.of::<FinancialLegV1>().map(|l| l.id).collect()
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
    let after = Resolver::new(next);
    let mut changed = Vec::new();
    for leg in legs {
        if before.resolve(leg, field)? != after.resolve(leg, field)? {
            changed.push(leg);
        }
    }
    Ok(changed)
}

/// The organization assignments of one set of records, read by the legs
/// they hold: the base records' index, with the written records grouped by
/// leg once.
pub(crate) struct Holding<'a> {
    records: Overlay<'a>,
    written: BTreeMap<LegId, Vec<&'a OrganizationAssignmentV1>>,
}

impl<'a> Holding<'a> {
    pub(crate) fn new(records: Overlay<'a>) -> Self {
        let mut written: BTreeMap<LegId, Vec<&'a OrganizationAssignmentV1>> = BTreeMap::new();
        for a in records.written::<OrganizationAssignmentV1>() {
            for leg in &a.legs {
                written.entry(*leg).or_default().push(a);
            }
        }
        Self { records, written }
    }

    /// The current assignments of `field` that hold `leg`, in ID order: each
    /// one that no other names as its prior. A revision keeps its prior's
    /// field and legs, so the leg's own assignments hold every successor.
    pub(crate) fn current(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Vec<&'a OrganizationAssignmentV1> {
        let written = self.written.get(&leg).into_iter().flatten().copied();
        let mut held: Vec<&'a OrganizationAssignmentV1> = self
            .records
            .kept_assignments_on(leg)
            .chain(written)
            .filter(|a| a.field == field)
            .collect();
        held.sort_by_key(|a| RecordId::from(a.id));
        held.dedup_by_key(|a| a.id);
        let superseded: BTreeSet<AssignmentId> =
            held.iter().filter_map(|a| a.revision.prior).collect();
        held.retain(|a| !superseded.contains(&a.id));
        held
    }
}

/// Indexes of one set of records for resolving leg values.
/// `OrganizationEngine::resolver` builds one for a state.
pub struct Resolver<'a> {
    records: Overlay<'a>,
    pub(crate) rules: crate::rules::RuleIndex<'a>,
    pub(crate) holding: Holding<'a>,
    /// Each alias's latest version and its party, by its exact text, read
    /// on the first party read.
    aliases: OnceCell<BTreeMap<&'a str, Vec<(OrganizationId, OrganizationId)>>>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(records: Overlay<'a>) -> Self {
        Self {
            records,
            rules: crate::rules::RuleIndex::new(records),
            holding: Holding::new(records),
            aliases: OnceCell::new(),
        }
    }

    /// The latest owner assignment that holds `leg` for `field`.
    pub(crate) fn owner(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<&'a OrganizationAssignmentV1> {
        let current = self.holding.current(leg, field);
        current.into_iter().rev().find(|a| a.source.is_owner())
    }

    /// Each alias's latest version and its party, by its exact text.
    fn aliases(&self) -> &BTreeMap<&'a str, Vec<(OrganizationId, OrganizationId)>> {
        self.aliases.get_or_init(|| {
            let organizations = self.records.of::<OrganizationRecordV1>();
            let superseded: BTreeSet<OrganizationId> = organizations
                .clone()
                .filter_map(|o| o.revision.prior)
                .collect();
            let mut aliases: BTreeMap<&str, Vec<_>> = BTreeMap::new();
            for o in organizations {
                if let OrganizationKindV1::Alias { party } = o.kind
                    && !superseded.contains(&o.id)
                {
                    aliases
                        .entry(o.text.as_str())
                        .or_default()
                        .push((o.id, party));
                }
            }
            aliases
        })
    }

    pub(crate) fn resolve(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Result<ResolvedFieldV1, EngineError> {
        let owned = self
            .owner(leg, field)
            .and_then(|a| Some((a.id, a.change.value()?)));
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

    /// `leg`'s resolved party, category and tags, in that order.
    pub(crate) fn fields(&self, leg: LegId) -> Result<[ResolvedFieldV1; 3], EngineError> {
        Ok([
            self.resolve(leg, OrganizationFieldV1::Party)?,
            self.resolve(leg, OrganizationFieldV1::Category)?,
            self.resolve(leg, OrganizationFieldV1::Tag)?,
        ])
    }

    /// `leg`'s values from its resolved `[party, category, tags]` and the
    /// `description` reported field of the latest version of the
    /// observation its first allocation names. The description is
    /// `Missing` when the leg has no allocation or the observation reports
    /// no such field, and `Deleted` when that version is a tombstone.
    pub(crate) fn values(
        &self,
        leg: LegId,
        [party, category, tags]: [ResolvedFieldV1; 3],
    ) -> Result<LegValuesV1, EngineError> {
        let Some(record) = self.records.find(leg) else {
            return Err(EngineError::refused("legs").naming(leg));
        };
        let description = match record.allocations.first() {
            None => SourceValue::Missing,
            Some(first) => {
                let observation = self.latest(first.observation)?;
                if observation.tombstone_of.is_some() {
                    SourceValue::Deleted
                } else {
                    (observation.reported_fields.iter())
                        .find(|f| f.name == "description")
                        .map_or(SourceValue::Missing, |f| f.value.clone())
                }
            }
        };
        Ok(LegValuesV1 {
            party: party.into(),
            category: category.into(),
            tags: tags.into(),
            description,
        })
    }

    /// `leg`'s record and the latest version of each observation its
    /// allocations bind, leaving out tombstones.
    pub(crate) fn observations(
        &self,
        leg: LegId,
    ) -> Result<(&'a FinancialLegV1, Vec<&'a ObservationVersionV1>), EngineError> {
        let Some(record) = self.records.find(leg) else {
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
                    let matched = reported("description").and_then(|text| self.aliases().get(text));
                    for (alias, party) in matched.into_iter().flatten() {
                        propose(
                            OrganizationValueV1::Reference(*party),
                            &[observation.id.into(), (*alias).into()],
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
        crate::dependencies::latest_version(self.records, id)
            .ok_or_else(|| EngineError::refused("allocations").naming(id))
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

fn is_leg(records: Overlay<'_>, id: RecordId) -> bool {
    matches!(
        records.get(&id),
        Some(AuthoritativeRecordV1::FinancialLeg(_))
    )
}

/// Whether `value` names a definition a value of `field` can hold.
pub(crate) fn is_value(
    records: Overlay<'_>,
    field: OrganizationFieldV1,
    value: OrganizationId,
) -> bool {
    first_version(records, value, field)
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

/// Whether `id` is the first revision of a definition whose values `field`
/// holds, which values and parents name.
pub(crate) fn first_version(
    records: Overlay<'_>,
    id: OrganizationId,
    field: OrganizationFieldV1,
) -> bool {
    records
        .find(id)
        .is_some_and(|o| o.revision.prior.is_none() && o.kind.field() == Some(field))
}

/// The revision record `id` follows in `next`, or `None` for a first
/// revision. A first revision is its own identity at version 1; a later one
/// names another revision of its identity, one version before its own.
pub(crate) fn revised<'a, I: KindId>(
    next: Overlay<'a>,
    id: I,
    revision: &RevisionV1<I>,
) -> Result<Option<&'a I::Record>, EngineError>
where
    I::Record: Revised,
{
    let refused = || EngineError::refused("revision").naming(id);
    let Some(prior) = revision.prior else {
        return match (revision.identity == id, revision.version) {
            (true, 1) => Ok(None),
            _ => Err(refused()),
        };
    };
    let follows = |p: &&I::Record| {
        p.revision().identity == revision.identity
            && p.revision().version.checked_add(1) == Some(revision.version)
    };
    match next.find(prior).filter(follows) {
        Some(p) if prior != id && revision.identity != id => Ok(Some(p)),
        _ => Err(refused()),
    }
}

/// Each revision's one successor, the revision that names it as its prior.
/// A second successor of one revision is a fork.
fn successors<T: Id + Into<RecordId>>(
    revisions: impl Iterator<Item = (T, Option<T>)>,
) -> Result<BTreeMap<T, T>, EngineError> {
    let mut found = BTreeMap::new();
    for (id, prior) in revisions {
        if let Some(prior) = prior
            && found.insert(prior, id).is_some()
        {
            return Err(EngineError::refused("revision").naming(id));
        }
    }
    Ok(found)
}

/// Check every organization record and assignment in `records`, the new
/// records of one commit, against `next`, the records after that commit.
/// `state` is the prefix before it.
///
/// - Every new record has a fresh, distinct ID.
/// - Each record is on the shared revision shape, as `revised` checks. No
///   two revisions name one prior, and a revision keeps its prior's kind or
///   field.
/// - A category's or tag's parent is the first version of another of its
///   kind; an alias's party is a party's first version. No parent chain
///   returns to where it started. A note targets existing legs.
/// - An assignment holds the owner's value on existing legs, set directly or
///   by adopting a proposal that an earlier commit recorded and that
///   suggests the value on each of its legs, or a rule's value. `Clear`
///   follows a revision that holds a value; `Set` holds a value `holdable`
///   accepts, and a `Preserve` set never follows a value. An owner
///   `Preserve` never sets a leg where `state` holds a rule value. A
///   revision keeps its predecessor's legs. No assignment holds a leg that
///   `state` retired: one a reversed recognition names and no live one does.
/// - Each leg has at most one latest owner assignment per field.
pub(crate) fn validate(
    state: &DomainState,
    next: Overlay<'_>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let before = Before::new(state, records);
    checked(state.records().into(), &before, next, records)
}

/// `validate` on the projections `transition` turns between.
pub(crate) fn replayed(
    transition: &mut Transition,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let before = Before::new(transition.prior(), records);
    let (prior, next) = both(transition);
    checked(prior, &before, next.records().into(), records)
}

/// What `validate` reads from the prefix before a commit besides its
/// records: the commit's assignment legs that a correction retired, and
/// whether a rule holds the field on each leg an owner `Preserve` assignment
/// sets, or the error that question gives.
#[derive(Default)]
struct Before {
    retired: BTreeSet<LegId>,
    ruled: BTreeMap<(LegId, u8), Result<bool, EngineError>>,
}
impl Before {
    /// Read them from `state` for the assignments in `records`.
    fn new(state: &DomainState, records: &[AuthoritativeRecordV1]) -> Self {
        let mut before = Self::default();
        let mut assignments = records
            .iter()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::OrganizationAssignment(a) => Some(a),
                _ => None,
            })
            .peekable();
        if assignments.peek().is_none() {
            return before;
        }
        let mut resolver = None;
        for a in assignments {
            for leg in &a.legs {
                if crate::dependents::retired(state, *leg) {
                    before.retired.insert(*leg);
                }
            }
            if !owner_preserve(a) {
                continue;
            }
            let resolver = resolver.get_or_insert_with(|| Resolver::new(state.records().into()));
            for leg in &a.legs {
                let held = || {
                    if is_leg(state.records().into(), (*leg).into()) {
                        rule_held(resolver, *leg, a.field)
                    } else {
                        Ok(false)
                    }
                };
                before
                    .ruled
                    .entry((*leg, a.field as u8))
                    .or_insert_with(held);
            }
        }
        before
    }
}

/// Whether `a` is the owner's `Preserve` of a value.
fn owner_preserve(a: &OrganizationAssignmentV1) -> bool {
    a.source.is_owner()
        && matches!(
            a.change,
            ValueChangeV1::Set {
                action: OverrideActionV1::Preserve,
                ..
            }
        )
}

/// `validate`, reading the prior records through `prior` and the rest of
/// the prior prefix through `before`.
fn checked(
    prior: Overlay<'_>,
    before: &Before,
    next: Overlay<'_>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let mut fresh = BTreeSet::new();
    let mut touched = BTreeMap::new();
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
                if a.legs.iter().any(|leg| before.retired.contains(leg)) {
                    return Err(EngineError::refused("legs").naming(a.id));
                }
                if owner_preserve(a) {
                    for leg in &a.legs {
                        let held = before.ruled.get(&(*leg, a.field as u8));
                        if held.cloned().unwrap_or(Ok(false))? {
                            return Err(EngineError::refused("change").naming(a.id));
                        }
                    }
                }
                touched.extend(a.legs.iter().map(|leg| ((*leg, a.field as u8), a.field)));
            }
            _ => {}
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    // Only a commit with a definition reads every definition.
    let definitions: Vec<&OrganizationRecordV1> = if organized {
        next.of::<OrganizationRecordV1>().collect()
    } else {
        Vec::new()
    };
    let next_definition = successors(definitions.iter().map(|o| (o.id, o.revision.prior)))?;
    forked(next, records)?;
    if organized {
        acyclic(&definitions, &next_definition)?;
    }
    // At most one latest owner assignment per touched leg and field. Of
    // several, it names the second in ID order, the first a walk of every
    // assignment in ID order meets.
    let holding = Holding::new(next);
    let mut second = None;
    for (&(leg, _), &field) in &touched {
        let current = holding.current(leg, field);
        let mut owners = current.into_iter().filter(|a| a.source.is_owner());
        if let Some(a) = owners.nth(1) {
            second = earliest(second, a.id.into());
        }
    }
    match second {
        Some(id) => Err(EngineError::refused("legs").naming(id)),
        None => Ok(()),
    }
}

/// The earlier of `found`, when there is one, and `id`.
fn earliest(found: Option<RecordId>, id: RecordId) -> Option<RecordId> {
    Some(found.map_or(id, |found| found.min(id)))
}

/// Refuse two assignment revisions in `next` that name one prior, where one
/// of them is new in `records`. Every successor of a prior shares its
/// identity, so this reads only the new revisions' identities. It names the
/// second revision of the earliest fork, as `successors` does over every
/// assignment.
fn forked(next: Overlay<'_>, records: &[AuthoritativeRecordV1]) -> Result<(), EngineError> {
    let mut written: BTreeMap<AssignmentId, Vec<AssignmentId>> = BTreeMap::new();
    for a in next.written::<OrganizationAssignmentV1>() {
        if let Some(prior) = a.revision.prior {
            written.entry(prior).or_default().push(a.id);
        }
    }
    let mut second = None;
    for record in records {
        let AuthoritativeRecordV1::OrganizationAssignment(a) = record else {
            continue;
        };
        let Some(prior) = a.revision.prior else {
            continue;
        };
        let kept = next
            .kept_revisions(a.revision.identity)
            .filter(|r| r.revision.prior == Some(prior))
            .map(|r| r.id);
        let mut found: Vec<RecordId> = kept
            .chain(written.get(&prior).into_iter().flatten().copied())
            .map(RecordId::from)
            .collect();
        found.sort();
        found.dedup();
        if let Some(id) = found.get(1) {
            second = earliest(second, *id);
        }
    }
    match second {
        Some(id) => Err(EngineError::refused("revision").naming(id)),
        None => Ok(()),
    }
}

/// The rules one definition or note revision must meet on its own.
fn definition(next: Overlay<'_>, o: &OrganizationRecordV1) -> Result<(), EngineError> {
    if let Some(prior) = revised(next, o.id, &o.revision)?
        && std::mem::discriminant(&prior.kind) != std::mem::discriminant(&o.kind)
    {
        return Err(EngineError::refused("revision").naming(o.id));
    }
    let refused = |field| Err(EngineError::refused(field).naming(o.id));
    let under = |parent, field| first_version(next, parent, field);
    match &o.kind {
        OrganizationKindV1::Alias { party } if !under(*party, OrganizationFieldV1::Party) => {
            refused("party")
        }
        OrganizationKindV1::Category {
            parent: Some(parent),
        } if !under(*parent, OrganizationFieldV1::Category) => refused("parent"),
        OrganizationKindV1::Tag {
            parent: Some(parent),
        } if !under(*parent, OrganizationFieldV1::Tag) => refused("parent"),
        OrganizationKindV1::Note { targets } => {
            let mut seen = BTreeSet::new();
            let legs = targets
                .iter()
                .all(|t| seen.insert(*t) && is_leg(next, (*t).into()));
            if targets.is_empty() || !legs {
                return refused("targets");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The rules one assignment revision must meet on its own.
fn assignment(next: Overlay<'_>, a: &OrganizationAssignmentV1) -> Result<(), EngineError> {
    // `rules::validate` holds a rule source to the plan of its rule version
    // or adoption.
    let mut seen = BTreeSet::new();
    if a.legs.is_empty()
        || !a
            .legs
            .iter()
            .all(|leg| seen.insert(*leg) && is_leg(next, (*leg).into()))
    {
        return Err(EngineError::refused("legs").naming(a.id));
    }
    if let ValueChangeV1::Set { value, .. } = &a.change {
        holdable(next, a, value)?;
    }
    let prior = revised(next, a.id, &a.revision)?;
    if prior.is_some_and(|p| p.field != a.field || !p.source.is_owner() || p.legs != a.legs) {
        return Err(EngineError::refused("revision").naming(a.id));
    }
    let held = prior.is_some_and(|p| p.change.value().is_some());
    match a.change {
        ValueChangeV1::Set {
            action: OverrideActionV1::Preserve,
            ..
        } if held => Err(EngineError::refused("change").naming(a.id)),
        ValueChangeV1::Clear if !held => Err(EngineError::refused("change").naming(a.id)),
        _ => Ok(()),
    }
}

/// The rules a value meets for the assignment's field. A party holds one
/// definition. A category holds one definition or, on one leg, a split. A
/// tag holds a nonempty set. Every named definition is the first version of
/// one of the field's kind, and tags and split categories are strictly
/// ascending.
fn holdable(
    next: Overlay<'_>,
    a: &OrganizationAssignmentV1,
    value: &AssignedValueV1,
) -> Result<(), EngineError> {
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
        || !named.iter().all(|id| first_version(next, *id, a.field))
    {
        return Err(EngineError::refused("value").naming(a.id));
    }
    Ok(())
}

/// Whether `split` divides `leg`'s signed amount exactly into at least two
/// portions. Each portion is in the leg's unit, representable at its scale,
/// and zero or of the leg's sign. An `ExactAmounts` split has no ratios and
/// a zero remainder; a `LargestRemainder` split is exactly what its ratios,
/// each a positive share on a portion's category, give.
fn exact_split(
    next: Overlay<'_>,
    leg: LegId,
    split: &CategorySplitV1,
) -> Result<bool, EngineError> {
    let (amount, exponent) = leg_amount(next, leg, "legs")?;
    if split.portions.len() < 2 {
        return Ok(false);
    }
    let mut sum = Amount::zero(amount.unit_id());
    for portion in &split.portions {
        let sign = portion.amount.coefficient().signum();
        if portion.amount.unit_id() != amount.unit_id()
            || portion.amount.check_scale(exponent).is_err()
            || (sign != 0 && sign != amount.coefficient().signum())
        {
            return Ok(false);
        }
        sum = sum.checked_add(&portion.amount, "value.portions")?;
    }
    if sum != amount {
        return Ok(false);
    }
    Ok(match split.rule {
        SplitRuleV1::ExactAmounts => {
            split.ratios.is_empty() && split.remainder == Amount::zero(amount.unit_id())
        }
        SplitRuleV1::LargestRemainder => {
            split.ratios.len() == split.portions.len()
                && split
                    .ratios
                    .iter()
                    .zip(&split.portions)
                    .all(|(r, p)| r.category == p.category)
                && by_ratio(amount, exponent, split.ratios.clone(), "value")
                    .is_ok_and(|exact| exact == *split)
        }
    })
}

/// No category, tag or alias parent chain, read through each definition's
/// current revision, returns to where it started. `successor` holds each
/// revision's successor.
fn acyclic(
    definitions: &[&OrganizationRecordV1],
    successor: &BTreeMap<OrganizationId, OrganizationId>,
) -> Result<(), EngineError> {
    let current: BTreeMap<OrganizationId, &OrganizationRecordV1> = definitions
        .iter()
        .filter(|o| !successor.contains_key(&o.id))
        .map(|o| (o.revision.identity, *o))
        .collect();
    for &start in current.keys() {
        let mut at = start;
        for _ in 0..=current.len() {
            let o = current
                .get(&at)
                .ok_or_else(|| EngineError::refused("parent").naming(at))?;
            match o.kind.parent() {
                None => break,
                Some(parent) if parent == start => {
                    return Err(EngineError::refused("parent").naming(start));
                }
                Some(parent) => at = parent,
            }
        }
    }
    Ok(())
}
