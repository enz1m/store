//! Search filters and row projections.

use super::relevance::{DIRECT_MATCH, SearchText, fold_case, relevance_score};
use super::*;
use std::cmp::Reverse;
use std::collections::{HashMap, hash_map::Entry};

// Search projection
// ---------------------------------------------------------------------------

/// Filters the Search view applies on top of the relevance ranking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchFilters {
    pub verified_only: bool,
    pub foss_only: bool,
    pub hide_eol: bool,
    pub installed_only: bool,
}

impl SearchFilters {
    pub(crate) fn any(self) -> bool {
        self.verified_only || self.foss_only || self.hide_eol || self.installed_only
    }
}

/// Rank and deduplicate test-owned candidates by app ID, retaining the highest-scoring copy.
#[cfg(test)]
pub(crate) fn search_rows(
    candidates: &[AppEntry],
    query: &str,
    filters: SearchFilters,
    installed_ids: &[String],
    updates: &[String],
) -> Vec<AppEntry> {
    search_rows_from(
        candidates.iter(),
        query,
        filters,
        &crate::services::support::SupportIndex::default(),
        installed_ids,
        updates,
    )
}

/// Search borrowed catalogue entries and clone only matching results.
#[cfg(any(test, feature = "center"))]
pub(crate) fn search_rows_from<'a>(
    candidates: impl Iterator<Item = &'a AppEntry>,
    query: &str,
    filters: SearchFilters,
    support: &crate::services::support::SupportIndex,
    installed_ids: &[String],
    updates: &[String],
) -> Vec<AppEntry> {
    indexed_search(
        candidates,
        query,
        filters,
        support,
        installed_ids,
        updates,
        None,
    )
    .0
}

pub(crate) fn indexed_search<'a>(
    candidates: impl Iterator<Item = &'a AppEntry>,
    query: &str,
    filters: SearchFilters,
    support: &crate::services::support::SupportIndex,
    installed_ids: &[String],
    updates: &[String],
    indexed: Option<(&crate::catalog::CatalogIndex, usize)>,
) -> (Vec<AppEntry>, usize) {
    let q = fold_case(query.trim());
    if q.is_empty() {
        return (Vec::new(), 0);
    }

    let mut index = HashMap::<&str, usize>::new();
    let mut best = Vec::<((bool, u32), u32, &AppEntry)>::new();
    for entry in candidates {
        let tier = match indexed.and_then(|(catalog, _)| catalog.search_text(entry)) {
            Some(text) => text.match_tier(&q),
            None => SearchText::new(entry).match_tier(&q),
        };
        if tier == 0 {
            continue;
        }
        if filters.verified_only && !entry.has_verified_badge() {
            continue;
        }
        if filters.foss_only && !crate::services::is_open_source_package(entry) {
            continue;
        }
        // Only a confirmed end-of-life marker hides an app; Unknown stays.
        if filters.hide_eol && support.state_of(entry).is_end_of_life() {
            continue;
        }
        if filters.installed_only && !installed_ids.contains(&entry.id) {
            continue;
        }

        let rank = (entry.from_enzimos, relevance_score(entry, tier));
        if indexed.is_some() {
            // Store candidates already account for official and installed overrides.
            best.push((rank, tier, entry));
            continue;
        }
        match index.entry(entry.id.as_str()) {
            Entry::Occupied(position) => {
                let (best_rank, best_tier, best_entry) = &mut best[*position.get()];
                *best_tier = (*best_tier).max(tier);
                if *best_rank < rank {
                    *best_rank = rank;
                    *best_entry = entry;
                }
            }
            Entry::Vacant(position) => {
                position.insert(best.len());
                best.push((rank, tier, entry));
            }
        }
    }

    // Description-only matches appear when nothing names the search term directly.
    if best.iter().any(|(_, tier, _)| *tier >= DIRECT_MATCH) {
        best.retain(|(_, tier, _)| *tier >= DIRECT_MATCH);
    }
    best.sort_by_cached_key(|(rank, tier, entry)| {
        (
            Reverse((*tier == 100, *rank)),
            fold_case(&entry.name).into_owned(),
        )
    });
    let total = best.len();
    let rows = best
        .into_iter()
        .take(indexed.map_or(total, |(_, limit)| limit))
        .map(|(_, _, entry)| {
            let mut row = entry.clone();
            row.installed = installed_ids.contains(&row.id);
            row.update_available = updates.contains(&row.id);
            row
        })
        .collect();
    (rows, total)
}

// Callers already supply unique IDs. Retain only the front of each popularity
// ranking instead of sorting and cloning every entry to paint a preview.
pub(crate) fn category_previews<'a>(
    entries: impl Iterator<Item = &'a AppEntry>,
) -> HashMap<String, (usize, Vec<&'a AppEntry>)> {
    let mut groups = HashMap::<String, (usize, Vec<&AppEntry>)>::new();
    for entry in entries {
        let (count, rows) = groups
            .entry(entry.category.to_ascii_lowercase())
            .or_default();
        *count += 1;
        let pos = rows.partition_point(|other| {
            other.downloads > entry.downloads
                || (other.downloads == entry.downloads
                    && other.name.to_ascii_lowercase() <= entry.name.to_ascii_lowercase())
        });
        if pos < crate::ui::search::CATEGORY_PREVIEW_CAP {
            rows.insert(pos, entry);
            rows.truncate(crate::ui::search::CATEGORY_PREVIEW_CAP);
        }
    }
    groups
}

/// Filter borrowed catalogue entries without cloning the complete source.
pub(crate) fn category_rows_from<'a>(
    catalog: impl Iterator<Item = &'a AppEntry>,
    category: &str,
) -> Vec<AppEntry> {
    let key = category.trim().to_ascii_lowercase();
    let mut rows: Vec<AppEntry> = catalog
        .filter(|e| e.category.eq_ignore_ascii_case(&key))
        .cloned()
        .collect();
    rows.sort_by(|a, b| {
        b.downloads.cmp(&a.downloads).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    rows.dedup_by(|a, b| a.id == b.id);
    rows
}

// ---------------------------------------------------------------------------
// FOSS filter accessible labels (Cluster B)
// ---------------------------------------------------------------------------

/// Announce the FOSS filter state and the action its next press performs.
pub(crate) fn foss_filter_aria_label(active: bool) -> &'static str {
    if active {
        crate::i18n::label("FOSS-only filter on. Press to turn off.")
    } else {
        crate::i18n::label("FOSS-only filter off. Press to turn on.")
    }
}

/// Announce the Verified toggle's current state and the action its next press performs.
pub(crate) fn verified_filter_aria_label(active: bool) -> &'static str {
    if active {
        crate::i18n::label("Verified filter on. Press to turn off.")
    } else {
        crate::i18n::label("Verified filter off. Press to turn on.")
    }
}

/// Announce the end-of-life filter state and the action its next press performs.
pub(crate) fn hide_eol_filter_aria_label(active: bool) -> &'static str {
    if active {
        crate::i18n::label("Hide end-of-life filter on. Press to turn off.")
    } else {
        crate::i18n::label("Hide end-of-life filter off. Press to turn on.")
    }
}

/// Returns the Installed-only filter's current state and next action.
pub(crate) fn installed_filter_aria_label(active: bool) -> &'static str {
    if active {
        crate::i18n::label("Installed-only filter on. Press to turn off.")
    } else {
        crate::i18n::label("Installed-only filter off. Press to turn on.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: name.into(),
            ..AppEntry::default()
        }
    }

    fn ids(query: &str, catalog: &[AppEntry]) -> Vec<String> {
        search_rows(catalog, query, SearchFilters::default(), &[], &[])
            .into_iter()
            .map(|row| row.id)
            .collect()
    }

    #[test]
    fn search_folds_non_ascii_case() {
        let catalog = vec![
            entry("org.test.Editor", "éditeur de texte"),
            entry("org.test.Street", "Straße Maps"),
            entry("org.test.Greek", "ΣΟΦΟΣ"),
            entry("org.test.Plain", "Plain"),
        ];
        assert_eq!(ids("É", &catalog), ["org.test.Editor"]);
        assert_eq!(ids("ÉDITEUR", &catalog), ["org.test.Editor"]);
        assert_eq!(ids("STRASSE", &catalog), ["org.test.Street"]);
        assert_eq!(ids("straße", &catalog), ["org.test.Street"]);
        assert_eq!(ids("σοφος", &catalog), ["org.test.Greek"]);
        assert_eq!(ids("PLAIN", &catalog), ["org.test.Plain"]);
    }

    #[test]
    fn a_non_ascii_word_start_ranks_above_a_substring() {
        let mut summary = entry("org.test.Summary", "Notes");
        summary.summary = "Écrire et réviser".into();
        let catalog = vec![
            entry("org.test.Inner", "Préécrire"),
            entry("org.test.Word", "Outil Écrire"),
            summary,
        ];
        assert_eq!(
            ids("écrire", &catalog),
            ["org.test.Word", "org.test.Inner", "org.test.Summary"]
        );
    }

    #[test]
    fn folding_borrows_folded_ascii_text() {
        use super::super::relevance::fold_case;
        assert!(matches!(fold_case("video"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(fold_case("Video"), "video");
        assert_eq!(fold_case("ÉCOLE ﬁxe"), "école fixe");
    }

    /// Times a search over the catalogue size the ranking was tuned on.
    /// Run with `cargo test --release -- --ignored search_timing --nocapture`.
    #[test]
    #[ignore = "timing measurement"]
    fn search_timing() {
        let names: Vec<&str> = "Animation Browser Calendar Drawing Editor Fonts Geography Journal \
                                Keyboard Music Notes Photos Puzzle Reader Video Weather"
            .split_whitespace()
            .collect();
        let mut catalog = crate::services::mock_catalog();
        catalog.extend(crate::services::mock_catalog_tail());
        // Rows up to the catalogue size the ranking was tuned on; every
        // fourth one has non-ASCII text, which takes the full folding path.
        for i in 0..5_619usize.saturating_sub(catalog.len()) {
            let accented = i % 4 == 0;
            catalog.push(AppEntry {
                id: format!("dev.fixture.App{i:04}"),
                name: if accented {
                    format!("Éditeur {} {:04}", names[i % names.len()], i)
                } else {
                    format!("{} {:04}", names[i % names.len()], i)
                },
                summary: format!("Tools for everyday {}", names[(i + 3) % names.len()]),
                description: if accented {
                    "Une application pour les projets communautaires. ".repeat(8)
                } else {
                    "An application for community projects. ".repeat(8)
                },
                downloads: 10_000 + ((i * 37) % 45_000) as u64,
                verified: i % 2 == 0,
                ..AppEntry::default()
            });
        }
        for query in ["a", "video", "É"] {
            let mut times = Vec::new();
            let mut matches = 0;
            for _ in 0..25 {
                let started = std::time::Instant::now();
                matches = search_rows(&catalog, query, SearchFilters::default(), &[], &[]).len();
                times.push(started.elapsed());
            }
            times.sort();
            println!(
                "search_timing\t{query}\t{} rows\t{matches} matches\tmedian {:.3} ms",
                catalog.len(),
                times[times.len() / 2].as_secs_f64() * 1000.0
            );
        }
    }
}
