//! Pure commitment decisions and explicit series retirement, never journal writes.
use crate::calendar::{CalendarEngine, nominal, validate};
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    ids::RecordId,
    ledger::AccountComponentV1,
    planning::{
        CommitmentV1, OccurrenceKeyV1, OccurrenceRemapV1, OccurrenceV1, PlanningExceptionActionV1,
    },
    policy::DatasetDefinitionV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue},
};
use std::collections::BTreeSet;

pub struct CommitmentEngine {
    calendar: CalendarEngine,
}
impl CommitmentEngine {
    pub fn new(calendar: CalendarEngine) -> Self {
        Self { calendar }
    }
    pub fn set(
        &self,
        state: &DomainState,
        commitment: &CommitmentV1,
    ) -> Result<DecisionPlan, EngineError> {
        self.calendar.expand(commitment, commitment.start.0, 1)?;
        let mut datasets = state.records().of::<DatasetDefinitionV1>();
        let confirmed = datasets.next().is_some_and(|d| {
            d.household_timezone == SourceValue::Known(commitment.calendar_data.timezone.clone())
        });
        if !confirmed || datasets.next().is_some() {
            return Err(EngineError::invalid());
        }
        for leg in commitment
            .legs
            .iter()
            .chain(commitment.exceptions.iter().flat_map(|e| &e.legs))
        {
            let account = state
                .records()
                .of::<AccountComponentV1>()
                .find(|a| a.account_id == leg.account_id)
                .ok_or_else(EngineError::invalid)?;
            for amount in [
                &leg.amounts.nominal,
                &leg.amounts.low,
                &leg.amounts.base,
                &leg.amounts.high,
            ] {
                if matches!(amount, SourceValue::Known(amount) if amount.unit_id != account.unit_id)
                {
                    return Err(EngineError::invalid());
                }
            }
        }
        let id = RecordId::from(commitment.id);
        let prior = match state.records().get(&id) {
            Some(AuthoritativeRecordV1::Commitment(c)) => Some(c),
            Some(_) => return Err(EngineError::invalid()),
            None => None,
        };
        if let Some(previous) = prior {
            validate(previous)?;
        }
        validate_revision(prior, commitment)?;
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::Commitment(commitment.clone())],
            invalidations: prior.map_or_else(Vec::new, |_| vec![id]),
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Commitment changes planning expectations only".into(),
            }),
        })
    }
    /// Expand each latest immutable series revision, removing superseded keys.
    /// Remaps preserve allocation identity for the later matching owner; they
    /// never add a second expectation alongside the target's own occurrence.
    pub fn expand_history(
        &self,
        history: &[CommitmentV1],
        start: Date,
        months: u8,
    ) -> Result<Vec<OccurrenceV1>, EngineError> {
        validate_history(history)?;
        let mut out = vec![];
        for (i, c) in history.iter().enumerate() {
            if history
                .get(i.checked_add(1).ok_or_else(EngineError::precision)?)
                .is_some_and(|next| next.series_generation == c.series_generation)
            {
                continue;
            }
            for o in self.calendar.expand(c, start, months)? {
                if resolve_validated(history, &o.key)? == Some(o.key.clone()) {
                    out.push(o);
                }
            }
        }
        out.sort_by_key(|o| (o.due_date.0, o.key.series_generation, o.key.ordinal));
        Ok(out)
    }
}
/// Resolve keys and their attached matches through all accepted transitions.
/// None means a historically valid key is no longer active; keys that never
/// existed are invalid. No allocation amount is changed here.
pub fn resolve_occurrence(
    history: &[CommitmentV1],
    key: &OccurrenceKeyV1,
) -> Result<Option<OccurrenceKeyV1>, EngineError> {
    validate_history(history)?;
    resolve_validated(history, key)
}
fn resolve_validated(
    history: &[CommitmentV1],
    key: &OccurrenceKeyV1,
) -> Result<Option<OccurrenceKeyV1>, EngineError> {
    let mut existed = false;
    for origin in history
        .iter()
        .rev()
        .filter(|c| c.id == key.commitment_id && c.series_generation == key.series_generation)
    {
        if occurrence_date(origin, key.ordinal.0)?.is_some() {
            existed = true;
            break;
        }
    }
    if !existed {
        return Err(EngineError::invalid());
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
        .find(|c| c.id == current.commitment_id && c.series_generation == current.series_generation)
        .ok_or_else(EngineError::invalid)?;
    Ok(occurrence_date(latest, current.ordinal.0)?.map(|_| current))
}
fn validate_history(history: &[CommitmentV1]) -> Result<(), EngineError> {
    if history.is_empty() {
        return Err(EngineError::invalid());
    }
    let mut prior = None;
    for c in history {
        validate(c)?;
        validate_revision(prior, c)?;
        prior = Some(c);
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
        return Err(EngineError::invalid());
    }
    let Some(p) = prior else {
        return if c.version == 1 && c.series_generation == 1 && c.supersession.is_none() {
            Ok(())
        } else {
            Err(EngineError::invalid())
        };
    };
    if c.id != p.id
        || c.version
            != p.version
                .checked_add(1)
                .ok_or_else(EngineError::precision)?
    {
        return Err(EngineError::invalid());
    }
    if c.recurrence == p.recurrence {
        if c.series_generation != p.series_generation || c.supersession != p.supersession {
            return Err(EngineError::invalid());
        }
        return Ok(());
    }
    if c.series_generation
        != p.series_generation
            .checked_add(1)
            .ok_or_else(EngineError::precision)?
    {
        return Err(EngineError::invalid());
    }
    let s = c.supersession.as_ref().ok_or_else(EngineError::invalid)?;
    if s.prior_version != p.version
        || s.prior_generation != p.series_generation
        || s.remaps.len() > 4000
    {
        return Err(EngineError::invalid());
    }
    let mut not_before = nominal(p, s.from_ordinal.0)?.ok_or_else(EngineError::invalid)?;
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
    if s.not_before.0 != not_before || c.due_date.0 < c.start.0 {
        return Err(EngineError::invalid());
    }
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for map in &s.remaps {
        if map.old.commitment_id != c.id
            || map.old.series_generation != p.series_generation
            || map.old.ordinal < s.from_ordinal
            || !sources.insert(map.old.ordinal)
            || occurrence_date(p, map.old.ordinal.0)?.is_none()
        {
            return Err(EngineError::invalid());
        }
        if let Some(new) = &map.new
            && (new.commitment_id != c.id
                || new.series_generation != c.series_generation
                || !targets.insert(new.ordinal)
                || occurrence_date(c, new.ordinal.0)?.is_none())
        {
            return Err(EngineError::invalid());
        }
    }
    Ok(())
}

fn occurrence_date(c: &CommitmentV1, ordinal: u64) -> Result<Option<Date>, EngineError> {
    let Some(mut date) = nominal(c, ordinal)? else {
        return Ok(None);
    };
    if let Some(e) = c.exceptions.iter().find(|e| e.ordinal.0 == ordinal) {
        if matches!(
            e.action,
            PlanningExceptionActionV1::Skip | PlanningExceptionActionV1::Cancel
        ) {
            return Ok(None);
        }
        if let Some(d) = e.due_date {
            date = d.0;
        }
    }
    Ok((date >= c.start.0 && c.end.is_none_or(|end| date <= end.0)).then_some(date))
}
