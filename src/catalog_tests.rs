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

#[test]
fn loading_featured_keeps_the_enzim_apps_rows_in_place() {
    use crate::services::AppEntry;
    use iced_test::selector::Candidate;

    fn row_y(store: &Store, name: &'static str) -> f32 {
        let mut ui = iced_test::Simulator::new(store.view());
        ui.find(move |candidate: Candidate<'_>| match candidate {
            Candidate::Text {
                content, bounds, ..
            } if content == name => Some(bounds.y),
            _ => None,
        })
        .unwrap()
    }

    let (mut store, ()) = Store::boot_for_test();
    store.loading_catalog = true;
    store.enzimos_apps = vec![AppEntry {
        id: "org.enzim.Fixture".into(),
        name: "Enzim test app".into(),
        ..AppEntry::default()
    }];
    let before = row_y(&store, "Enzim test app");
    store.loading_catalog = false;
    store.catalog.popular = vec![AppEntry {
        id: "org.flathub.Fixture".into(),
        name: "Featured test app".into(),
        ..AppEntry::default()
    }];
    store.refresh_projection();

    assert_eq!(row_y(&store, "Enzim test app"), before);
    assert!(row_y(&store, "Featured test app") > before);
}

#[test]
fn library_summary_sizes_only_the_filtered_apps() {
    use crate::services::AppEntry;
    let (mut store, ()) = Store::boot_for_test();
    store.installed = vec![
        AppEntry {
            id: "org.enzim.Video".into(),
            name: "Video".into(),
            size: "40 MB".into(),
            ..AppEntry::default()
        },
        AppEntry {
            id: "org.enzim.Unrelated".into(),
            name: "Unrelated".into(),
            size: "1 GB".into(),
            ..AppEntry::default()
        },
    ];
    store.route = Route::Library;
    store.refresh_projection();
    let _ = store.update(Message::LibrarySearchInput("Video".into()));
    assert_eq!(store.rows().len(), 1);
    assert!(render_finds(
        &store,
        &crate::services::format_size_bytes(crate::services::parse_size_bytes("40 MB"))
    ));
    assert!(!render_finds(
        &store,
        &crate::model::library_total_size(&store.installed)
    ));
}
