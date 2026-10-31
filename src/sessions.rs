//! Discovery across all adapters (`buildIndex` without the cache).

use crate::registry::ADAPTERS;
use crate::types::{ParseOptions, Session};
use rayon::prelude::*;

/// Run every adapter (or one) with lightweight discovery; TOOL_NAMES order, then stable sort by updatedAt desc.
pub fn discover(source: Option<&str>) -> Vec<Session> {
    let opts = ParseOptions { lightweight: true, ..Default::default() };
    let per: Vec<Vec<Session>> = ADAPTERS
        .par_iter()
        .filter(|a| source.is_none_or(|s| s == a.name))
        .map(|a| std::panic::catch_unwind(|| (a.parse)(&opts)).unwrap_or_default())
        .collect();
    let mut all: Vec<Session> = per.into_iter().flatten().collect();
    crate::util::sort_by_updated_desc(&mut all);
    all
}
