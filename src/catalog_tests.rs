//! Offline catalogue ingestion, indexing, persistence and startup regression tests.

use crate::catalog::{CACHE_FORMAT_ID, CACHE_VERSION, CatalogIndex, CatalogLoad};
use crate::{Message, Route, Store};
use enzui_core::persist::{InMemoryBackend, Store as PersistStore};

#[path = "catalog_tests/http_tests.rs"]
mod http_tests;

#[path = "catalog_tests/parse_tests.rs"]
mod parse_tests;

/// A `persist::Store` over an in-memory backend: a cache that cannot touch the
/// developer's home directory.
fn memory_cache() -> (PersistStore<CatalogIndex>, InMemoryBackend) {
    let backend = InMemoryBackend::new();
    let store = PersistStore::<CatalogIndex>::new(backend.clone(), CACHE_FORMAT_ID, CACHE_VERSION);
    (store, backend)
}

// Whether the rendered frame contains `needle` anywhere in its text or its
// accessible labels.
pub(crate) fn render_finds(store: &Store, needle: &str) -> bool {
    use iced_test::selector::Candidate;
    let needle = needle.to_owned();
    let view = store.view();
    let mut ui = iced_test::Simulator::new(view);
    ui.find(move |candidate: Candidate<'_>| match candidate {
        Candidate::Text { content, .. } if content.contains(&needle) => Some(()),
        Candidate::Custom { state, .. } => state
            .downcast_ref::<enzui_core::collect::SemanticsNode>()
            .and_then(|node| node.semantics.label.clone())
            .filter(|label| label.contains(&needle))
            .map(|_| ()),
        _ => None,
    })
    .is_ok()
}

// The top of the first text or accessible label equal to `needle`, ignoring
// the isolation marks formatted labels carry.
fn y_of(store: &Store, needle: &'static str) -> Option<f32> {
    use iced_test::selector::Candidate;
    let mut ui = iced_test::Simulator::new(store.view());
    ui.find(move |candidate: Candidate<'_>| match candidate {
        Candidate::Text {
            content, bounds, ..
        } if content == needle => Some(bounds.y),
        Candidate::Custom { state, bounds, .. } => state
            .downcast_ref::<enzui_core::collect::SemanticsNode>()
            .and_then(|node| node.semantics.label.clone())
            .filter(|label| label.replace(['\u{2068}', '\u{2069}'], "") == needle)
            .map(|_| bounds.y),
        _ => None,
    })
    .ok()
}

#[test]
fn boot_reuses_a_fresh_catalogue_but_rechecks_expired_and_future_stamps() {
    let cache =
        crate::roots::CacheCapability::for_test(&crate::test_scratch::path("boot-cache")).unwrap();
    let disk = crate::catalog::cache_store(Some(&cache)).unwrap();
    let now = 100_000;
    let phase = |time| crate::load_catalog_cache_phase(Some(cache.clone()), time, false, &|| false);
    assert!(phase(now).needs_ingest);
    let load = crate::refresh_catalog_with_source(
        &http_tests::successful_http_source(),
        now,
        Some(&disk),
        None,
        false,
        &|| false,
    );
    assert_eq!(phase(now).paint.index, load.index);
    assert!(!phase(now).needs_ingest);
    assert!(phase(now - 1).needs_ingest);
    assert!(phase(now + crate::catalog::CATALOG_TTL_SECS + 1).needs_ingest);
}
