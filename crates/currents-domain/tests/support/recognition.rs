//! Synthetic pure-domain fixtures. Service tests persist real content and declare actual native accounts.
use currents_domain::catalog::CatalogEngine;
use currents_types::segments::{MovementBackfillV1, SegmentBackfillV1, SegmentReplacementV1};
use currents_types::{
    accounting::{
        AccountingIndexV1, BookkeepingFallbackV1, DateConversionPolicyV1, DateConversionV1,
        NativeAccountMappingV1,
    },
    amount::Amount,
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, EvidenceAllocationV1,
        MovementFacetV1, ObservationKind, ObservationVersionV1, ParseProductV1, SourceIdentityV1,
    },
    ids::{
        AccountId, CommitSeq, DatasetId, Digest, Fraction, Id, LegId, ObservationId, RecognitionId,
        UnitId,
    },
    ledger::{
        AccountClass, AuthorityKind, DecisionKind, FinancialEventV1, FinancialLegV1,
        InterpretationV1, Lifecycle, NormalSign, PostingV1, RecognitionKind, RecognitionV1,
        UnitCatalogV1, UnitDefinition, UnitKind,
    },
    measure::Money,
    policy::{DatePolicyReferenceV1, OwnershipV1, PolicyReferenceV1},
    recognition::{
        AccountOriginV1, ActivityAdoptionV1, ActivityKindV1, ActivityRequestV1, ActivityStatusV1,
        AdoptedLegV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, MovementActivityV1,
        OpeningBasisV1, PostedActivityV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    requests::SetAccountCatalogV1,
    results::{AccountingIntent, DecisionPlan, NativeHead},
    state::DomainState,
    time::{Date, DateBasis, DateScope, SourceValue, TemporalValue},
};
use serde_json::json;
pub fn id<T: Id>(n: u32) -> T {
    T::new(uuid::Uuid::parse_str(&format!("00000000-0000-0000-0000-{n:012}")).unwrap()).unwrap()
}

/// The one recognition a plan's accounting intent holds.
pub fn only_recognition(plan: &DecisionPlan) -> &RecognitionV1 {
    match &plan.accounting {
        AccountingIntent::Recognitions(recognitions) => match recognitions.as_slice() {
            [recognition] => recognition,
            _ => panic!("one recognition"),
        },
        _ => panic!("one recognition"),
    }
}

pub fn date(day: &str) -> TemporalValue {
    serde_json::from_value(json!({"kind":"Date","civil":day,"original_text":day})).unwrap()
}

pub fn state() -> DomainState {
    let mut state = DomainState::default();
    let mut dataset = serde_json::from_str::<Vec<AuthoritativeRecordV1>>(include_str!(
        "../../../../fixtures/contracts/v1/records.json"
    ))
    .unwrap()
    .into_iter()
    .find_map(|r| match r {
        AuthoritativeRecordV1::Dataset(d) => Some(d),
        _ => None,
    })
    .unwrap();
    dataset.id = id::<DatasetId>(100);
    dataset.unit_catalog = id(101);
    dataset.ownership_perimeter = vec![];
    state
        .records_mut()
        .insert(id(100), AuthoritativeRecordV1::Dataset(dataset));
    state.records_mut().insert(
        id(101),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(101),
            revision: RevisionV1::first(id(101)),
            units: vec![UnitDefinition {
                id: id::<UnitId>(1),
                exponent: 2,
                native_code: "USD".into(),
                kind: UnitKind::Currency,
            }],
        }),
    );
    state
}

pub fn catalog() -> CatalogRequestV1 {
    CatalogRequestV1 {
        revision_id: id(12),
        prior_revision: None,
        catalog: SetAccountCatalogV1 {
            account_id: id::<AccountId>(10),
            component_id: id(11),
            account_class: AccountClass::Asset,
            unit_id: id::<UnitId>(1),
            normal_sign: NormalSign::Debit,
            aliases: vec![],
            lifecycle: Lifecycle::Open,
            display_name: "Synthetic checking".into(),
        },
        ownership: OwnershipV1 {
            account_id: id::<AccountId>(10),
            share: Fraction::ONE,
        },
        origin: AccountOriginV1::External,
        overlaps: vec![],
    }
}

pub fn apply(state: &mut DomainState, plan: &DecisionPlan) {
    for record in &plan.records {
        let value = serde_json::to_value(record).unwrap();
        let id = serde_json::from_value(value["value"]["id"].clone()).unwrap();
        state.records_mut().insert(id, record.clone());
    }
    let through = CommitSeq(state.through().0 + 1);
    state.set_through(through);
    if let Some(index) = state.accounting_mut() {
        index.prefix.through = through;
    }
}

pub fn amount(value: i128) -> Amount {
    Amount::new(value, 0, id::<UnitId>(1)).unwrap()
}

/// `amount` as money. Unit 1 is the fixture's USD.
pub fn as_money(amount: Amount) -> Money {
    Money::new(amount.coefficient(), amount.scale(), amount.unit_id()).unwrap()
}

/// `amount(value)` as money.
pub fn dollars(value: i128) -> Money {
    as_money(amount(value))
}

/// `amount` with `by` added to its coefficient.
pub fn shifted(amount: Amount, by: i128) -> Amount {
    Amount::new(amount.coefficient() + by, amount.scale(), amount.unit_id()).unwrap()
}

/// `amount`'s digits in `unit`.
pub fn in_unit(amount: Amount, unit: UnitId) -> Amount {
    Amount::new(amount.coefficient(), amount.scale(), unit).unwrap()
}

pub fn interpretation() -> InterpretationV1 {
    InterpretationV1 {
        kind: DecisionKind::Interpretation,
        authority: AuthorityKind::Owner,
        evidence: vec![id(200)],
        reason: "Explicit synthetic adoption".into(),
    }
}

pub fn evidence(
    state: &mut DomainState,
    n: u32,
    value: i128,
    prior: Option<ObservationId>,
) -> SourceFacetBindingV1 {
    let source = SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(102),
        device_id: None,
    };
    let revision = match prior {
        Some(prior) => {
            let prior = state.records().find(prior).expect("prior observation");
            prior.revision.after(prior.id).unwrap()
        }
        None => RevisionV1::first(id(n)),
    };
    let observation = ObservationVersionV1 {
        id: id(n),
        revision,
        source,
        original_ids: vec!["fixture-only".into()],
        sanitized_representation: "synthetic".into(),
        reported_fields: vec![],
        temporal: date("2026-11-01"),
        semantic_kind: ObservationKind::Movement,
        tombstone_of: None,
        content_digest: Digest([0; 32]),
    };
    state.records_mut().insert(
        id(n),
        AuthoritativeRecordV1::ObservationVersion(observation),
    );
    let binding = SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: id(900),
        amount: amount(value),
    };
    state.records_mut().insert(
        id(n + 1),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: binding.facet,
                    kind: ObservationKind::Movement,
                    amount: SourceValue::Known(binding.amount),
                    temporal: date("2026-11-01"),
                }],
            },
            balance_kinds: vec![],
        }),
    );
    binding
}

pub fn activity_state() -> DomainState {
    let mut state = state();
    let plan = CatalogEngine::set(&state, &catalog()).unwrap();
    apply(&mut state, &plan);
    let mut policy = serde_json::from_str::<Vec<AuthoritativeRecordV1>>(include_str!(
        "../../../../fixtures/contracts/v1/records.json"
    ))
    .unwrap()
    .into_iter()
    .find_map(|r| match r {
        AuthoritativeRecordV1::DatasetPolicy(p) => Some(p),
        _ => None,
    })
    .unwrap();
    policy.id = id(104);
    policy.revision = RevisionV1::first(policy.id);
    state
        .records_mut()
        .insert(id(104), AuthoritativeRecordV1::DatasetPolicy(policy));
    state
}

pub fn pending(binding: SourceFacetBindingV1, n: u32) -> ActivityRequestV1 {
    let mut adopted_interpretation = interpretation();
    adopted_interpretation.evidence = vec![binding.observation.into()];
    let leg = FinancialLegV1 {
        id: id::<LegId>(n + 1),
        event_id: id(n + 2),
        account_id: id::<AccountId>(10),
        movement: binding.amount,
        allocations: vec![EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        }],
        effective: date("2026-11-01"),
        posting: date("2026-11-01"),
        unresolved_residual: SourceValue::Absent,
        interpretation: SourceValue::Known(adopted_interpretation.clone()),
    };
    ActivityRequestV1 {
        adoption_id: id(n),
        event: FinancialEventV1 {
            id: id(n + 2),
            legs: vec![leg.id],
            interpretation: SourceValue::Known(adopted_interpretation.clone()),
        },
        legs: vec![AdoptedLegV1 {
            leg,
            sources: vec![binding],
        }],
        status: ActivityStatusV1::Pending,
        interpretation: adopted_interpretation,
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    }
}

pub fn monetary_state() -> DomainState {
    let mut state = activity_state();
    for (n, role, class, sign) in [
        (
            30,
            ControlRoleV1::ExpenseFlow,
            AccountClass::Expense,
            NormalSign::Debit,
        ),
        (
            40,
            ControlRoleV1::UnresolvedEquity,
            AccountClass::Equity,
            NormalSign::Credit,
        ),
        (
            50,
            ControlRoleV1::OpeningEquity,
            AccountClass::Equity,
            NormalSign::Credit,
        ),
    ] {
        let mut request = catalog();
        request.revision_id = id(n + 2);
        request.catalog.component_id = id(n + 1);
        request.catalog.account_id = id::<AccountId>(n);
        request.ownership.account_id = request.catalog.account_id;
        request.catalog.account_class = class;
        request.catalog.normal_sign = sign;
        request.origin = AccountOriginV1::Internal(InternalAccountV1 {
            role,
            created_at: date("2026-01-01"),
        });
        let plan = CatalogEngine::set(&state, &request).unwrap();
        apply(&mut state, &plan);
    }
    let policy = DateConversionPolicyV1 {
        id: id(103),
        revision: RevisionV1 {
            identity: id(103),
            version: 1,
            prior: None,
        },
        conversion: DateConversionV1::CivilOnly,
        bookkeeping: BookkeepingFallbackV1::RequirePosting,
    };
    state
        .records_mut()
        .insert(id(103), AuthoritativeRecordV1::DateConversionPolicy(policy));
    let mut index = AccountingIndexV1::empty(NativeHead {
        semantics_version: 1,
        checkpoint: Digest([0; 32]),
    });
    index.prefix.through = state.through();
    index.calendar_declared = true;
    for record in state.records().values() {
        match record {
            AuthoritativeRecordV1::UnitCatalog(c) => {
                for unit in &c.units {
                    index.units.insert(unit.id, unit.clone());
                }
            }
            AuthoritativeRecordV1::AccountComponent(c) => {
                index.accounts.insert(
                    c.account_id,
                    NativeAccountMappingV1 {
                        account_id: c.account_id,
                        unit_id: c.unit_id,
                        account_class: c.account_class,
                        path: format!("Currents:A{}", c.account_id.uuid().simple()),
                    },
                );
            }
            _ => {}
        }
    }
    state.set_accounting(index);
    state
}

/// The activity recognition that posted `request` derives: its postings,
/// its legs' allocations, and a scope over its civil effective dates.
pub fn recognized(request: &ActivityRequestV1) -> RecognitionV1 {
    let terms = request.terms().unwrap();
    let days: Vec<Date> = terms
        .postings
        .iter()
        .filter_map(|p| match p.effective {
            TemporalValue::Date { civil, .. } => Some(civil),
            _ => None,
        })
        .collect();
    RecognitionV1 {
        id: terms.recognition_id,
        lineage: terms.lineage,
        postings: terms.postings.clone(),
        kind: RecognitionKind::Activity,
        evidence_allocations: request
            .legs
            .iter()
            .flat_map(|l| l.leg.allocations.clone())
            .collect(),
        leg_ids: request.event.legs.clone(),
        scope: DateScope {
            start: days.iter().min().copied(),
            end: days.iter().max().copied(),
            basis: DateBasis::Effective,
        },
        bookkeeping_date: terms.bookkeeping_date.clone(),
        date_policy: terms.date_policy.clone(),
    }
}

pub fn posted(binding: SourceFacetBindingV1, n: u32, counter: u32) -> ActivityRequestV1 {
    let mut request = pending(binding.clone(), n);
    let terms = RecognitionTermsV1 {
        recognition_id: id::<RecognitionId>(n + 3),
        lineage: id(n + 4),
        postings: vec![
            PostingV1 {
                id: id(n + 5),
                account_id: id::<AccountId>(10),
                amount: binding.amount,
                effective: date("2026-11-01"),
                posting: date("2026-11-01"),
            },
            PostingV1 {
                id: id(n + 6),
                account_id: id::<AccountId>(counter),
                amount: binding.amount.checked_neg().unwrap(),
                effective: date("2026-11-01"),
                posting: date("2026-11-01"),
            },
        ],
        bookkeeping_date: date("2026-11-01"),
        date_policy: DatePolicyReferenceV1 {
            identity: id(103),
            version: 1,
        },
    };
    request.status = ActivityStatusV1::Posted(PostedActivityV1 {
        terms,
        kind: ActivityKindV1::Movement(MovementActivityV1 {
            prior_pending: None,
            unresolved_account: None,
        }),
    });
    request
}

/// Mutable access to what a posted request or adoption recognizes. Each
/// method panics on a pending one.
pub trait KindMut {
    fn kind_mut(&mut self) -> &mut ActivityKindV1;
    fn movement_mut(&mut self) -> &mut MovementActivityV1 {
        match self.kind_mut() {
            ActivityKindV1::Movement(movement) => movement,
            ActivityKindV1::Opening(_) => panic!("an opening, not movements"),
        }
    }
    fn opening_mut(&mut self) -> &mut OpeningBasisV1 {
        match self.kind_mut() {
            ActivityKindV1::Opening(opening) => opening,
            ActivityKindV1::Movement(_) => panic!("movements, not an opening"),
        }
    }
    /// Recognize an opening on `opening` instead.
    fn set_opening(&mut self, opening: OpeningBasisV1) {
        *self.kind_mut() = ActivityKindV1::Opening(Box::new(opening));
    }
    /// Recognize movements with no pending adoption or unresolved account.
    fn set_movement(&mut self) {
        *self.kind_mut() = ActivityKindV1::Movement(MovementActivityV1 {
            prior_pending: None,
            unresolved_account: None,
        });
    }
}
impl KindMut for ActivityRequestV1 {
    fn kind_mut(&mut self) -> &mut ActivityKindV1 {
        self.terms_and_kind().1
    }
}
impl KindMut for ActivityAdoptionV1 {
    fn kind_mut(&mut self) -> &mut ActivityKindV1 {
        match &mut self.status {
            ActivityStatusV1::Posted(posted) => &mut posted.kind,
            ActivityStatusV1::Pending => panic!("a pending adoption"),
        }
    }
}
/// The movements, transfers and re-emissions of a replacement that backfills
/// movements. Panics on a trade backfill.
pub trait MovementsOf {
    fn movements_mut(&mut self) -> &mut MovementBackfillV1;
}
impl MovementsOf for SegmentReplacementV1 {
    fn movements_mut(&mut self) -> &mut MovementBackfillV1 {
        match &mut self.backfill {
            SegmentBackfillV1::Movements(backfill) => backfill,
            SegmentBackfillV1::Trades(_) => panic!("a trade backfill"),
        }
    }
}
/// Mutable access to a posted request's recognition terms.
pub trait TermsMut {
    fn terms_and_kind(&mut self) -> (&mut RecognitionTermsV1, &mut ActivityKindV1);
    fn terms_mut(&mut self) -> &mut RecognitionTermsV1 {
        self.terms_and_kind().0
    }
}
impl TermsMut for ActivityRequestV1 {
    fn terms_and_kind(&mut self) -> (&mut RecognitionTermsV1, &mut ActivityKindV1) {
        match &mut self.status {
            ActivityStatusV1::Posted(posted) => (&mut posted.terms, &mut posted.kind),
            ActivityStatusV1::Pending => panic!("a pending request"),
        }
    }
}

/// Observation `n` reporting one balance of `value`, of unknown kind, parsed
/// by product `n + 1`.
pub fn balance_evidence(state: &mut DomainState, n: u32, value: i128) -> SourceFacetBindingV1 {
    let binding = evidence(state, n, value, None);
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        state.records_mut().get_mut(&id(n))
    else {
        panic!("balance observation")
    };
    observation.semantic_kind = ObservationKind::Balance;
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records_mut().get_mut(&id(n + 1))
    else {
        panic!("balance product")
    };
    product.product.facets[0].kind = ObservationKind::Balance;
    product.balance_kinds = vec![BalanceFacetKindV1 {
        facet: binding.facet,
        kind: BalanceKindV1::Unknown,
    }];
    binding
}

pub fn supported_opening(state: &mut DomainState) -> ActivityRequestV1 {
    let balance = balance_evidence(state, 250, 3300);
    let included = evidence(state, 260, -96, None);
    let mut request = posted(balance.clone(), 700, 50);
    request.set_opening(OpeningBasisV1 {
        segment_id: id(707),
        component_id: id(11),
        amount: balance.amount,
        cutoff: date("2026-11-01"),
        evidence: balance,
        included_activity: vec![included],
    });
    request
}
