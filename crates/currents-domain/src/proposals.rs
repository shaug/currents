//! C10 organization proposals from a local producer.
//!
//! A producer reads legs' source fields and suggests a party, category or tag
//! for them. The engine keeps its result as an `OrganizationProposalV1` with
//! the exact input, model and rule context. A proposal sets no value and holds
//! no grant, whatever its source text says or its confidence. An owner adopts
//! one through `OrganizationEngine::set`, and the assignment's source names it.
use crate::organization::OrganizationEngine;
use crate::reconciliation::derived_id;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

/// The exact input a producer reads: the legs, their source fields and the
/// rule context, the definitions and rule versions it may choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalInputV1 {
    pub legs: Vec<LegId>,
    pub fields: Vec<ProposalInputFieldV1>,
    pub context: Vec<RecordId>,
}

/// One producer result. Nothing in it is trusted: the engine keeps only field
/// values on the input's legs and refuses everything else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProducerResultV1 {
    pub model: String,
    pub model_version: String,
    pub outputs: Vec<ProducerOutputV1>,
    /// Basis points, at most 10,000.
    pub confidence: u32,
    pub note: String,
}

/// What a producer can claim. Only a field value can become part of a
/// proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProducerOutputV1 {
    Value(ProposedValueV1),
    /// A standing grant, which a proposal never holds.
    Grant(GrantId),
}

/// A local, synchronous proposal producer. It has no network, file or engine
/// access; it only maps an input to a result.
pub trait ProposalProducer {
    fn propose(&self, input: &ProposalInputV1) -> ProducerResultV1;
}

impl OrganizationEngine {
    /// Give `input` to `producer` once and plan its result as one proposal
    /// record with no accounting effect. The plan holds nothing else.
    pub fn propose(
        state: &DomainState,
        input: &ProposalInputV1,
        producer: &dyn ProposalProducer,
    ) -> Result<DecisionPlan, EngineError> {
        let result = producer.propose(input);
        let outputs = result
            .outputs
            .into_iter()
            .map(|output| match output {
                ProducerOutputV1::Value(value) => Ok(value),
                ProducerOutputV1::Grant(_) => Err(EngineError::refused("outputs")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        // The ID derives from everything else the proposal holds. The same
        // result at a later prefix is a new proposal.
        let content = (
            &input.legs,
            &input.fields,
            &result.model,
            &result.model_version,
            &input.context,
            &outputs,
            result.confidence,
            &result.note,
        );
        let bytes = serde_json::to_vec(&(state.through, content))
            .map_err(|_| EngineError::refused("outputs"))?;
        let proposal = OrganizationProposalV1 {
            id: derived_id(b"currents/organization-proposal/v1\0", &bytes)?,
            schema_version: 1,
            legs: input.legs.clone(),
            inputs: input.fields.clone(),
            model: result.model,
            model_version: result.model_version,
            context: input.context.clone(),
            outputs,
            confidence: result.confidence,
            note: result.note,
        };
        let record = AuthoritativeRecordV1::OrganizationProposal(proposal.clone());
        let mut next = state.records.clone();
        next.insert(proposal.id.into(), record.clone());
        let records = vec![record];
        validate(&state.records, &next, &records)?;
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Organization proposal".into(),
            }),
        })
    }
}

/// Check every proposal in `records`, the new records of one commit, against
/// `next`, the records after it. `prior` holds the records before it.
///
/// - Its ID is fresh and distinct, and its schema version is 1.
/// - Its legs are distinct `FinancialLeg` records.
/// - Each input field is on one of its legs, and names an observation version
///   that reports that field with exactly that text.
/// - Each rule context entry is a distinct record.
/// - Each output is on one of its legs, sets each field on a leg at most once,
///   and names the first version of a definition of the field's kind.
/// - Its confidence is at most 10,000 basis points.
pub(crate) fn validate(
    prior: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    records: &[AuthoritativeRecordV1],
) -> Result<(), EngineError> {
    let mut fresh = BTreeSet::new();
    for record in records {
        let AuthoritativeRecordV1::OrganizationProposal(p) = record else {
            continue;
        };
        if p.schema_version != 1 {
            return Err(EngineError::version());
        }
        if prior.contains_key(&p.id.into())
            || !fresh.insert(p.id)
            || next.get(&p.id.into()) != Some(record)
        {
            return Err(EngineError::refused("id").naming(p.id));
        }
        proposal(next, p)?;
    }
    Ok(())
}

fn proposal(
    next: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    p: &OrganizationProposalV1,
) -> Result<(), EngineError> {
    let mut legs = BTreeSet::new();
    let legs_valid = !p.legs.is_empty()
        && p.legs.iter().all(|leg| {
            legs.insert(*leg)
                && matches!(
                    next.get(&(*leg).into()),
                    Some(AuthoritativeRecordV1::FinancialLeg(_))
                )
        });
    let inputs_valid = p.inputs.iter().all(|input| {
        legs.contains(&input.leg)
            && matches!(
                next.get(&input.observation.into()),
                Some(AuthoritativeRecordV1::ObservationVersion(o))
                    if o.reported_fields.iter().any(|f| {
                        f.name == input.name && f.value == SourceValue::Known(input.text.clone())
                    })
            )
    });
    let mut context = BTreeSet::new();
    let context_valid = p
        .context
        .iter()
        .all(|id| context.insert(*id) && next.contains_key(id));
    let mut set = BTreeSet::new();
    let outputs_valid = p.outputs.iter().all(|output| {
        legs.contains(&output.leg)
            && set.insert((output.leg, output.field as u8))
            && crate::organization::is_value(next, output.field, output.value)
    });
    let refused = |field: &'static str| EngineError::refused(field).naming(p.id);
    if !legs_valid {
        return Err(refused("legs"));
    }
    if !inputs_valid {
        return Err(refused("inputs"));
    }
    if !context_valid {
        return Err(refused("context"));
    }
    if !outputs_valid {
        return Err(refused("outputs"));
    }
    if p.confidence > 10_000 {
        return Err(refused("confidence"));
    }
    Ok(())
}

/// An assignment whose source names a proposal adopts it. The proposal was
/// recorded in an earlier commit, so no proposal adopts itself, and it
/// suggests the assignment's value for its field on every one of its legs.
pub(crate) fn adopted(
    prior: &BTreeMap<RecordId, AuthoritativeRecordV1>,
    a: &OrganizationAssignmentV1,
) -> Result<(), EngineError> {
    let OrganizationSourceV1::Proposal(id) = a.source else {
        return Ok(());
    };
    let (Some(AuthoritativeRecordV1::OrganizationProposal(p)), Some(value)) =
        (prior.get(&id.into()), &a.value)
    else {
        return Err(EngineError::refused("source").naming(id));
    };
    let suggested = a.legs.iter().all(|&leg| {
        p.outputs.iter().any(|output| {
            output.leg == leg
                && output.field == a.field
                && crate::organization::adoptable(output.field, output.value) == *value
        })
    });
    if suggested {
        Ok(())
    } else {
        Err(EngineError::refused("value").naming(id))
    }
}
