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
fn banner_features_enzimos_apps_above_their_section_and_the_catalogue() {
    use crate::services::AppEntry;

    let enzimos = |id: &str, name: &str| AppEntry {
        id: id.into(),
        name: name.into(),
        origin: "enzimos".into(),
        from_enzimos: true,
        ..AppEntry::default()
    };
    let (mut store, ()) = Store::boot_for_test();
    store.loading_catalog = true;
    store.enzimos_apps = vec![
        enzimos("org.enzim.Fixture", "Enzim test app"),
        enzimos("io.github.enzui.Text", "Text"),
    ];
    // The curated apps lead the banner, then the other enzimOS apps.
    assert_eq!(
        store.current_featured_ids(),
        ["io.github.enzui.Text", "org.enzim.Fixture"]
    );
    let banner = y_of(&store, "Featured: Text").unwrap();
    let row = y_of(&store, "Enzim test app").unwrap();
    assert!(banner < row);

    // Flathub's catalogue arriving changes neither the banner nor the
    // enzimOS rows, and lists below them.
    store.loading_catalog = false;
    store.catalog.popular = vec![AppEntry {
        id: "org.flathub.Fixture".into(),
        name: "Popular test app".into(),
        ..AppEntry::default()
    }];
    store.refresh_projection();
    assert_eq!(
        store.current_featured_ids(),
        ["io.github.enzui.Text", "org.enzim.Fixture"]
    );
    assert_eq!(y_of(&store, "Featured: Text").unwrap(), banner);
    assert_eq!(y_of(&store, "Enzim test app").unwrap(), row);
    assert!(y_of(&store, "Popular test app").unwrap() > row);
}

#[test]
fn banner_falls_back_to_flathub_without_enzimos_apps() {
    use crate::services::AppEntry;
    let (mut store, ()) = Store::boot_for_test();
    store.catalog.popular = (0..5)
        .map(|index| AppEntry {
            id: format!("org.flathub.App{index}"),
            name: format!("App {index}"),
            ..AppEntry::default()
        })
        .collect();
    store.refresh_projection();
    assert_eq!(
        store.current_featured_ids(),
        ["org.flathub.App0", "org.flathub.App1", "org.flathub.App2"]
    );
    assert!(y_of(&store, "Featured: App 0").is_some());
}

#[test]
fn installed_banner_app_offers_open() {
    use crate::services::AppEntry;
    let (mut store, ()) = Store::boot_for_test();
    store.enzimos_apps = vec![AppEntry {
        id: "io.github.enzui.Text".into(),
        name: "Text".into(),
        origin: "enzimos".into(),
        from_enzimos: true,
        installed: true,
        ..AppEntry::default()
    }];
    store.refresh_projection();
    assert!(y_of(&store, "Featured: Text").is_some());
    assert!(y_of(&store, "Install Text").is_none());
    assert!(y_of(&store, crate::i18n::label("Open")).is_some());
}

#[test]
fn installed_banner_app_waits_for_its_listing_before_loading_artwork() {
    use crate::services::{AppEntry, InstallScope, RemoteInfo};
    let (mut store, ()) = Store::boot_for_test();
    assert!(store.cache_cap().is_some());
    store.remotes = vec![RemoteInfo {
        name: "enzimos".into(),
        title: "enzim Apps".into(),
        url: "https://flatpak.enzim.dev/repo/".into(),
        options: "user".into(),
    }];
    store.installed = vec![AppEntry {
        id: "io.github.enzui.Text".into(),
        name: "Text".into(),
        origin: "enzimos".into(),
        installed: true,
        install_scope: InstallScope::User,
        ..AppEntry::default()
    }];
    assert_eq!(store.current_featured_ids(), ["io.github.enzui.Text"]);

    // No listing yet: nothing is settled that the listing could not replace.
    let _ = store.ensure_initial_featured_image();
    assert!(store.featured_images.is_empty());

    store.enzimos_apps = vec![AppEntry {
        id: "io.github.enzui.Text".into(),
        name: "Text".into(),
        origin: "enzimos".into(),
        from_enzimos: true,
        ..AppEntry::default()
    }];
    let _ = store.ensure_initial_featured_image();
    assert!(store.featured_images.contains_key("io.github.enzui.Text"));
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

#[test]
fn search_settles_only_the_latest_edit_and_enter_commits_immediately() {
    let (mut store, ()) = Store::boot_for_test();
    let entries = (0..300).map(|i| crate::services::AppEntry {
        name: format!("Straße {i}"),
        id: format!("org.example.App{i}"),
        category: "game".into(),
        downloads: i,
        ..Default::default()
    });
    let index = CatalogIndex::build(entries, [], 1, 300);
    let _ = store.update(Message::CatalogLoaded(Box::new(CatalogLoad::fresh(
        index, 0,
    ))));
    store.search_popup_open = true;
    let _ = store.update(Message::SearchPopupInput("wrong".into()));
    let old = store.search_revision;
    let _ = store.update(Message::SearchPopupInput("STRASSE".into()));
    let _ = store.update(Message::SearchSettled(old));
    assert_ne!(store.search_query, "wrong");
    assert_eq!(store.search_field_text(), "STRASSE");
    let _ = store.update(Message::SearchSettled(store.search_revision));
    assert_eq!(store.search_popup_total, 300);
    assert_eq!(
        store.search_popup_results.len(),
        crate::ui::search_popup::SEARCH_POPUP_RESULTS
    );
    let _ = store.update(Message::SearchPopupInput("Straße 299".into()));
    let _ = store.update(Message::SearchPopupShowAll);
    assert_eq!(store.rows().len(), 1);
    let candidates = store.catalog_candidates();
    let previews = crate::model::category_previews(candidates.iter().copied());
    let full = crate::model::category_rows_from(candidates.into_iter(), "game");
    assert_eq!(previews["game"].0, full.len());
    assert!(
        previews["game"]
            .1
            .iter()
            .copied()
            .eq(full.iter().take(crate::ui::search::CATEGORY_PREVIEW_CAP))
    );
}

#[test]
fn incremental_icons_update_visible_rows_without_ranking_again_and_evict_old_images() {
    let (mut store, ()) = Store::boot_for_test();
    let limit = crate::startup_load::MAX_MEMORY_ICONS;
    let entries = (0..=limit).map(|i| crate::services::AppEntry {
        name: format!("Game {i}"),
        id: format!("org.example.App{i}"),
        category: "game".into(),
        ..Default::default()
    });
    let index = CatalogIndex::build(entries, [], 1, limit as u32 + 1);
    let _ = store.update(Message::CatalogLoaded(Box::new(CatalogLoad::fresh(
        index, 0,
    ))));
    let _ = store.update(Message::CategorySelected("game".into()));
    let image = crate::bounded_image::decode_local_svg_icon(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#,
        &|| false,
    )
    .unwrap();
    let builds = store.projection_builds.get();
    for i in 0..=limit {
        let _ = store.update(Message::CatalogIconsLoaded {
            generation: store.catalog_generation,
            icons: [(format!("org.example.App{i}"), image.clone())].into(),
        });
    }
    assert!(
        store
            .rows()
            .iter()
            .find(|r| r.id == "org.example.App0")
            .unwrap()
            .icon_image
            .is_none()
    );
    assert_eq!(
        store
            .rows()
            .iter()
            .filter(|e| e.icon_image.is_some())
            .count(),
        limit
    );
    assert_eq!(store.projection_builds.get(), builds);
}
