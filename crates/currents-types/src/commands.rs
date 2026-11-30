//! Command requests and results, decision plans and domain commits.
use crate::{
    amount::Amount,
    choices, dto,
    errors::Health,
    evidence::SourceAliasV1,
    ids::{
        AccountId, ClientId, CommandId, CommitSeq, ComponentId, DecisionId, Digest, GrantId,
        ReceiptId, RecordId, ReviewId, UnitId,
    },
    ledger::{
        AccountClass, AccountComponentV1, AuthorityKind, CorrectionV1, DecisionKind,
        InterpretationV1, Lifecycle, NormalSign, RecognitionV1, UnitDefinition,
    },
    policy::PolicyReferenceV1,
    records::AuthoritativeRecordV1,
    tagged,
    time::{ReadBasis, RecordedInstant, SourceValue},
};
choices!(ReviewDisposition {
    Unreviewed,
    Accepted,
    Rejected,
    NeedsEvidence
});
dto!(ReviewRecordV1 { id:ReviewId, targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
dto!(DecisionEnvelopeV1 { id:DecisionId, commit:CommitSeq, item_position:u32, decision_type:DecisionKind, schema_version:u32, actor:ClientId, authority:AuthorityKind, grant_id:Option<GrantId>, command_id:CommandId, command_digest:Digest, references:Vec<RecordId>, recorded_time:RecordedInstant, adopted_result:Vec<RecordId>, policy:PolicyReferenceV1, corrections:Vec<DecisionId>, supersedes:Vec<DecisionId> });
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
dto!(SetAccountCatalogV1 { account_id:AccountId, component_id:ComponentId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, lifecycle:Lifecycle, display_name:String });
dto!(PublishImportV1 { staged_batch_digest:Digest, receipt:ReceiptId, checkpoint:SourceValue<String> });
dto!(AdoptInterpretationV1 { targets:Vec<RecordId>, interpretation:InterpretationV1 });
dto!(ReviewDispositionV1 { targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
dto!(MaintenanceV1 { basis:ReadBasis, destination_handle:Option<RecordId>, target_version:Option<u32> });
