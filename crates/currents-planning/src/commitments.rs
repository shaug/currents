//! Pure commitment decisions and explicit series retirement, never journal writes.
use crate::{
    calendar::{CalendarEngine, nominal, validate},
    follows,
};
use currents_types::{
    errors::EngineError,
    ids::RecordId,
    ledger::{AccountComponentV1, FinancialLegV1},
    planning::{
        CommitmentV1, OccurrenceKeyV1, OccurrenceRemapV1, OccurrenceV1, PlannedLegV1,
        PlanningAmountsV1, PlanningExceptionActionV1,
    },
    policy::DatasetDefinitionV1,
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, SourceValue},
};
use std::collections::BTreeSet;

/// Expands each commitment revision with the calendar its `calendar_data`
/// names, which must be one the engine holds.
pub struct CommitmentEngine {
    calendars: Vec<CalendarEngine>,
}
impl CommitmentEngine {
    pub fn new(calendar: CalendarEngine) -> Self {
        Self::with_calendars(vec![calendar])
    }
    pub fn with_calendars(calendars: Vec<CalendarEngine>) -> Self {
        Self { calendars }
    }
    /// The calendar that expands `c`, or `UnsupportedVersion` when the engine
    /// holds none with its calendar data.
    fn calendar(&self, c: &CommitmentV1) -> Result<&CalendarEngine, EngineError> {
        (self.calendars.iter())
            .find(|calendar| calendar.calendar_data() == *c.calendar_data)
            .ok_or_else(EngineError::version)
    }
    /// Plan one revision. It invalidates the revision it replaces, and each
    /// match of the commitment whose planned leg it removes or moves to
    /// another account or sign.
    pub fn set(
        &self,
        state: &DomainState,
        commitment: &CommitmentV1,
    ) -> Result<DecisionPlan, EngineError> {
        // A commitment's own refusals come before its calendar's.
        validate(commitment)?;
        self.calendar(commitment)?
            .expand(commitment, commitment.start.0, 1)?;
        let mut datasets = state.records().of::<DatasetDefinitionV1>();
        let confirmed = datasets.next().is_some_and(|d| {
            d.household_timezone == SourceValue::Known(commitment.calendar_data.timezone.clone())
        });
        if !confirmed || datasets.next().is_some() {
            return Err(EngineError::refused("calendar_data.timezone"));
        }
        // Each leg, with the paths its refusals name.
        let legs = (commitment.legs.iter()).map(|leg| (leg, "legs.account_id", "legs.amounts"));
        let replaced = (commitment.exceptions.iter())
            .flat_map(|e| e.action.legs())
            .map(|leg| {
                (
                    leg,
                    "exceptions.action.legs.account_id",
                    "exceptions.action.legs.amounts",
                )
            });
        for (leg, account_id, amounts) in legs.chain(replaced) {
            let account = state
                .records()
                .of::<AccountComponentV1>()
                .find(|a| a.account_id == leg.account_id)
                .ok_or_else(|| EngineError::refused(account_id))?;
            let planned = match &leg.amounts {
                PlanningAmountsV1::Nominal(nominal) => vec![nominal],
                PlanningAmountsV1::Range(r) => vec![&r.low, &r.base, &r.high],
            };
            if planned.iter().any(|a| a.unit_id() != account.unit_id) {
                return Err(EngineError::refused(amounts));
            }
        }
        // Each revision is a new record under its own ID.
        let id = RecordId::from(commitment.id);
        if state.records().contains_key(&id) {
            return Err(EngineError::refused("id").naming(id));
        }
        let prior = state.records().current(commitment.revision.identity);
        if let Some(previous) = prior {
            validate(previous)?;
        }
        validate_revision(prior, commitment)?;
        let mut invalidations = prior.map_or_else(Vec::new, |p| vec![p.id.into()]);
        invalidations.extend(changed_matches(state, commitment)?);
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::Commitment(commitment.clone())],
            invalidations,
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Commitment changes planning expectations only".into(),
            }),
        })
    }
    /// Expand the latest revision of each series generation with its own
    /// calendar, removing superseded keys.
    /// `history` holds one commitment's revisions, oldest first, as
    /// `Records::revisions` gives them.
    /// Remaps preserve allocation identity for the later matching owner; they
    /// never add a second expectation alongside the target's own occurrence.
    pub fn expand_history<'a>(
        &self,
        history: impl IntoIterator<Item = &'a CommitmentV1>,
        start: Date,
        months: u8,
    ) -> Result<Vec<OccurrenceV1>, EngineError> {
        let history: Vec<&CommitmentV1> = history.into_iter().collect();
        let history = history.as_slice();
        validate_history(history)?;
        let mut out = vec![];
        for c in generation_heads(history) {
            for o in self.calendar(c)?.expand(c, start, months)? {
                if resolve_validated(history, &o.key)? == Some(o.key.clone()) {
                    out.push(o);
                }
            }
        }
        out.sort_by_key(|o| (o.due_date.0, o.key.series_generation, o.key.ordinal));
        Ok(out)
    }
    /// The occurrence `key` resolves to, as `expand_history` gives it, or
    /// `None` when the key is no longer active. `history` holds one
    /// commitment's revisions, oldest first, as `Records::revisions` gives
    /// them.
    pub fn occurrence<'a>(
        &self,
        history: impl IntoIterator<Item = &'a CommitmentV1>,
        key: &OccurrenceKeyV1,
    ) -> Result<Option<OccurrenceV1>, EngineError> {
        let Some((active, latest)) = CommitmentHistory::new(history)?.expanding(key)? else {
            return Ok(None);
        };
        let Some(due) = occurrence_date(latest, active.ordinal.0)? else {
            return Ok(None);
        };
        let expanded = self.calendar(latest)?.expand(latest, due, 1)?;
        Ok(expanded.into_iter().find(|o| o.key == active))
    }
}
/// The last revision of each series generation in `history`, one
/// commitment's revisions oldest first, in history order.
/// `CommitmentEngine::expand_history` expands each with the calendar its
/// `calendar_data` names, and expands no other revision.
pub fn generation_heads<'a>(history: &[&'a CommitmentV1]) -> Vec<&'a CommitmentV1> {
    let next = history.iter().skip(1).map(Some).chain([None]);
    (history.iter().zip(next))
        .filter(|(c, next)| next.is_none_or(|n| n.series_generation != c.series_generation))
        .map(|(c, _)| *c)
        .collect()
}
/// Resolve keys and their attached matches through all accepted transitions
/// of one commitment's revisions, oldest first, as `Records::revisions` gives
/// them. None means a historically valid key is no longer active; keys that
/// never existed are invalid. No allocation amount is changed here.
pub fn resolve_occurrence<'a>(
    history: impl IntoIterator<Item = &'a CommitmentV1>,
    key: &OccurrenceKeyV1,
) -> Result<Option<OccurrenceKeyV1>, EngineError> {
    CommitmentHistory::new(history)?.resolve(key)
}
/// One commitment's revisions, oldest first, validated once, which resolve
/// any number of its keys as `resolve_occurrence` does.
pub struct CommitmentHistory<'a>(Vec<&'a CommitmentV1>);
impl<'a> CommitmentHistory<'a> {
    pub fn new(history: impl IntoIterator<Item = &'a CommitmentV1>) -> Result<Self, EngineError> {
        let history: Vec<&CommitmentV1> = history.into_iter().collect();
        validate_history(&history)?;
        Ok(Self(history))
    }
    pub fn resolve(&self, key: &OccurrenceKeyV1) -> Result<Option<OccurrenceKeyV1>, EngineError> {
        resolve_validated(&self.0, key)
    }
    /// The active key `key` resolves to and the latest revision of that key's
    /// generation, which expands it, or `None` when the key is no longer
    /// active.
    pub fn expanding(
        &self,
        key: &OccurrenceKeyV1,
    ) -> Result<Option<(OccurrenceKeyV1, &'a CommitmentV1)>, EngineError> {
        let Some(active) = self.resolve(key)? else {
            return Ok(None);
        };
        let latest = self.0.iter().rev().find(|c| {
            c.revision.identity == active.commitment_id
                && c.series_generation == active.series_generation
        });
        Ok(latest.map(|c| (active, *c)))
    }
}
fn resolve_validated(
    history: &[&CommitmentV1],
    key: &OccurrenceKeyV1,
) -> Result<Option<OccurrenceKeyV1>, EngineError> {
    let mut existed = false;
    for origin in history.iter().rev().filter(|c| {
        c.revision.identity == key.commitment_id && c.series_generation == key.series_generation
    }) {
        if occurrence_date(origin, key.ordinal.0)?.is_some() {
            existed = true;
            break;
        }
    }
    if !existed {
        return Err(EngineError::refused("occurrence"));
    }
    let mut current = key.clone();
    let mut visited = BTreeSet::new();
    for c in history {
        if !visited.insert(c.series_generation) {
            continue;
        }
        if let Some(s) = &c.supersession
            && current.series_generation == s.prior_generation
            && current.ordinal >= s.from_ordinal
        {
            match s.remaps.iter().find(|r| r.old == current) {
                Some(OccurrenceRemapV1 {
                    new: Some(target), ..
                }) => current = target.clone(),
                _ => return Ok(None),
            }
        }
    }
    let latest = history
        .iter()
        .rev()
        .find(|c| {
            c.revision.identity == current.commitment_id
                && c.series_generation == current.series_generation
        })
        .ok_or_else(|| EngineError::refused("occurrence"))?;
    Ok(occurrence_date(latest, current.ordinal.0)?.map(|_| current))
}
/// The matches of `commitment`'s identity, not already invalidated, whose
/// planned leg the revision removes or moves to another account or sign.
/// Each stored key resolves under the history that ends with `commitment`.
/// A key that no longer resolves leaves its match inactive, not invalid.
fn changed_matches(
    state: &DomainState,
    commitment: &CommitmentV1,
) -> Result<Vec<RecordId>, EngineError> {
    let records = state.records();
    let identity = commitment.revision.identity;
    let mut matches = (records.matches_of(identity))
        .filter(|m| !state.invalidated().contains_key(&m.id.into()))
        .peekable();
    if matches.peek().is_none() {
        return Ok(vec![]);
    }
    let history = CommitmentHistory::new(records.revisions(identity).chain([commitment]))?;
    let mut changed = vec![];
    for m in matches {
        let Some((active, latest)) = history.expanding(&m.occurrence)? else {
            continue;
        };
        let stored: &FinancialLegV1 = (records.find(m.economic_leg))
            .ok_or_else(|| EngineError::refused("economic_leg").naming(m.id))?;
        let sign = stored.movement.coefficient().signum();
        let kept = (planned_legs(latest, &active).iter())
            .find(|leg| leg.id == m.planned_leg)
            .is_some_and(|leg| {
                let base = match &leg.amounts {
                    PlanningAmountsV1::Nominal(nominal) => nominal,
                    PlanningAmountsV1::Range(r) => &r.base,
                };
                leg.account_id == stored.account_id && base.amount().coefficient().signum() == sign
            });
        if !kept {
            changed.push(m.id.into());
        }
    }
    Ok(changed)
}
/// The planned legs of active key `key`, which `latest` expands: a `Replace`
/// exception's legs for its ordinal when it has some, and `latest`'s legs
/// otherwise, as `CalendarEngine::expand` chooses them.
fn planned_legs<'a>(latest: &'a CommitmentV1, key: &OccurrenceKeyV1) -> &'a [PlannedLegV1] {
    let replaced = (latest.exceptions.iter())
        .find(|e| e.ordinal == key.ordinal)
        .map(|e| e.action.legs())
        .filter(|legs| !legs.is_empty());
    replaced.unwrap_or(&latest.legs)
}
fn validate_history(history: &[&CommitmentV1]) -> Result<(), EngineError> {
    if history.is_empty() {
        return Err(EngineError::refused("commitment_versions"));
    }
    let mut prior = None;
    for c in history {
        validate(c)?;
        validate_revision(prior, c)?;
        prior = Some(*c);
    }
    Ok(())
}
fn validate_revision(prior: Option<&CommitmentV1>, c: &CommitmentV1) -> Result<(), EngineError> {
    // Every revision retains its generation's established predecessor boundary.
    // All active nominal and exception dates are filtered by start, so checking
    // the bound here also protects expansion/resolution of retained histories.
    if c.supersession
        .as_ref()
        .is_some_and(|s| c.start.0 < s.not_before.0)
    {
        return Err(EngineError::refused("start"));
    }
    let refused = |field| Err(EngineError::refused(field));
    follows(prior.map(|p| (p.id.into(), &p.revision)), c.id, &c.revision)?;
    let Some(p) = prior else {
        return if c.series_generation != 1 {
            refused("series_generation")
        } else if c.supersession.is_some() {
            refused("supersession")
        } else {
            Ok(())
        };
    };
    if c.recurrence == p.recurrence {
        if c.series_generation != p.series_generation {
            return refused("series_generation");
        }
        if c.supersession != p.supersession {
            return refused("supersession");
        }
        return Ok(());
    }
    if c.series_generation
        != p.series_generation
            .checked_add(1)
            .ok_or_else(EngineError::precision)?
    {
        return refused("series_generation");
    }
    let s = c
        .supersession
        .as_ref()
        .ok_or_else(|| EngineError::refused("supersession"))?;
    if s.prior_version != p.revision.version {
        return refused("supersession.prior_version");
    }
    if s.prior_generation != p.series_generation {
        return refused("supersession.prior_generation");
    }
    if s.remaps.len() > 4000 {
        return refused("supersession.remaps");
    }
    let mut not_before = nominal(p, s.from_ordinal.0)?
        .ok_or_else(|| EngineError::refused("supersession.from_ordinal"))?;
    if let Some(inherited) = &p.supersession {
        not_before = not_before.max(inherited.not_before.0);
    }
    // Nominal pre-cutoff dates are strictly before the nominal cutoff. An active
    // date-shift exception can survive later, and must be strictly before every
    // new expectation. Carry that fact explicitly, even when a later generation
    // has an earlier anchor or retires all of its immediate predecessor's keys.
    for exception in &p.exceptions {
        if exception.ordinal < s.from_ordinal
            && let Some(date) = occurrence_date(p, exception.ordinal.0)?
        {
            not_before = not_before.max(date.next_day().ok_or_else(EngineError::precision)?);
        }
    }
    if s.not_before.0 != not_before {
        return refused("supersession.not_before");
    }
    if c.due_date.0 < c.start.0 {
        return refused("due_date");
    }
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for map in &s.remaps {
        if map.old.commitment_id != c.revision.identity
            || map.old.series_generation != p.series_generation
            || map.old.ordinal < s.from_ordinal
            || !sources.insert(map.old.ordinal)
            || occurrence_date(p, map.old.ordinal.0)?.is_none()
        {
            return refused("supersession.remaps.old");
        }
        if let Some(new) = &map.new
            && (new.commitment_id != c.revision.identity
                || new.series_generation != c.series_generation
                || !targets.insert(new.ordinal)
                || occurrence_date(c, new.ordinal.0)?.is_none())
        {
            return refused("supersession.remaps.new");
        }
    }
    Ok(())
}

fn occurrence_date(c: &CommitmentV1, ordinal: u64) -> Result<Option<Date>, EngineError> {
    let Some(mut date) = nominal(c, ordinal)? else {
        return Ok(None);
    };
    if let Some(e) = c.exceptions.iter().find(|e| e.ordinal.0 == ordinal) {
        let PlanningExceptionActionV1::Replace(r) = &e.action else {
            return Ok(None);
        };
        if let Some(d) = r.due_date {
            date = d.0;
        }
    }
    Ok((date >= c.start.0 && c.end.is_none_or(|end| date <= end.0)).then_some(date))
}
