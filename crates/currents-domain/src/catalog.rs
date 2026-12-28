//! Validated immutable account catalog revisions; native identity never changes.
use crate::paging::{Listing, Pager};
use crate::replay::Overlay;
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{AccountId, ComponentId, RecordId, UnitCatalogId, UnitId},
    ledger::{
        AccountAliasV1, AccountClass, AccountComponentV1, Lifecycle, NormalSign, UnitCatalogV1,
        UnitDefinition, UnitKind,
    },
    recognition::{
        AccountCatalogRevisionV1, AccountOriginV1, CatalogEntryV1, CatalogPageV1, CatalogRequestV1,
        ControlRoleV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    requests::SetAccountCatalogV1,
    results::{AccountingIntent, DecisionPlan, MetadataDeclarationV1, NoEffectV1},
    state::{DomainState, Kind},
    time::{ReadBasis, SourceValue, TemporalValue},
};
use serde_json::Value;
use std::collections::BTreeSet;

pub struct CatalogEngine;
pub(crate) fn incomplete() -> EngineError {
    EngineError {
        class: ErrorClass::IncompleteBasis,
        next_action: SafeNextAction::InspectEvidence,
        detail: None,
        affected_scope: vec![],
        field: None,
    }
}
/// `amount` converted between a source's convention and the journal's by
/// the account's normal sign. The journal is debit-positive, and a source
/// reports a credit-normal balance, such as a card's amount owed, as
/// positive. The conversion is its own inverse.
pub(crate) fn journal_sign(sign: NormalSign, amount: Amount) -> Result<Amount, EngineError> {
    match sign {
        NormalSign::Debit => Ok(amount),
        NormalSign::Credit => amount.checked_neg(),
    }
}
pub(crate) fn known_time(time: &TemporalValue) -> bool {
    matches!(
        time,
        TemporalValue::Date { .. } | TemporalValue::Instant { .. }
    )
}
/// The plan that declares `unit` in a new catalog `id` of its own: the
/// catalog record and the unit's metadata declaration. It refuses an `id`
/// any record holds, and a unit whose ID or code a catalog already holds.
pub(crate) fn new_unit(
    state: &DomainState,
    id: UnitCatalogId,
    unit: &UnitDefinition,
) -> Result<DecisionPlan, EngineError> {
    if state.records().contains_key(&id.into()) {
        return Err(EngineError::refused("unit_catalog").naming(id));
    }
    for catalog in state.records().of::<UnitCatalogV1>() {
        if (catalog.units.iter())
            .any(|old| old.id == unit.id || old.native_code == unit.native_code)
        {
            return Err(EngineError::refused("unit").naming(catalog.id));
        }
    }
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id,
            revision: RevisionV1::first(id),
            units: vec![unit.clone()],
        })],
        invalidations: vec![],
        accounting: AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: vec![],
            units: vec![unit.clone()],
        }),
    })
}
/// The catalog's definition of unit `id`.
pub fn unit(state: &DomainState, id: UnitId) -> Result<UnitDefinition, EngineError> {
    unit_in(state.records().into(), id)
}
/// The account's components, in ID order.
pub(crate) fn components(state: &DomainState, account: AccountId) -> Vec<&AccountComponentV1> {
    state
        .records()
        .of::<AccountComponentV1>()
        .filter(|c| c.account_id == account)
        .collect()
}
/// The unit catalogs' one definition of `id` among `records`.
pub(crate) fn unit_in(records: Overlay<'_>, id: UnitId) -> Result<UnitDefinition, EngineError> {
    let mut found = None;
    for catalog in records.of::<UnitCatalogV1>() {
        for unit in &catalog.units {
            if unit.id == id {
                unit.validate()?;
                if found.as_ref().is_some_and(|old| old != unit) {
                    return Err(EngineError::refused("units").naming(catalog.id));
                }
                found = Some(unit.clone());
            }
        }
    }
    found.ok_or_else(incomplete)
}
fn origin(
    origin: &AccountOriginV1,
    class: AccountClass,
) -> Result<SourceValue<TemporalValue>, EngineError> {
    match origin {
        AccountOriginV1::External => {
            if !matches!(class, AccountClass::Asset | AccountClass::Liability) {
                return Err(EngineError::refused("catalog.account_class"));
            }
            Ok(SourceValue::Unknown)
        }
        AccountOriginV1::Internal(control) => {
            let expected = match control.role {
                ControlRoleV1::UnresolvedEquity
                | ControlRoleV1::OpeningEquity
                | ControlRoleV1::QuantityControl
                | ControlRoleV1::DisposalClearing
                | ControlRoleV1::ExchangeControl => AccountClass::Equity,
                ControlRoleV1::IncomeFlow | ControlRoleV1::RealizedGain => AccountClass::Income,
                ControlRoleV1::ExpenseFlow => AccountClass::Expense,
                ControlRoleV1::Clearing
                | ControlRoleV1::TaxPrepayment
                | ControlRoleV1::InvestmentCarrying => AccountClass::Asset,
            };
            if class != expected {
                return Err(EngineError::refused("catalog.account_class"));
            }
            if !known_time(&control.created_at) {
                return Err(EngineError::refused("origin.created_at"));
            }
            Ok(SourceValue::Known(control.created_at.clone()))
        }
    }
}
/// Each control role accepts only the unit kind it is for: quantity control
/// a security unit, carrying amount, disposal clearing, exchange control and
/// realized gain a currency, transfer clearing any unit, and every other role
/// any unit but a security.
fn role_unit(origin: &AccountOriginV1, unit: &UnitDefinition) -> Result<(), EngineError> {
    let AccountOriginV1::Internal(control) = origin else {
        return Ok(());
    };
    let fits = match control.role {
        ControlRoleV1::QuantityControl => unit.kind == UnitKind::Security,
        ControlRoleV1::InvestmentCarrying
        | ControlRoleV1::DisposalClearing
        | ControlRoleV1::ExchangeControl
        | ControlRoleV1::RealizedGain => unit.kind == UnitKind::Currency,
        ControlRoleV1::Clearing => true,
        _ => unit.kind != UnitKind::Security,
    };
    if fits {
        Ok(())
    } else {
        Err(EngineError::refused("catalog.unit_id"))
    }
}
fn same_identity(root: &AccountComponentV1, catalog: &SetAccountCatalogV1) -> bool {
    root.id == catalog.component_id
        && root.account_id == catalog.account_id
        && root.account_class == catalog.account_class
        && root.unit_id == catalog.unit_id
        && root.normal_sign == catalog.normal_sign
}
pub(crate) fn validate_aliases(
    state: &DomainState,
    request: &SetAccountCatalogV1,
) -> Result<(), EngineError> {
    if request.aliases.len() > 256 {
        return Err(EngineError::refused("catalog.aliases"));
    }
    for (i, alias) in request.aliases.iter().enumerate() {
        if alias.source.source.is_empty()
            || alias.original_id.is_empty()
            || alias.original_id.len() > 1024
            || alias.source.source.len() > 128
            || request.aliases[..i].contains(alias)
        {
            return Err(EngineError::refused("catalog.aliases"));
        }
        for (_, record) in state.records().of_kinds(&[
            Kind::of::<AccountComponentV1>(),
            Kind::of::<AccountCatalogRevisionV1>(),
            Kind::of::<AccountAliasV1>(),
        ]) {
            let binding = match record {
                AuthoritativeRecordV1::AccountComponent(a) => {
                    Some((a.account_id, a.aliases.as_slice()))
                }
                AuthoritativeRecordV1::AccountCatalogRevision(r) => {
                    Some((r.account_id, r.catalog.aliases.as_slice()))
                }
                AuthoritativeRecordV1::AccountAlias(a)
                    if a.alias == *alias && a.account_id != request.account_id =>
                {
                    return Err(EngineError::refused("catalog.aliases").naming(a.id));
                }
                _ => None,
            };
            if binding.is_some_and(|(account, aliases)| {
                account != request.account_id && aliases.contains(alias)
            }) {
                return Err(EngineError::refused("catalog.aliases"));
            }
        }
    }
    Ok(())
}
/// The parts a new total component overlaps, sorted. Each part is an
/// already declared, open component that is not itself a total, that no
/// other total lists, and whose ownership share equals the total's.
fn overlaps(
    state: &DomainState,
    request: &CatalogRequestV1,
) -> Result<Vec<ComponentId>, EngineError> {
    let parts: BTreeSet<ComponentId> = request.overlaps.iter().copied().collect();
    if parts.len() != request.overlaps.len() || parts.len() > 256 {
        return Err(EngineError::refused("overlaps"));
    }
    for part in &parts {
        let Some(root) = state.records().find(*part) else {
            return Err(EngineError::refused("overlaps").naming(*part));
        };
        let current = CatalogEngine::current(state, *part)?;
        let listed = state
            .records()
            .of::<AccountComponentV1>()
            .any(|t| t.overlapping_components.contains(part));
        if current.catalog.lifecycle == Lifecycle::Closed
            || !root.overlapping_components.is_empty()
            || listed
            || root.ownership.share != request.ownership.share
        {
            return Err(EngineError::refused("overlaps").naming(*part));
        }
    }
    Ok(parts.into_iter().collect())
}
impl CatalogEngine {
    /// The current catalog revision of `component`. A component with no
    /// revision yet has an incomplete basis.
    pub fn current(
        state: &DomainState,
        component: ComponentId,
    ) -> Result<AccountCatalogRevisionV1, EngineError> {
        Self::latest(state, component)?.ok_or_else(incomplete)
    }
    /// The current catalog revision of `component`, or `None` when it has
    /// no revision yet.
    pub(crate) fn latest(
        state: &DomainState,
        component: ComponentId,
    ) -> Result<Option<AccountCatalogRevisionV1>, EngineError> {
        let records = state.records();
        if records.find(component).is_none() {
            return Err(EngineError::refused("component_id").naming(component));
        }
        let chain = records
            .of::<AccountCatalogRevisionV1>()
            .find(|r| r.component_id == component);
        Ok(chain
            .and_then(|r| records.current(r.revision.identity))
            .cloned())
    }
    /// One page of the catalog entries of `state`, in component ID order,
    /// starting after `cursor`. Each entry gives its component's latest
    /// revision, or the component's own fields when a genesis record
    /// declared it with no revision. A basis other than `state`'s commit is
    /// stale, and a cursor that another basis or listing issued is refused
    /// on `page_cursor`.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        cursor: Option<&str>,
    ) -> Result<CatalogPageV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(crate::dependencies::stale());
        }
        let mut found = vec![];
        for root in state.records().of::<AccountComponentV1>() {
            let entry = match Self::latest(state, root.id)? {
                Some(current) => CatalogEntryV1 {
                    component: root.id,
                    revision: Some(current.id),
                    catalog: current.catalog,
                    ownership: root.ownership.clone(),
                    origin: Some(current.origin),
                },
                None => CatalogEntryV1 {
                    component: root.id,
                    revision: None,
                    catalog: SetAccountCatalogV1 {
                        account_id: root.account_id,
                        component_id: root.id,
                        account_class: root.account_class,
                        unit_id: root.unit_id,
                        normal_sign: root.normal_sign,
                        aliases: root.aliases.clone(),
                        lifecycle: root.lifecycle,
                        display_name: root.display_name.clone(),
                    },
                    ownership: root.ownership.clone(),
                    origin: None,
                },
            };
            found.push((root.id, entry));
        }
        let pager = Pager::new(Listing::Catalog, basis, &Value::Null)?;
        let (entries, next_cursor) = crate::history::paged(&pager, cursor, found)?;
        Ok(CatalogPageV1 {
            entries,
            next_cursor,
        })
    }
    pub fn set(
        state: &DomainState,
        request: &CatalogRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let c = &request.catalog;
        let expected_sign = match c.account_class {
            AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
            _ => NormalSign::Credit,
        };
        if RecordId::from(c.component_id) == request.revision_id.into()
            || state.records().contains_key(&request.revision_id.into())
        {
            return Err(EngineError::refused("revision_id").naming(request.revision_id));
        }
        if c.normal_sign != expected_sign {
            return Err(EngineError::refused("catalog.normal_sign"));
        }
        if c.display_name.trim().is_empty() || c.display_name.len() > 1024 {
            return Err(EngineError::refused("catalog.display_name"));
        }
        if request.ownership.account_id != c.account_id {
            return Err(EngineError::refused("ownership.account_id"));
        }
        if !request.ownership.share.is_share() {
            return Err(EngineError::refused("ownership"));
        }
        let u = unit(state, c.unit_id)?;
        let boundary = origin(&request.origin, c.account_class)?;
        role_unit(&request.origin, &u)?;
        validate_aliases(state, c)?;
        let mut records = vec![];
        let mut revision = RevisionV1::first(request.revision_id);
        let accounting = if let Some(record) = state.records().get(&c.component_id.into()) {
            let AuthoritativeRecordV1::AccountComponent(root) = record else {
                return Err(EngineError::refused("catalog.component_id").naming(c.component_id));
            };
            // Overlaps are declared only when the total is created.
            if !same_identity(root, c) {
                return Err(EngineError::refused("catalog").naming(c.component_id));
            }
            if root.ownership != request.ownership {
                return Err(EngineError::refused("ownership").naming(c.component_id));
            }
            if !request.overlaps.is_empty() {
                return Err(EngineError::refused("overlaps").naming(c.component_id));
            }
            if let Some(current) = Self::latest(state, c.component_id)? {
                if request.prior_revision != Some(current.id) {
                    return Err(EngineError::refused("prior_revision").naming(current.id));
                }
                if request.origin != current.origin {
                    return Err(EngineError::refused("origin").naming(current.id));
                }
                if current
                    .catalog
                    .aliases
                    .iter()
                    .any(|a| !c.aliases.contains(a))
                {
                    return Err(EngineError::refused("catalog.aliases").naming(current.id));
                }
                revision = current
                    .revision
                    .after(current.id)
                    .ok_or_else(|| EngineError::refused("prior_revision").naming(current.id))?;
            } else {
                if request.prior_revision.is_some() {
                    return Err(EngineError::refused("prior_revision").naming(c.component_id));
                }
                if root.aliases.iter().any(|a| !c.aliases.contains(a)) {
                    return Err(EngineError::refused("catalog.aliases").naming(c.component_id));
                }
                if matches!(request.origin, AccountOriginV1::Internal(_))
                    && root.opening_boundary != boundary
                {
                    return Err(EngineError::refused("origin").naming(c.component_id));
                }
            }
            AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Immutable catalog metadata revision only".into(),
            })
        } else {
            if request.prior_revision.is_some() {
                return Err(EngineError::refused("prior_revision"));
            }
            if state
                .records()
                .of::<AccountComponentV1>()
                .any(|a| a.account_id == c.account_id)
            {
                return Err(EngineError::refused("catalog.account_id"));
            }
            let account = AccountComponentV1 {
                id: c.component_id,
                account_id: c.account_id,
                account_class: c.account_class,
                unit_id: c.unit_id,
                normal_sign: c.normal_sign,
                aliases: c.aliases.clone(),
                ownership: request.ownership.clone(),
                coverage: vec![],
                opening_boundary: boundary,
                overlapping_components: overlaps(state, request)?,
                lifecycle: c.lifecycle,
                display_name: c.display_name.clone(),
            };
            records.push(AuthoritativeRecordV1::AccountComponent(account.clone()));
            AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
                accounts: vec![account],
                units: vec![u],
            })
        };
        records.push(AuthoritativeRecordV1::AccountCatalogRevision(
            AccountCatalogRevisionV1 {
                id: request.revision_id,
                revision,
                component_id: c.component_id,
                account_id: c.account_id,
                catalog: c.clone(),
                origin: request.origin.clone(),
            },
        ));
        Ok(DecisionPlan {
            records,
            invalidations: vec![c.component_id.into()],
            accounting,
        })
    }
}
