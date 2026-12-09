//! Parse boundary and hostile payloads.

use super::http_tests::{
    HTTP_SUCCESS_APP_NAME, assert_dump_has_no_parser_detail, count_runs_containing,
    discover_after_load, hostile_invalid_document, render_text_dump, rendered_text_runs,
    successful_http_source,
};
use super::*;
use crate::catalog::HttpCatalogSource;
use crate::services::INVALID_DOCUMENT_SUMMARY;

// Warm-cache stale fallback stays safe when a later refresh returns a hostile
// malformed payload: the saved catalogue survives, one stale surface, no leak.
#[test]
fn hostile_parse_over_warm_cache_uses_one_stale_surface_via_reducer() {
    let (cache, _backend) = memory_cache();
    let good = successful_http_source();
    let warm = crate::load_catalog_cached(&good, 1_000, Some(&cache), None, false);
    assert_eq!(warm.index.len(), 1);
    assert!(!warm.stale);

    let hostile = HttpCatalogSource::with_transport(|_| Ok(hostile_invalid_document()));
    let later = 1_000 + crate::catalog::CATALOG_TTL_SECS + 1;
    let load = crate::load_catalog_cached(&hostile, later, Some(&cache), None, false);
    assert_eq!(load.index.len(), 1, "the saved catalogue must survive");
    assert!(load.stale);
    assert_eq!(load.error.as_deref(), Some(INVALID_DOCUMENT_SUMMARY));

    let store = discover_after_load(load);
    let dump = render_text_dump(&store);
    let runs = rendered_text_runs(&store);
    assert_eq!(
        count_runs_containing(&dump, crate::ui::discover::stale_banner_title()),
        1,
        "the stale surface must be surfaced exactly once: {dump:?}"
    );
    assert_eq!(
        count_runs_containing(&runs, crate::ui::discover::RETRY_LABEL),
        1,
        "the stale surface must offer one retry control: {runs:?}"
    );
    assert!(render_finds(&store, HTTP_SUCCESS_APP_NAME));
    assert!(!render_finds(
        &store,
        crate::ui::discover::catalog_error_title()
    ));
    assert!(!render_finds(&store, INVALID_DOCUMENT_SUMMARY));
    assert_dump_has_no_parser_detail(&dump, "warm-cache-parse");
}

#[test]
fn open_source_filter_keeps_catalogue_licenses_across_cache_loads() {
    use crate::services::AppEntry;

    let (cache, _) = memory_cache();
    let source = HttpCatalogSource::with_transport(|_| {
        Ok(r#"{"hits":[
            {"app_id":"com.example.Closed","name":"Example Closed","project_license":"LicenseRef-proprietary"},
            {"app_id":"com.example.Open","name":"Example Open","project_license":"MIT"},
            {"app_id":"com.example.Unknown","name":"Example Unknown","project_license":null},
            {"app_id":"com.example.Classpath","name":"Example Classpath","project_license":"GPL-2.0-only WITH Classpath-exception-2.0"},
            {"app_id":"com.example.Dual","name":"Example Dual","project_license":"LicenseRef-proprietary OR MIT"}
        ],"page":1,"totalPages":1,"totalHits":5}"#
        .into())
    });
    let warm = crate::load_catalog_cached(&source, 1_000, Some(&cache), None, false);
    assert_eq!(warm.index.len(), 5);
    let load = crate::load_catalog_cached(&source, 1_001, Some(&cache), None, false);
    assert_eq!(load.requests, 0);
    let mut store = discover_after_load(load);
    let _ = store.update(Message::SearchInput("Example".into()));
    assert_eq!(store.rows().len(), 5);
    let _ = store.update(Message::ToggleFossOnly);
    let mut ids: Vec<_> = store.rows().iter().map(|row| row.id.clone()).collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            "com.example.Classpath",
            "com.example.Dual",
            "com.example.Open"
        ]
    );

    store.enzimos_apps = vec![AppEntry {
        id: "com.example.Closed".into(),
        name: "Example Closed".into(),
        from_enzimos: true,
        ..AppEntry::default()
    }];
    store.refresh_projection();
    assert!(
        store
            .rows()
            .iter()
            .all(|row| row.id != "com.example.Closed")
    );
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[derive(Clone, Copy)]
enum Summary {
    Good,
    Down,
    // Seven bytes short, with an index naming the shortened file's digest.
    Truncated,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const PAYLOAD_HITS: &str = r#"
    {"app_id":"org.example.Downloads","name":"Example Downloads","project_license":"MIT"},
    {"app_id":"org.example.Open","name":"Example Open","project_license":"MIT"},
    {"app_id":"org.pjbroad.EternallandsClient","name":"Example Bundled","project_license":"QPL-1.0"},
    {"app_id":"org.bluej.BlueJ","name":"Example Classpath","project_license":"GPL-2.0-only WITH Classpath-exception-2.0"}"#;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn payload_source_with(hits: &'static str, total: u32, summary: Summary) -> HttpCatalogSource {
    HttpCatalogSource::with_transport(move |_| {
        Ok(format!(
            r#"{{"hits":[{hits}],"page":1,"totalPages":1,"totalHits":{total}}}"#
        ))
    })
    .with_repo_transport(move |url| {
        let index = url.ends_with("/summary.idx");
        Ok(match summary {
            Summary::Down => {
                return Err(crate::services::HttpFetchError::Transport {
                    code: "dns",
                    backend_code: None,
                });
            }
            Summary::Good if index => {
                include_bytes!("../../tests/fixtures/repo-summary/summary.idx").to_vec()
            }
            Summary::Good => {
                include_bytes!("../../tests/fixtures/repo-summary/sub-summary.gz").to_vec()
            }
            Summary::Truncated if index => {
                include_bytes!("../../tests/fixtures/repo-summary/truncated-summary.idx").to_vec()
            }
            Summary::Truncated => {
                include_bytes!("../../tests/fixtures/repo-summary/truncated-sub-summary.gz")
                    .to_vec()
            }
        })
    })
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn payload_source(summary: Summary) -> HttpCatalogSource {
    payload_source_with(PAYLOAD_HITS, 4, summary)
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn open_source_ids(load: CatalogLoad) -> Vec<String> {
    let mut store = discover_after_load(load);
    let _ = store.update(Message::SearchInput("Example".into()));
    let _ = store.update(Message::ToggleFossOnly);
    let mut ids: Vec<_> = store.rows().iter().map(|row| row.id.clone()).collect();
    ids.sort();
    ids
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const WITHOUT_PAYLOADS: [&str; 2] = ["org.bluej.BlueJ", "org.example.Open"];

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn open_source_filter_drops_packages_with_proprietary_payloads() {
    let (cache, _) = memory_cache();
    let load = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_000,
        Some(&cache),
        None,
        false,
    );
    assert_eq!(
        load.requests, 6,
        "one page, three rails and two summary files"
    );
    assert!(!load.stale);
    assert_eq!(open_source_ids(load), WITHOUT_PAYLOADS);

    let warm = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_001,
        Some(&cache),
        None,
        false,
    );
    assert_eq!(warm.requests, 0);
    assert_eq!(
        open_source_ids(warm),
        WITHOUT_PAYLOADS,
        "the cached catalogue keeps the extra-data marks"
    );
}

// A fetched catalogue whose summary is outstanding shows the summary banner
// with its retry, never the saved-copy wording.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn assert_summary_pending_banner(load: crate::catalog::CatalogLoad) {
    let store = discover_after_load(load);
    let dump = render_text_dump(&store);
    let runs = rendered_text_runs(&store);
    assert_eq!(
        count_runs_containing(&dump, crate::ui::discover::summary_pending_banner_title()),
        1,
        "{dump:?}"
    );
    assert_eq!(
        count_runs_containing(&dump, crate::ui::discover::summary_pending_banner_body()),
        1,
        "{dump:?}"
    );
    assert_eq!(
        count_runs_containing(&dump, crate::ui::discover::stale_banner_title()),
        0,
        "{dump:?}"
    );
    assert_eq!(count_runs_containing(&dump, "copy saved"), 0, "{dump:?}");
    assert_eq!(
        count_runs_containing(&runs, crate::ui::discover::RETRY_LABEL),
        1,
        "{runs:?}"
    );
}

// Retrying from a saved copy claims nothing until the new request settles:
// the in-flight banner is neither the saved-copy nor the up-to-date wording.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_retry_in_flight_is_shown_as_refreshing_until_it_settles() {
    use crate::services::HttpFetchError;
    let titles = |store: &Store| {
        let dump = render_text_dump(store);
        [
            crate::ui::discover::stale_banner_title(),
            crate::ui::discover::summary_pending_banner_title(),
            crate::ui::discover::refreshing_banner_title(),
        ]
        .map(|title| count_runs_containing(&dump, title))
    };
    let (cache, _) = memory_cache();
    let pending = crate::load_catalog_cached(
        &payload_source(Summary::Down),
        1_000,
        Some(&cache),
        None,
        false,
    );
    assert!(pending.index.extra_data_pending());
    let offline = HttpCatalogSource::with_transport(|_| {
        Err(HttpFetchError::Transport {
            code: "backend",
            backend_code: Some(6),
        })
    });
    let saved =
        crate::refresh_catalog_with_source(&offline, 1_001, Some(&cache), None, false, &|| false);
    assert!(saved.error.is_some());
    let mut store = discover_after_load(saved.clone());
    assert_eq!(titles(&store), [1, 0, 0]);

    let _ = store.update(Message::RefreshRequested);
    assert!(store.loading_catalog);
    assert_eq!(titles(&store), [0, 0, 1]);
    let dump = render_text_dump(&store);
    assert_eq!(count_runs_containing(&dump, "up to date"), 0, "{dump:?}");
    assert_eq!(count_runs_containing(&dump, "copy saved"), 0, "{dump:?}");

    let _ = store.update(Message::CatalogLoaded(Box::new(pending)));
    assert!(!store.loading_catalog);
    assert_eq!(titles(&store), [0, 1, 0]);

    let _ = store.update(Message::RefreshRequested);
    assert_eq!(titles(&store), [0, 0, 1]);
    let _ = store.update(Message::CatalogLoaded(Box::new(saved)));
    assert_eq!(titles(&store), [1, 0, 0]);
}

// A failed or unusable summary keeps the last good marks, leaves the saved
// index pending so the next load reads the summary again, and shows Discover's
// stale banner until it does.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn assert_unusable_summary_keeps_the_last_marks(failure: Summary) {
    let (cache, _) = memory_cache();
    let good = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_000,
        Some(&cache),
        None,
        false,
    );
    assert!(!good.index.extra_data_pending());

    let outage = crate::refresh_catalog_with_source(
        &payload_source(failure),
        1_001,
        Some(&cache),
        None,
        false,
        &|| false,
    );
    assert!(outage.index.extra_data_pending());
    assert!(outage.stale);
    assert!(discover_after_load(outage.clone()).catalog_stale);
    assert_summary_pending_banner(outage.clone());
    assert_eq!(open_source_ids(outage), WITHOUT_PAYLOADS);

    let again =
        crate::load_catalog_cached(&payload_source(failure), 1_002, Some(&cache), None, false);
    assert!(again.requests > 0, "a pending summary is fetched again");
    assert!(again.stale);
    assert_eq!(open_source_ids(again), WITHOUT_PAYLOADS);

    let recovered = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_003,
        Some(&cache),
        None,
        false,
    );
    assert_eq!(recovered.requests, 6);
    assert!(!recovered.stale);
    assert!(!discover_after_load(recovered).catalog_stale);
    let warm = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_004,
        Some(&cache),
        None,
        false,
    );
    assert_eq!(warm.requests, 0);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_summary_outage_keeps_the_last_marks_and_retries() {
    assert_unusable_summary_keeps_the_last_marks(Summary::Down);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_truncated_summary_with_a_matching_digest_keeps_the_last_marks() {
    assert_unusable_summary_keeps_the_last_marks(Summary::Truncated);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_summary_listing_too_little_of_the_catalogue_is_not_used() {
    const MORE_HITS: &str = r#"
        {"app_id":"org.example.Downloads","name":"Example Downloads","project_license":"MIT"},
        {"app_id":"org.example.Open","name":"Example Open","project_license":"MIT"},
        {"app_id":"org.example.MissingOne","name":"Example Missing One","project_license":"MIT"},
        {"app_id":"org.example.MissingTwo","name":"Example Missing Two","project_license":"MIT"}"#;
    let load = crate::load_catalog_cached(
        &payload_source_with(MORE_HITS, 4, Summary::Good),
        1_000,
        None,
        None,
        false,
    );
    assert!(load.index.extra_data_pending());
    assert_eq!(load.index.extra_data_apps(), None);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn without_any_summary_the_filter_uses_declared_licenses_and_retries() {
    let (cache, _) = memory_cache();
    let load = crate::load_catalog_cached(
        &payload_source(Summary::Down),
        1_000,
        Some(&cache),
        None,
        false,
    );
    assert!(load.index.extra_data_pending());
    assert!(load.stale);
    assert_summary_pending_banner(load.clone());
    assert_eq!(
        open_source_ids(load),
        [
            "org.bluej.BlueJ",
            "org.example.Downloads",
            "org.example.Open"
        ]
    );
    let next = crate::load_catalog_cached(
        &payload_source(Summary::Good),
        1_001,
        Some(&cache),
        None,
        false,
    );
    assert_eq!(next.requests, 6, "the pending summary is fetched again");
    assert_eq!(open_source_ids(next), WITHOUT_PAYLOADS);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_sub_summary_that_does_not_match_its_index_digest_is_not_used() {
    use std::io::Write as _;
    let mut other = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    other.write_all(b"not the indexed summary").unwrap();
    let other = other.finish().unwrap();
    let source = HttpCatalogSource::with_transport(|_| {
        Ok(r#"{"hits":[
            {"app_id":"org.example.Downloads","name":"Example Downloads","project_license":"MIT"}
        ],"page":1,"totalPages":1,"totalHits":1}"#
            .into())
    })
    .with_repo_transport(move |url| {
        Ok(if url.ends_with("/summary.idx") {
            include_bytes!("../../tests/fixtures/repo-summary/summary.idx").to_vec()
        } else {
            other.clone()
        })
    });
    let load = crate::load_catalog_cached(&source, 1_000, None, None, false);
    assert!(load.index.extra_data_pending());
    assert_eq!(load.index.extra_data_apps(), None);
}

#[test]
fn saved_catalogue_banner_body_follows_the_language() {
    use crate::i18n::{test_display_text, test_localizer};
    use crate::ui::discover::stale_banner_body_in;
    let english = test_display_text(&stale_banner_body_in(&test_localizer("en-US"), 3));
    assert_eq!(
        english,
        "Flathub could not be reached, so these apps come from the copy saved 3 hours ago. \
         Newly published apps and updates are missing until it refreshes."
    );
    let german = test_localizer("de");
    let body = test_display_text(&stale_banner_body_in(&german, 3));
    assert!(body.starts_with("Flathub war nicht erreichbar"), "{body}");
    assert!(body.contains("aus der vor 3 Stunden gespeicherten Kopie"), "{body}");
    // The catalogue capitalises a standalone age; the sentence uses it mid-sentence.
    let body = test_display_text(&stale_banner_body_in(&german, 1));
    assert!(body.contains("aus der vor einer Stunde gespeicherten Kopie"), "{body}");
    let body = test_display_text(&stale_banner_body_in(&test_localizer("fr"), 72));
    assert!(body.contains("copie enregistrée il y a 3 jours"), "{body}");
}

#[test]
fn empty_catalogue_page_follows_the_language() {
    use crate::i18n::{source_key, test_display_text, test_localizer};
    use crate::services::{
        CANCELLED_SUMMARY, ENCODING_SUMMARY, HEADER_SUMMARY, INVALID_DOCUMENT_SUMMARY,
        NETWORK_SUMMARY, PAYLOAD_SUMMARY, POLICY_SUMMARY, STATUS_SUMMARY, TIMEOUT_SUMMARY,
        TLS_SUMMARY, UNSUPPORTED_SCHEMA_SUMMARY,
    };
    use crate::ui::discover::catalog_error_description_in;
    // Every failure the page can carry is a translated message.
    for reason in [
        CANCELLED_SUMMARY,
        POLICY_SUMMARY,
        STATUS_SUMMARY,
        HEADER_SUMMARY,
        PAYLOAD_SUMMARY,
        ENCODING_SUMMARY,
        TLS_SUMMARY,
        TIMEOUT_SUMMARY,
        NETWORK_SUMMARY,
        INVALID_DOCUMENT_SUMMARY,
        UNSUPPORTED_SCHEMA_SUMMARY,
    ] {
        assert!(source_key(reason).is_some(), "{reason}");
    }
    let english = test_display_text(&catalog_error_description_in(
        &test_localizer("en-US"),
        NETWORK_SUMMARY,
    ));
    assert_eq!(
        english,
        "No catalogue has been saved yet, so there is nothing to browse offline. \
         Check your connection and try again. (Flathub could not be reached over the network.)"
    );
    let german = test_display_text(&catalog_error_description_in(
        &test_localizer("de"),
        NETWORK_SUMMARY,
    ));
    assert!(
        german.starts_with("Es wurde noch kein Katalog gespeichert"),
        "{german}"
    );
    assert!(
        german.ends_with("(Flathub war über das Netzwerk nicht erreichbar.)"),
        "{german}"
    );
    let british = test_display_text(&catalog_error_description_in(
        &test_localizer("en-GB"),
        "The catalog is busy. Try again.",
    ));
    assert!(
        british.ends_with("(The catalogue is busy. Try again.)"),
        "{british}"
    );
    // A reason without a message is shown as given.
    let french = test_display_text(&catalog_error_description_in(&test_localizer("fr"), "E42"));
    assert!(
        french.starts_with("Aucun catalogue n’a encore été enregistré"),
        "{french}"
    );
    assert!(french.ends_with("(E42)"), "{french}");
}
