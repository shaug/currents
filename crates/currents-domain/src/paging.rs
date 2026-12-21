//! The paging rules every paged query shares (C09): how many items a page
//! holds, and the cursor that binds each later page to its query's basis
//! commit, listing and filter.
use currents_types::{
    errors::EngineError,
    ids::{CommitSeq, Digest},
    time::ReadBasis,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// The most items one page holds.
pub const PAGE_ITEMS: usize = 500;
/// The most bytes one page's items take as JSON. A page ends before its
/// items pass it, which keeps a response under the 1 MiB message limit
/// whatever text its items hold.
pub const PAGE_BYTES: usize = 768 * 1024;

/// A paged listing. A cursor names the listing that issued it, so it fails
/// in any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    Review,
    Legs,
    Balances,
    ManualObservations,
    OwnershipEffects,
    Report,
    Directory,
    Unadopted,
    Commitments,
    Assumptions,
    Scenarios,
    Runs,
    Catalog,
    Claims,
    Rules,
    Grants,
}

impl Listing {
    fn name(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::Legs => "Legs",
            Self::Balances => "Balances",
            Self::ManualObservations => "ManualObservations",
            Self::OwnershipEffects => "OwnershipEffects",
            Self::Report => "Report",
            Self::Directory => "Directory",
            Self::Unadopted => "Unadopted",
            Self::Commitments => "Commitments",
            Self::Assumptions => "Assumptions",
            Self::Scenarios => "Scenarios",
            Self::Runs => "Runs",
            Self::Catalog => "Catalog",
            Self::Claims => "Claims",
            Self::Rules => "Rules",
            Self::Grants => "Grants",
        }
    }
}

/// One paged query: its listing, its basis commit and a digest of its
/// filter without the cursor. Its cursors record all three.
pub struct Pager {
    listing: Listing,
    basis: CommitSeq,
    filter: Digest,
}

impl Pager {
    /// The pager of a query of `listing` at `basis`. `filter` is the query's
    /// filter with its cursor removed.
    pub fn new(listing: Listing, basis: &ReadBasis, filter: &Value) -> Result<Self, EngineError> {
        Self::at(listing, basis.through_commit, filter)
    }

    /// The pager of a listing of `listing` read at commit `basis`.
    pub fn at(listing: Listing, basis: CommitSeq, filter: &Value) -> Result<Self, EngineError> {
        let bytes = serde_json::to_vec(filter).map_err(|_| EngineError::refused("filter"))?;
        let mut hash = Sha256::new();
        hash.update(b"currents/page-filter/v1\0");
        hash.update(listing.name());
        hash.update(b"\0");
        hash.update(&bytes);
        Ok(Self {
            listing,
            basis,
            filter: Digest(hash.finalize().into()),
        })
    }

    /// The basis commit `cursor` records, which `listing` issued. A cursor
    /// that does not decode, or that another listing issued, is refused.
    pub fn basis_of(listing: Listing, cursor: &str) -> Result<CommitSeq, EngineError> {
        let refused = || EngineError::refused("page_cursor");
        let value: Value = serde_json::from_slice(&decode_hex(cursor).ok_or_else(refused)?)
            .map_err(|_| refused())?;
        if value.get("listing") != Some(&json!(listing.name())) {
            return Err(refused());
        }
        serde_json::from_value(value["basis"].clone()).map_err(|_| refused())
    }

    /// The sort key of the last item before this page, which `cursor`
    /// records, or none for the first page. A cursor that does not decode,
    /// or that another basis commit, listing or filter issued, is refused.
    pub fn after(&self, cursor: Option<&str>) -> Result<Option<Value>, EngineError> {
        let Some(cursor) = cursor else {
            return Ok(None);
        };
        let refused = || EngineError::refused("page_cursor");
        let bytes = decode_hex(cursor).ok_or_else(refused)?;
        let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| refused())?;
        if value.get("basis") != Some(&json!(self.basis))
            || value.get("listing") != Some(&json!(self.listing.name()))
            || value.get("filter") != Some(&json!(self.filter))
        {
            return Err(refused());
        }
        value
            .get_mut("after")
            .map(Value::take)
            .map(Some)
            .ok_or_else(refused)
    }

    /// One page of `items`, which are sorted by `key` and start after the
    /// cursor, and the cursor of the next page, absent when the page ends
    /// the listing. A page holds at most `PAGE_ITEMS` items, and it ends
    /// before the items' `size` in JSON bytes passes `PAGE_BYTES` and before
    /// the first item `fits` refuses. `fits` sees every item the page
    /// reaches, in order, and the page always holds the first.
    pub fn page<T>(
        &self,
        items: impl IntoIterator<Item = T>,
        key: impl Fn(&T) -> Value,
        size: impl Fn(&T) -> usize,
        mut fits: impl FnMut(&T) -> bool,
    ) -> Result<(Vec<T>, Option<String>), EngineError> {
        let mut items = items.into_iter().peekable();
        let mut page = Vec::new();
        let mut bytes: usize = 0;
        while let Some(item) = items.next_if(|item| {
            bytes = size(item).saturating_add(bytes);
            let fit = fits(item) && bytes <= PAGE_BYTES;
            page.len() < PAGE_ITEMS && (page.is_empty() || fit)
        }) {
            page.push(item);
        }
        let next = match (items.peek(), page.last()) {
            (Some(_), Some(last)) => Some(self.cursor(key(last))?),
            _ => None,
        };
        Ok((page, next))
    }

    /// The cursor of a page whose last item has sort key `after`.
    fn cursor(&self, after: Value) -> Result<String, EngineError> {
        let value = json!({
            "basis": self.basis,
            "listing": self.listing.name(),
            "filter": self.filter,
            "after": after,
        });
        let bytes = serde_json::to_vec(&value).map_err(|_| EngineError::refused("page_cursor"))?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// The bytes lowercase hexadecimal `text` spells, or none.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    let lower = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if !rest.is_empty() || !text.bytes().all(lower) {
        return None;
    }
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}
