//! Search ranking and install-count formatting.

use super::*;
use std::borrow::Cow;

// ---------------------------------------------------------------------------
// Search ranking  (ported from round one)
// ---------------------------------------------------------------------------

// Relevance score (higher = better match):
//   100  exact name or app ID suffix match (case-insensitive)
//    80  name starts with query
//    70  a word of the name starts with query
//    60  name contains query
//    50  app ID contains query
//    45  a keyword contains query
//    40  summary contains query
//    10  description contains query
//     0  no match
//
// Boosts (added on top):
//   +5  verified publisher
//   +3  popular (>10K downloads/mo)

/// Lowest match tier that names the app itself rather than only its description.
pub(crate) const DIRECT_MATCH: u32 = 40;

/// Folds `text` for caseless search matching.
///
/// ASCII text keeps the cheap byte path, and text that is already folded is
/// borrowed. Other text gets full Unicode case folding: lowercase mapping plus
/// the folds that lowercasing leaves distinct, such as `ß` to `ss` and final
/// sigma to `σ`.
pub(crate) fn fold_case(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        };
    }
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'ß' | 'ẞ' => folded.push_str("ss"),
            'ς' => folded.push('σ'),
            'ſ' => folded.push('s'),
            'ϐ' => folded.push('β'),
            'ϑ' => folded.push('θ'),
            'ϕ' => folded.push('φ'),
            'ϖ' => folded.push('π'),
            'ϰ' => folded.push('κ'),
            'ϱ' => folded.push('ρ'),
            'ϵ' => folded.push('ε'),
            'ẛ' => folded.push('ṡ'),
            '\u{345}' => folded.push('ι'),
            'ﬀ' => folded.push_str("ff"),
            'ﬁ' => folded.push_str("fi"),
            'ﬂ' => folded.push_str("fl"),
            'ﬃ' => folded.push_str("ffi"),
            'ﬄ' => folded.push_str("ffl"),
            'ﬅ' | 'ﬆ' => folded.push_str("st"),
            c => folded.extend(c.to_lowercase()),
        }
    }
    Cow::Owned(folded)
}

#[derive(Clone, Debug)]
pub(crate) struct SearchText {
    name: String,
    id: String,
    tags: Vec<String>,
    summary: String,
    description: String,
}

impl SearchText {
    pub(crate) fn new(entry: &AppEntry) -> Self {
        Self {
            name: fold_case(&entry.name).into_owned(),
            id: fold_case(&entry.id).into_owned(),
            tags: entry
                .tags
                .iter()
                .map(|t| fold_case(t).into_owned())
                .collect(),
            summary: fold_case(&entry.summary).into_owned(),
            description: fold_case(&entry.description).into_owned(),
        }
    }

    /// The match tier alone, without boosts. 0 = no match.
    ///
    /// `query` must already be trimmed and folded with [`fold_case`] by the caller.
    pub(crate) fn match_tier(&self, query: &str) -> u32 {
        let name = self.name.as_str();
        if *name == *query
            || self
                .id
                .rsplit_once('.')
                .is_some_and(|(_, name)| name == query)
        {
            100
        } else if name.starts_with(query) {
            80
        } else if name
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.starts_with(query))
        {
            70
        } else if name.contains(query) {
            60
        } else if self.id.contains(query) {
            // Reverse-DNS and binary-name matches count even when display text omits them.
            50
        } else if self.tags.iter().any(|t| t.contains(query)) {
            45
        } else if self.summary.contains(query) {
            DIRECT_MATCH
        } else if self.description.contains(query) {
            10
        } else {
            0
        }
    }
}

/// Add publisher and popularity boosts to a nonzero match tier.
pub(super) fn relevance_score(entry: &AppEntry, tier: u32) -> u32 {
    tier + verified_boost(entry) + popularity_boost(entry)
}

fn verified_boost(entry: &AppEntry) -> u32 {
    if entry.verified { 5 } else { 0 }
}

fn popularity_boost(entry: &AppEntry) -> u32 {
    if entry.downloads > 10_000 { 3 } else { 0 }
}

// ---------------------------------------------------------------------------
// Install-count formatting  (ported from round one)
// ---------------------------------------------------------------------------

/// Human-readable install count. `0` → `""` so the caller can hide the row.
///
/// Chosen over showing a raw integer because a store's popularity signal is
/// approximate by nature; "824,371 installs" reads as false precision.
pub(crate) fn format_installs(downloads: u64) -> String {
    if downloads == 0 {
        return String::new();
    }
    if downloads < 1_000 {
        return crate::i18n::format(
            crate::i18n::localizer(),
            "{downloads} installs",
            &[("downloads", &downloads)],
        );
    }
    let (divisor, source) = if downloads < 1_000_000 {
        (1_000_u64, "{count}K installs")
    } else {
        (1_000_000_u64, "{count}M installs")
    };
    let tenths = downloads.saturating_add(divisor / 20) / (divisor / 10);
    let count = tenths as f64 / 10.0;
    crate::i18n::format(crate::i18n::localizer(), source, &[("count", &count)])
}
