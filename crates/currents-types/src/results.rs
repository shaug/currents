//! Command results: the decision plan a planner returns, the domain commit
//! that history stores, and the command result a caller receives.
use crate::{
    amount::Amount,
    choices, dto,
    errors::Health,
    ids::{AccountId, CommandId, CommitSeq, Digest, RecordId},
    ledger::{AccountComponentV1, CorrectionV1, RecognitionV1, UnitDefinition},
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    tagged,
};
choices!(CommandState {
    Committed,
    Pending,
    ResultUnknown,
    DefinitelyNotCommitted
});
dto!(EffectsV1 { records:Vec<RecordId>, accounts:Vec<AccountId>, amounts:Vec<Amount>, invalidations:Vec<RecordId> });
dto!(CommandResultV1 { command_id:CommandId, digest:Digest, state:CommandState, commit:Option<CommitSeq>, effects:EffectsV1, health:Vec<Health> });
// C05 owns the native format. Preserve its stable bytes, never equate its sequence to the domain's.
dto!(NativeHead {
    semantics_version: u32,
    checkpoint: Digest
});
dto!(DomainCommitV1 { seq:CommitSeq, previous_digest:Digest, records:Vec<AuthoritativeRecordV1>, decisions:Vec<DecisionEnvelopeV1>, native_head_after:NativeHead, command_result:CommandResultV1, digest:Digest });
dto!(MetadataDeclarationV1 { accounts:Vec<AccountComponentV1>, units:Vec<UnitDefinition> });
dto!(NoEffectV1 { reason: String });
tagged!(AccountingIntent { MetadataDeclaration(MetadataDeclarationV1), Recognitions(Vec<RecognitionV1>), Corrections(Vec<CorrectionV1>), NoEffect(NoEffectV1) });
dto!(DecisionPlan { records:Vec<AuthoritativeRecordV1>, invalidations:Vec<RecordId>, accounting:AccountingIntent });
