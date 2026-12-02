//! C05 accounting values: the date conversion policy, the frozen native
//! operations and accounting batch a commit applies, their manifest record,
//! and the accounting index derived from them. No storage or native-kernel
//! types.
use crate::{
    choices, dto,
    evidence::ContentReferenceV1,
    ids::{
        AccountId, CommitSeq, Count, DatePolicyId, Digest, LineageId, ManifestId, PostingId,
        RecognitionId, UnitId,
    },
    ledger::{AccountClass, PostingV1, UnitDefinition},
    policy::DatePolicyReferenceV1,
    records::RevisionV1,
    results::NativeHead,
    schema,
    state::Records,
    tagged,
};
use std::collections::{BTreeMap, BTreeSet, btree_map};
choices!(BookkeepingFallbackV1 {
    RequirePosting,
    Effective,
    Explicit
});
dto!(FixedOffsetV1 { offset: String });
dto!(ResolvedInstantV1 {
    utc: String,
    zone: String,
    data_version: String,
    offset: String
});
tagged!(InstantConversionV1 { FixedOffset(FixedOffsetV1), Resolved(Vec<ResolvedInstantV1>) });
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum DateConversionV1 {
    CivilOnly,
    Instants(InstantConversionV1),
}
impl schema::Schema for DateConversionV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[{"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"CivilOnly"}}},{"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Instants"},"value":<InstantConversionV1 as schema::Schema>::schema()}}]})
    }
}
// Each revision has its own ID; `revision` names the policy's identity, the
// revision's version and the revision it replaces.
dto!(DateConversionPolicyV1 {
    id: DatePolicyId,
    revision: RevisionV1<DatePolicyId>,
    conversion: DateConversionV1,
    bookkeeping: BookkeepingFallbackV1
});
impl DateConversionPolicyV1 {
    /// The reference that names this revision.
    pub fn reference(&self) -> DatePolicyReferenceV1 {
        DatePolicyReferenceV1 {
            identity: self.revision.identity,
            version: self.revision.version,
        }
    }
    /// The revision of `records` that `reference` names.
    pub fn named<'a>(records: &'a Records, reference: &DatePolicyReferenceV1) -> Option<&'a Self> {
        records
            .revisions(reference.identity)
            .find(|policy| policy.revision.version == reference.version)
    }
}
dto!(AccountingPrefixV1 {
    through: CommitSeq,
    domain_digest: Digest,
    native_head: NativeHead
});
dto!(NativeAccountMappingV1 {
    account_id: AccountId,
    unit_id: UnitId,
    account_class: AccountClass,
    path: String
});
dto!(FrozenPostingV1 {
    original: PostingV1,
    native_coefficient: String,
    path: String,
    unit: UnitDefinition
});
dto!(FrozenEntryV1 {recognition_id:RecognitionId,key:String,booking_date:String,value_date:String,postings:Vec<FrozenPostingV1>,date_policy:DateConversionPolicyV1,generated_document:Digest,reverses:Option<String>});
dto!(NativeCalendarV1 {
    start: String,
    end: String
});
dto!(NativePolicyV1 { effective: String });
tagged!(FrozenNativeOperationV1 {Policy(NativePolicyV1),Calendar(NativeCalendarV1),Unit(UnitDefinition),Account(NativeAccountMappingV1),Entry(FrozenEntryV1)});
dto!(AccountingExpectationsV1 {
    native_operation_count: Count,
    financial_entry_count: Count
});
/// C05 caps one atomic closure at this many native operations.
pub const MAX_CLOSURE_OPERATIONS: usize = 20_000;
/// C05 caps one recognition, and the native entry it freezes to, at this many
/// postings.
pub const MAX_POSTINGS: usize = 1_024;
/// C04 caps one commit at this many records and decision envelopes. A commit
/// with native operations also holds its frozen manifest record.
pub const MAX_COMMIT_ITEMS: usize = 20_000;
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountingBatchV1 {
    pub native_semantics: u32,
    pub operations: Vec<FrozenNativeOperationV1>,
    pub preconditions: AccountingPrefixV1,
    pub decision_digest: Digest,
    pub result_expectations: AccountingExpectationsV1,
}
impl schema::Schema for AccountingBatchV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["native_semantics","operations","preconditions","decision_digest","result_expectations"],"properties":{"native_semantics":{"const":1},"operations":{"type":"array","maxItems":20000,"items":FrozenNativeOperationV1::schema()},"preconditions":AccountingPrefixV1::schema(),"decision_digest":Digest::schema(),"result_expectations":AccountingExpectationsV1::schema()}})
    }
}
dto!(FrozenAccountingManifestV1 {
    id: ManifestId,
    native_semantics: u32,
    instructions: ContentReferenceV1,
    preconditions: AccountingPrefixV1,
    decision_digest: Digest,
    result_expectations: AccountingExpectationsV1
});
/// Each recognition's frozen entries, with every posting ID they hold and the
/// recognitions that post to each account. Only `record` and `remove` change
/// the entries, so both views stay current.
#[derive(Clone, Debug, Default)]
pub struct RecognitionEntries {
    entries: BTreeMap<RecognitionId, Vec<FrozenEntryV1>>,
    postings: BTreeSet<PostingId>,
    accounts: BTreeMap<AccountId, BTreeSet<RecognitionId>>,
}
/// Two entry sets are equal when they hold the same entries; the views
/// follow from those.
impl PartialEq for RecognitionEntries {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}
impl Eq for RecognitionEntries {}
impl RecognitionEntries {
    pub fn get(&self, id: &RecognitionId) -> Option<&Vec<FrozenEntryV1>> {
        self.entries.get(id)
    }
    pub fn contains_key(&self, id: &RecognitionId) -> bool {
        self.entries.contains_key(id)
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn keys(&self) -> btree_map::Keys<'_, RecognitionId, Vec<FrozenEntryV1>> {
        self.entries.keys()
    }
    pub fn values(&self) -> btree_map::Values<'_, RecognitionId, Vec<FrozenEntryV1>> {
        self.entries.values()
    }
    pub fn iter(&self) -> btree_map::Iter<'_, RecognitionId, Vec<FrozenEntryV1>> {
        self.entries.iter()
    }
    /// Hold `entry` as its recognition's entries, unless a held entry has
    /// that recognition or one of its posting IDs, or the entry repeats a
    /// posting ID. Returns whether it did.
    pub fn record(&mut self, entry: FrozenEntryV1) -> bool {
        let id = entry.recognition_id;
        let ids: BTreeSet<PostingId> = entry.postings.iter().map(|p| p.original.id).collect();
        if self.entries.contains_key(&id)
            || ids.len() != entry.postings.len()
            || !self.postings.is_disjoint(&ids)
        {
            return false;
        }
        self.postings.extend(ids);
        for posting in &entry.postings {
            self.accounts
                .entry(posting.original.account_id)
                .or_default()
                .insert(id);
        }
        self.entries.insert(id, vec![entry]);
        true
    }
    /// Drop the entries of `id`.
    pub fn remove(&mut self, id: &RecognitionId) -> Option<Vec<FrozenEntryV1>> {
        let entries = self.entries.remove(id)?;
        for posting in entries.iter().flat_map(|e| &e.postings) {
            self.postings.remove(&posting.original.id);
            if let btree_map::Entry::Occupied(mut posting_to) =
                self.accounts.entry(posting.original.account_id)
            {
                posting_to.get_mut().remove(id);
                if posting_to.get().is_empty() {
                    posting_to.remove();
                }
            }
        }
        Some(entries)
    }
    /// Whether a held entry has a posting with ID `id`.
    pub fn holds_posting(&self, id: PostingId) -> bool {
        self.postings.contains(&id)
    }
    /// Each recognition's postings to `account`, in recognition ID order.
    pub fn posting_to(
        &self,
        account: AccountId,
    ) -> impl Iterator<Item = (RecognitionId, &PostingV1)> {
        self.accounts
            .get(&account)
            .into_iter()
            .flatten()
            .filter_map(|id| Some((*id, self.entries.get(id)?)))
            .flat_map(move |(id, entries)| {
                entries
                    .iter()
                    .flat_map(|e| &e.postings)
                    .map(|p| &p.original)
                    .filter(move |p| p.account_id == account)
                    .map(move |p| (id, p))
            })
    }
}
impl std::ops::Index<&RecognitionId> for RecognitionEntries {
    type Output = Vec<FrozenEntryV1>;
    fn index(&self, id: &RecognitionId) -> &Vec<FrozenEntryV1> {
        &self.entries[id]
    }
}
impl IntoIterator for RecognitionEntries {
    type Item = (RecognitionId, Vec<FrozenEntryV1>);
    type IntoIter = btree_map::IntoIter<RecognitionId, Vec<FrozenEntryV1>>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}
impl<'a> IntoIterator for &'a RecognitionEntries {
    type Item = (&'a RecognitionId, &'a Vec<FrozenEntryV1>);
    type IntoIter = btree_map::Iter<'a, RecognitionId, Vec<FrozenEntryV1>>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}
/// Derived cache only. Rebuild from verified ordered manifests, never persist as authority.
#[derive(Clone, Debug)]
pub struct AccountingIndexV1 {
    pub prefix: AccountingPrefixV1,
    pub calendar_declared: bool,
    pub units: BTreeMap<UnitId, UnitDefinition>,
    pub accounts: BTreeMap<AccountId, NativeAccountMappingV1>,
    pub recognitions: RecognitionEntries,
    pub reversed: BTreeSet<RecognitionId>,
    /// The lineage of each recognition record the prefix's commits hold.
    pub lineages: BTreeSet<LineageId>,
    /// The step of each commit the index advanced over since it was empty,
    /// in commit order.
    pub steps: Vec<IndexStep>,
}
/// The keys one commit added to an accounting index, and the index's prefix
/// before that commit. An advance changes nothing else: every other write
/// replaces a value with an equal one. Removing these keys and restoring the
/// prefix therefore undoes the commit.
#[derive(Clone, Debug)]
pub struct IndexStep {
    pub prior: AccountingPrefixV1,
    pub calendar: bool,
    pub units: Vec<UnitId>,
    pub accounts: Vec<AccountId>,
    pub recognitions: Vec<RecognitionId>,
    pub reversed: Vec<RecognitionId>,
    pub lineages: Vec<LineageId>,
}
impl IndexStep {
    /// A step that has added nothing yet to an index at `prior`.
    pub fn new(prior: AccountingPrefixV1) -> Self {
        Self {
            prior,
            calendar: false,
            units: Vec::new(),
            accounts: Vec::new(),
            recognitions: Vec::new(),
            reversed: Vec::new(),
            lineages: Vec::new(),
        }
    }
}
impl AccountingIndexV1 {
    pub fn empty(native_head: NativeHead) -> Self {
        Self {
            prefix: AccountingPrefixV1 {
                through: CommitSeq(0),
                domain_digest: Digest([0; 32]),
                native_head,
            },
            calendar_declared: false,
            units: BTreeMap::new(),
            accounts: BTreeMap::new(),
            recognitions: RecognitionEntries::default(),
            reversed: BTreeSet::new(),
            lineages: BTreeSet::new(),
            steps: Vec::new(),
        }
    }
    /// Remove the keys `step` added and restore the prefix before it.
    pub fn revert(&mut self, step: IndexStep) {
        if step.calendar {
            self.calendar_declared = false;
        }
        for id in step.units {
            self.units.remove(&id);
        }
        for id in step.accounts {
            self.accounts.remove(&id);
        }
        for id in step.recognitions {
            self.recognitions.remove(&id);
        }
        for id in step.reversed {
            self.reversed.remove(&id);
        }
        for lineage in step.lineages {
            self.lineages.remove(&lineage);
        }
        self.prefix = step.prior;
    }
    /// The index as it was at commit `through`, with each later commit's
    /// step undone. `None` when `through` is past the prefix or the index
    /// lacks a later commit's step.
    pub fn at(&self, through: CommitSeq) -> Option<Self> {
        if through.0 > self.prefix.through.0 {
            return None;
        }
        let mut index = self.clone();
        while index.prefix.through != through {
            let step = index.steps.pop()?;
            index.revert(step);
        }
        Some(index)
    }
    /// The postings to `account` of each recognition not reversed, in
    /// recognition ID order.
    pub fn live_postings(
        &self,
        account: AccountId,
    ) -> impl Iterator<Item = (RecognitionId, &PostingV1)> {
        self.recognitions
            .posting_to(account)
            .filter(|(id, _)| !self.reversed.contains(id))
    }
}
