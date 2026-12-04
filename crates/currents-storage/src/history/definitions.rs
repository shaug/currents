//! One commit's definition lookups, deduplicated and answered a chunk at a time.
//!
//! Every reference and command effect still needs exactly one of its permitted
//! kinds to resolve. Only the number of SQL statements changes: each distinct
//! `(kind, id, version)` probe is answered once, and a chunk of probes shares
//! one statement instead of one statement per kind. A reference that names a
//! record by ID alone is not a probe per kind: it is one search of the ID-led
//! primary key, which finds the permitted kinds defining it.
use crate::references::Reference;
use std::collections::BTreeMap;

/// Probes or record IDs per statement. The commit limit bounds the total, so
/// this only keeps each bound JSON value small.
pub(super) const PROBES_PER_QUERY: usize = 4_096;

/// The lowest version of each probe's definition visible at the commit's own
/// prefix, in probe order. `?1` is a JSON array of `[kind, id, version|null]`.
pub(crate) const DEFINITION_VERSIONS: &str = r#"
SELECT (
    SELECT d.version FROM currents_definitions AS d
    WHERE d.kind=json_extract(p.value,'$[0]') AND d.id=json_extract(p.value,'$[1]')
      AND d.seq<=?2
      AND (json_extract(p.value,'$[2]') IS NULL OR d.version=json_extract(p.value,'$[2]'))
    ORDER BY d.version LIMIT 1
) FROM json_each(?1) AS p ORDER BY p.key
"#;

/// For each ID in `?1`, in ID order: how many of the permitted kinds `?2`
/// define it at the commit's own prefix `?3`, the least of those kinds, and
/// the lowest version among them. When one kind defines the ID, that is the
/// kind and its lowest version. Each ID is one search of the primary key. The
/// unary `+` keeps the kind list a filter on that ID's rows: as an index term
/// it would make one search per permitted kind. The writer's authority
/// transaction runs this same statement.
pub(crate) const RECORD_DEFINITIONS: &str = "SELECT count(DISTINCT d.kind), min(d.kind), min(d.version) FROM json_each(?1) AS p LEFT JOIN currents_definitions AS d ON d.id=p.value AND d.seq<=?3 AND +d.kind IN (SELECT value FROM json_each(?2)) GROUP BY p.key ORDER BY p.key";

type Probe = (String, String, Option<i64>);
/// One `RECORD_DEFINITIONS` row: the kind count, the least kind and the
/// lowest version.
pub(super) type RecordDefinition = (i64, Option<String>, Option<i64>);

/// The distinct probes and record IDs one commit needs, each with a fixed
/// answer slot.
#[derive(Default)]
pub(super) struct Probes {
    probes: Vec<Probe>,
    slots: BTreeMap<Probe, usize>,
    records: Vec<String>,
    record_slots: BTreeMap<String, usize>,
}

/// The answers to one commit's probes and record IDs, in slot order.
pub(super) struct Answers {
    pub versions: Vec<Option<i64>>,
    pub records: Vec<RecordDefinition>,
}

enum Slots {
    /// One probe slot per permitted kind, in kind order.
    Kinds(Vec<usize>),
    /// The ID's one record lookup slot.
    Record(usize),
}

/// A reference with the answer slots that resolve it.
pub(super) struct Probed {
    pub reference: Reference,
    slots: Slots,
}

/// The slot of `value`, adding it to `values` when it is new.
fn slot<K: Ord + Clone>(values: &mut Vec<K>, slots: &mut BTreeMap<K, usize>, value: K) -> usize {
    let next = values.len();
    let slot = *slots.entry(value.clone()).or_insert(next);
    if slot == next {
        values.push(value);
    }
    slot
}

impl Probes {
    pub(super) fn add(&mut self, reference: Reference) -> Probed {
        let slots = if reference.kindless() {
            Slots::Record(slot(
                &mut self.records,
                &mut self.record_slots,
                reference.id.clone(),
            ))
        } else {
            Slots::Kinds(
                reference
                    .kinds
                    .iter()
                    .map(|kind| {
                        let probe = (kind.clone(), reference.id.clone(), reference.version);
                        slot(&mut self.probes, &mut self.slots, probe)
                    })
                    .collect(),
            )
        };
        Probed { reference, slots }
    }
    pub(super) fn chunks(&self) -> impl Iterator<Item = &[Probe]> {
        self.probes.chunks(PROBES_PER_QUERY)
    }
    pub(super) fn record_chunks(&self) -> impl Iterator<Item = &[String]> {
        self.records.chunks(PROBES_PER_QUERY)
    }
    /// Whether `answers` holds one answer per probe and per record ID.
    pub(super) fn answered(&self, answers: &Answers) -> bool {
        answers.versions.len() == self.probes.len() && answers.records.len() == self.records.len()
    }
    /// The IDs of the per-kind probes.
    #[cfg(test)]
    pub(super) fn probed_ids(&self) -> impl Iterator<Item = &str> {
        self.probes.iter().map(|(_, id, _)| id.as_str())
    }
}

impl Probed {
    /// The one permitted kind that resolves, with its lowest matching version.
    /// `None` when no kind or more than one kind resolves.
    pub(super) fn single<'a>(&'a self, answers: &'a Answers) -> Option<(&'a str, i64)> {
        let slots = match &self.slots {
            Slots::Record(slot) => {
                return match answers.records.get(*slot)? {
                    (1, Some(kind), Some(version)) => Some((kind.as_str(), *version)),
                    _ => None,
                };
            }
            Slots::Kinds(slots) => slots,
        };
        let mut found = None;
        for (kind, slot) in self.reference.kinds.iter().zip(slots) {
            if let Some(version) = answers.versions.get(*slot).copied().flatten() {
                if found.is_some() {
                    return None;
                }
                found = Some((kind.as_str(), version));
            }
        }
        found
    }
}
