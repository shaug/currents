//! Command results: the decision plan a planner returns, the domain commit
//! that history stores, and the command result a caller receives.
use crate::{
    amount::Amount,
    choices, dto,
    errors::{ErrorClass, Health},
    ids::{AccountId, CommandId, CommitSeq, Digest, LegId, RecordId, RuleId},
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
// One rule's visit in the rule run after an owner commit that writes legs
// (C10, CUR-019 rule run): the rule commit's command ID and commit when one
// committed, the legs it adopted, the legs it returns to the owner, and the
// error class of a rule commit that failed.
dto!(RuleRunV1 { rule:RuleId, command_id:Option<CommandId>, commit:Option<CommitSeq>, adopted:Vec<LegId>, proposals:Vec<LegId>, error:Option<ErrorClass> });
// History stores `health` and `rule_runs` empty; each answer fills them.
dto!(CommandResultV1 { command_id:CommandId, digest:Digest, state:CommandState, commit:Option<CommitSeq>, effects:EffectsV1, health:Vec<Health>, rule_runs:Vec<RuleRunV1> });
// C05 owns the native format. Preserve its stable bytes, never equate its sequence to the domain's.
dto!(NativeHead { checkpoint: Digest });
dto!(DomainCommitV1 { seq:CommitSeq, previous_digest:Digest, records:Vec<AuthoritativeRecordV1>, decisions:Vec<DecisionEnvelopeV1>, native_head_after:NativeHead, command_result:CommandResultV1, digest:Digest });
dto!(MetadataDeclarationV1 { accounts:Vec<AccountComponentV1>, units:Vec<UnitDefinition> });
dto!(NoEffectV1 { reason: String });
tagged!(AccountingIntent { MetadataDeclaration(MetadataDeclarationV1), Recognitions(Vec<RecognitionV1>), Corrections(Vec<CorrectionV1>), NoEffect(NoEffectV1) });
dto!(DecisionPlan { records:Vec<AuthoritativeRecordV1>, invalidations:Vec<RecordId>, accounting:AccountingIntent });
