//! Validated immutable account catalog revisions; native identity never changes.
use crate::replay::Overlay;
use currents_types::{
    amount::Amount,
    commands::{
        AccountingIntent, DecisionPlan, MetadataDeclarationV1, NoEffectV1, SetAccountCatalogV1,
    },
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{AccountId, ComponentId, RecordId, UnitId},
    ledger::{
        AccountAliasV1, AccountClass, AccountComponentV1, Lifecycle, NormalSign, UnitCatalogV1,
        UnitDefinition, UnitKind,
    },
    policy::{DatasetDefinitionV1, OwnershipPerimeterV1, OwnershipV1},
    recognition::{AccountCatalogRevisionV1, AccountOriginV1, CatalogRequestV1, ControlRoleV1},
    records::AuthoritativeRecordV1,
    state::{DomainState, RecordKind},
    time::{SourceValue, TemporalValue},
};
use std::collections::BTreeSet;

pub struct CatalogEngine;
pub(crate) fn incomplete() -> EngineError {
    EngineError {
        class: ErrorClass::IncompleteBasis,
        next_action: SafeNextAction::InspectEvidence,
        affected_scope: vec![],
        field: None,
    }
}
pub(crate) fn version(version: u32) -> Result<(), EngineError> {
    if version == 1 {
        Ok(())
    } else {
        Err(EngineError::version())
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
pub(crate) fn unit(state: &DomainState, id: UnitId) -> Result<UnitDefinition, EngineError> {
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
fn validate_aliases(state: &DomainState, request: &SetAccountCatalogV1) -> Result<(), EngineError> {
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
            AccountComponentV1::KIND,
            AccountCatalogRevisionV1::KIND,
            AccountAliasV1::KIND,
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
    let share = |o: &OwnershipV1| (u128::from(o.numerator.0), u128::from(o.denominator.0));
    let (numerator, denominator) = share(&request.ownership);
    for part in &parts {
        let Some(root) = state.records().find(*part) else {
            return Err(EngineError::refused("overlaps").naming(*part));
        };
        let current = CatalogEngine::current(state, *part)?;
        let (n, d) = share(&root.ownership);
        let listed = state
            .records()
            .of::<AccountComponentV1>()
            .any(|t| t.overlapping_components.contains(part));
        if current.catalog.lifecycle == Lifecycle::Closed
            || !root.overlapping_components.is_empty()
            || listed
            || n.checked_mul(denominator) != numerator.checked_mul(d)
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
        let Some(root) = state.records().find(component) else {
            return Err(EngineError::refused("component_id").naming(component));
        };
        let revisions: Vec<_> = state
            .records()
            .entries::<AccountCatalogRevisionV1>()
            .filter(|(_, r)| r.component_id == component)
            .collect();
        if revisions.is_empty() {
            return Ok(None);
        }
        let mut prior = None;
        let mut seen = BTreeSet::new();
        let mut current: Option<&AccountCatalogRevisionV1> = None;
        loop {
            let mut next = revisions.iter().filter(|(_, r)| r.prior_revision == prior);
            let Some((id, revision)) = next.next() else {
                break;
            };
            if next.next().is_some() || !seen.insert(revision.id) {
                return Err(EngineError::refused("prior_revision").naming(revision.id));
            }
            if *id != RecordId::from(revision.id) || RecordId::from(revision.id) == component.into()
            {
                return Err(EngineError::refused("id").naming(revision.id));
            }
            if revision.account_id != root.account_id {
                return Err(EngineError::refused("account_id").naming(revision.id));
            }
            if !same_identity(root, &revision.catalog) {
                return Err(EngineError::refused("catalog").naming(revision.id));
            }
            version(revision.schema_version)?;
            let boundary = origin(&revision.origin, root.account_class)?;
            if matches!(revision.origin, AccountOriginV1::Internal(_))
                && root.opening_boundary != boundary
            {
                return Err(EngineError::refused("origin").naming(revision.id));
            }
            if let Some(old) = current {
                if old.origin != revision.origin {
                    return Err(EngineError::refused("origin").naming(revision.id));
                }
                if old
                    .catalog
                    .aliases
                    .iter()
                    .any(|a| !revision.catalog.aliases.contains(a))
                {
                    return Err(EngineError::refused("catalog.aliases").naming(revision.id));
                }
            } else if root
                .aliases
                .iter()
                .any(|a| !revision.catalog.aliases.contains(a))
            {
                return Err(EngineError::refused("catalog.aliases").naming(revision.id));
            }
            validate_aliases(state, &revision.catalog)?;
            current = Some(revision);
            prior = Some(revision.id);
        }
        if seen.len() != revisions.len() {
            return Err(EngineError::refused("prior_revision").naming(component));
        }
        Ok(current.cloned())
    }
    pub fn set(
        state: &DomainState,
        request: &CatalogRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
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
        if request.ownership.denominator.0 == 0
            || request.ownership.numerator.0 > request.ownership.denominator.0
        {
            return Err(EngineError::refused("ownership"));
        }
        let u = unit(state, c.unit_id)?;
        let boundary = origin(&request.origin, c.account_class)?;
        role_unit(&request.origin, &u)?;
        validate_aliases(state, c)?;
        let mut records = vec![];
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
            let has_revision = state
                .records()
                .of::<AccountCatalogRevisionV1>()
                .any(|r| r.component_id == c.component_id);
            if has_revision {
                let current = Self::current(state, c.component_id)?;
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
            if request.origin == AccountOriginV1::External {
                let datasets: Vec<_> = state.records().of::<DatasetDefinitionV1>().collect();
                if datasets.len() != 1 {
                    return Err(incomplete());
                }
                // The owner-approved complete creation request is itself an
                // explicit new assertion. Prior account FKs cannot predeclare a
                // nonexistent account. Every applicable accepted assertion must
                // still agree; no default share or latest-perimeter selection.
                let assertions = datasets
                    .iter()
                    .map(|d| &d.ownership_perimeter)
                    .chain(
                        state
                            .records()
                            .of::<OwnershipPerimeterV1>()
                            .map(|p| &p.ownership),
                    )
                    .flatten()
                    .filter(|o| o.account_id == c.account_id);
                for assertion in assertions {
                    if assertion != &request.ownership {
                        return Err(incomplete());
                    }
                }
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
                schema_version: 1,
                component_id: c.component_id,
                account_id: c.account_id,
                prior_revision: request.prior_revision,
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
