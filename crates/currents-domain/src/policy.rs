//! Effective-dated dataset policy revisions (C09). A revision never changes
//! a bootstrap `DatasetPolicy` record or an earlier revision. The governing
//! lookup reads only revisions: never a bootstrap field, and never the latest
//! revision outside its effective dates.
use crate::audit_trail::AuditTrail;
use crate::catalog::{CatalogEngine, incomplete, unit};
use crate::position::PositionEngine;
use crate::reconciliation::derived_id;
use currents_types::{
    errors::EngineError,
    evidence::ImportReceiptV1,
    ids::{AccountId, ComponentId, ConnectionId, DatasetId, DatasetPolicyId, PolicyRevisionId},
    ledger::{AccountAliasV1, AccountClass, AccountComponentV1, UnitKind},
    policy::{
        DatasetDefinitionV1, DatasetPolicyRevisionV1, DatasetPolicyV1, FreshnessSourceV1,
        GoverningPolicyV1, PolicyChangeV1, PolicyReferenceV1, PolicySettingV1, SetDatasetPolicyV1,
    },
    queries::AccountScope,
    recognition::{AccountCatalogRevisionV1, AccountOriginV1},
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue},
};
use std::collections::BTreeSet;

pub struct PolicyEngine;

fn revisions(state: &DomainState) -> impl Iterator<Item = &DatasetPolicyRevisionV1> {
    state.records().of::<DatasetPolicyRevisionV1>()
}

/// The one dataset the state holds.
pub(crate) fn dataset(state: &DomainState) -> Result<&DatasetDefinitionV1, EngineError> {
    let mut found = state.records().of::<DatasetDefinitionV1>();
    let dataset = found.next().ok_or_else(incomplete)?;
    if let Some(second) = found.next() {
        return Err(EngineError::refused("id").naming(second.id));
    }
    Ok(dataset)
}

/// The dataset policy version `reference` names.
pub(crate) fn governing_policy<'s>(
    state: &'s DomainState,
    reference: &PolicyReferenceV1,
) -> Option<&'s DatasetPolicyV1> {
    state
        .records()
        .revisions(reference.identity)
        .find(|policy| policy.revision.version == reference.version)
}

/// Every connection an import receipt or an account alias names.
fn connections(state: &DomainState) -> BTreeSet<ConnectionId> {
    let mut found = BTreeSet::new();
    let records = state.records();
    for receipt in records.of::<ImportReceiptV1>() {
        found.insert(receipt.source.connection_id);
    }
    for alias in records.of::<AccountAliasV1>() {
        found.insert(alias.alias.source.connection_id);
    }
    for component in records.of::<AccountComponentV1>() {
        found.extend(component.aliases.iter().map(|a| a.source.connection_id));
    }
    for revision in records.of::<AccountCatalogRevisionV1>() {
        found.extend(
            revision
                .catalog
                .aliases
                .iter()
                .map(|a| a.source.connection_id),
        );
    }
    found
}

/// Whether `source` names a declared external asset or liability component,
/// whose manual observations a freshness threshold can label (ruling G3 on
/// #33).
fn manual_component(state: &DomainState, source: ComponentId) -> Result<bool, EngineError> {
    let Some(component) = state.records().find(source) else {
        return Ok(false);
    };
    let current = CatalogEngine::current(state, component.id)?;
    Ok(current.origin == AccountOriginV1::External
        && matches!(
            current.catalog.account_class,
            AccountClass::Asset | AccountClass::Liability
        ))
}

fn declared_accounts(state: &DomainState) -> BTreeSet<AccountId> {
    state
        .records()
        .of::<AccountComponentV1>()
        .map(|component| component.account_id)
        .collect()
}

fn distinct<T: Ord>(items: impl Iterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

/// The value a change adopts when it is known, after checking that its basis
/// names this dataset at or before the state's commit.
fn adopted<'a, T>(
    state: &DomainState,
    dataset: DatasetId,
    field: &'static str,
    change: &'a Option<PolicyChangeV1<T>>,
) -> Result<Option<&'a T>, EngineError> {
    let Some(change) = change else {
        return Ok(None);
    };
    if change.basis.dataset_id != dataset || change.basis.through_commit > state.through() {
        return Err(EngineError::refused(field));
    }
    Ok(match &change.value {
        SourceValue::Known(value) => Some(value),
        _ => None,
    })
}

fn contains(scope: &DateScope, day: Date) -> bool {
    scope.start.is_none_or(|start| start <= day) && scope.end.is_none_or(|end| day <= end)
}

/// A revision's ID derives from its family and version, so one family
/// version names one record and replay derives the ID again.
fn revision_id(policy_id: DatasetPolicyId, version: u32) -> Result<PolicyRevisionId, EngineError> {
    let bytes =
        serde_json::to_vec(&(policy_id, version)).map_err(|_| EngineError::refused("policy_id"))?;
    derived_id(b"currents/dataset-policy-revision/v1\0", &bytes)
}

/// The request a committed revision records.
pub(crate) fn request_of(revision: &DatasetPolicyRevisionV1) -> SetDatasetPolicyV1 {
    SetDatasetPolicyV1 {
        policy_id: revision.policy_id,
        prior_version: revision.prior_version,
        effective_scope: revision.effective_scope.clone(),
        ownership_perimeter: revision.ownership_perimeter.clone(),
        source_priority: revision.source_priority.clone(),
        freshness_thresholds: revision.freshness_thresholds.clone(),
        timezone: revision.timezone.clone(),
        reporting_currency: revision.reporting_currency.clone(),
    }
}

/// The value the highest-version revision in `in_effect` that sets the field
/// gives it.
fn setting<T: Clone>(
    in_effect: &[&DatasetPolicyRevisionV1],
    field: impl Fn(&DatasetPolicyRevisionV1) -> &Option<PolicyChangeV1<T>>,
) -> PolicySettingV1<T> {
    in_effect
        .iter()
        .find_map(|revision| {
            field(revision).as_ref().map(|change| PolicySettingV1::Set {
                version: revision.version,
                value: change.value.clone(),
            })
        })
        .unwrap_or(PolicySettingV1::NotSet)
}

impl PolicyEngine {
    /// Record an owner's policy change as the next revision of its family.
    /// The plan holds that one revision and changes no accounting.
    pub fn set(
        state: &DomainState,
        request: &SetDatasetPolicyV1,
    ) -> Result<DecisionPlan, EngineError> {
        if state.records().current(request.policy_id).is_none() {
            return Err(EngineError::refused("policy_id").naming(request.policy_id));
        }
        // A dataset has one revision family, and each revision follows the
        // family's latest.
        let mut latest = None;
        for revision in revisions(state) {
            if revision.policy_id != request.policy_id {
                return Err(EngineError::refused("policy_id").naming(revision.id));
            }
            latest = latest.max(Some(revision.version));
        }
        if request.prior_version != latest {
            return Err(EngineError::refused("prior_version"));
        }
        let version = match latest {
            None => 1,
            Some(latest) => latest
                .checked_add(1)
                .ok_or_else(|| EngineError::refused("prior_version"))?,
        };
        let scope = &request.effective_scope;
        if scope.basis != DateBasis::Effective
            || matches!((scope.start, scope.end), (Some(start), Some(end)) if start > end)
        {
            return Err(EngineError::refused("effective_scope"));
        }
        if request.ownership_perimeter.is_none()
            && request.source_priority.is_none()
            && request.freshness_thresholds.is_none()
            && request.timezone.is_none()
            && request.reporting_currency.is_none()
        {
            return Err(EngineError::refused("reporting_currency"));
        }
        let dataset = dataset(state)?.id;
        if let Some(entries) = adopted(
            state,
            dataset,
            "ownership_perimeter.basis",
            &request.ownership_perimeter,
        )? {
            let accounts = declared_accounts(state);
            if !distinct(entries.iter().map(|e| e.account_id))
                || entries
                    .iter()
                    .any(|e| !accounts.contains(&e.account_id) || !e.share.is_share())
            {
                return Err(EngineError::refused("ownership_perimeter.value"));
            }
        }
        let connections = connections(state);
        if let Some(order) = adopted(
            state,
            dataset,
            "source_priority.basis",
            &request.source_priority,
        )? && (!distinct(order.iter()) || order.iter().any(|s| !connections.contains(s)))
        {
            return Err(EngineError::refused("source_priority.value"));
        }
        if let Some(thresholds) = adopted(
            state,
            dataset,
            "freshness_thresholds.basis",
            &request.freshness_thresholds,
        )? {
            if !distinct(thresholds.iter().map(|t| t.source)) {
                return Err(EngineError::refused("freshness_thresholds.value.source"));
            }
            for threshold in thresholds {
                let known = match threshold.source {
                    FreshnessSourceV1::Connection(c) => connections.contains(&c),
                    FreshnessSourceV1::Component(c) => manual_component(state, c)?,
                };
                if threshold.seconds.0 == 0 || !known {
                    return Err(EngineError::refused("freshness_thresholds.value"));
                }
            }
        }
        adopted(state, dataset, "timezone.basis", &request.timezone)?;
        if let Some(currency) = adopted(
            state,
            dataset,
            "reporting_currency.basis",
            &request.reporting_currency,
        )? && unit(state, *currency)?.kind != UnitKind::Currency
        {
            return Err(EngineError::refused("reporting_currency.value"));
        }
        let revision = DatasetPolicyRevisionV1 {
            id: revision_id(request.policy_id, version)?,
            policy_id: request.policy_id,
            version,
            prior_version: request.prior_version,
            effective_scope: scope.clone(),
            ownership_perimeter: request.ownership_perimeter.clone(),
            source_priority: request.source_priority.clone(),
            freshness_thresholds: request.freshness_thresholds.clone(),
            timezone: request.timezone.clone(),
            reporting_currency: request.reporting_currency.clone(),
        };
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::DatasetPolicyRevision(revision)],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Dataset policy revision".into(),
            }),
        })
    }

    /// The components whose position response at `basis` differs once the
    /// planned `revision` applies, in ID order. Only the governing policy
    /// at the basis's requested date can change a response, so when the
    /// revision leaves it as it is, no component is affected. Otherwise each
    /// component is queried alone at the state's commit under the policy
    /// before and after, with pending adoptions read from `trail`. The
    /// query refuses a basis that names another commit. Positions are
    /// computed, so nothing stored needs invalidating.
    pub fn affected(
        state: &DomainState,
        trail: &AuditTrail,
        revision: &DatasetPolicyRevisionV1,
        basis: &ReadBasis,
    ) -> Result<Vec<ComponentId>, EngineError> {
        let day = crate::position::requested(state, basis)?;
        let before = Self::governing(state, day)?;
        let after = governing_among(revisions(state).chain([revision]), day)?;
        if before == after {
            return Ok(Vec::new());
        }
        let mut changed = Vec::new();
        for component in state.records().of::<AccountComponentV1>() {
            let scope = AccountScope {
                accounts: vec![],
                components: vec![component.id],
            };
            let answer =
                |policy| PositionEngine::query_governed(state, basis, &scope, Some(trail), policy);
            if answer(&before)? != answer(&after)? {
                changed.push(component.id);
            }
        }
        Ok(changed)
    }

    /// For each field, the value of the highest-version revision whose
    /// effective dates contain `day` and which sets that field, or `NotSet`.
    pub fn governing(state: &DomainState, day: Date) -> Result<GoverningPolicyV1, EngineError> {
        governing_among(revisions(state), day)
    }
}

/// The policy `PolicyEngine::governing` reads on `day` from `revisions`.
fn governing_among<'r>(
    revisions: impl Iterator<Item = &'r DatasetPolicyRevisionV1>,
    day: Date,
) -> Result<GoverningPolicyV1, EngineError> {
    let mut in_effect: Vec<&DatasetPolicyRevisionV1> = revisions
        .filter(|revision| contains(&revision.effective_scope, day))
        .collect();
    in_effect.sort_by_key(|revision| std::cmp::Reverse(revision.version));
    if !distinct(in_effect.iter().map(|r| r.version)) {
        return Err(EngineError::refused("version"));
    }
    Ok(GoverningPolicyV1 {
        ownership_perimeter: setting(&in_effect, |r| &r.ownership_perimeter),
        source_priority: setting(&in_effect, |r| &r.source_priority),
        freshness_thresholds: setting(&in_effect, |r| &r.freshness_thresholds),
        timezone: setting(&in_effect, |r| &r.timezone),
        reporting_currency: setting(&in_effect, |r| &r.reporting_currency),
    })
}
