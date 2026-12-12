//! Catalogue entries and loading.

use super::*;

use iced::Task;

impl Store {
    /// The full [`AppEntry`] for an app id, preferring the installed copy (which
    /// carries the accurate installed `size`/`version`) and falling back to the
    /// catalogue. `None` when the id is in neither — e.g. an app opened by
    /// `detail=<id>` that is not installed and not in the cold catalogue, in
    /// which case the detail page shows only the id and permissions.
    pub(crate) fn app_entry(&self, app_id: &str) -> Option<AppEntry> {
        if let Some(e) = self.installed.iter().find(|e| e.id == app_id) {
            return Some(e.clone());
        }

        self.catalog_entry(app_id).cloned()
    }

    pub(crate) fn detail_entry(&self, app_id: &str) -> Option<AppEntry> {
        if self.detail_install_scope != services::InstallScope::Unknown
            && let Some(entry) = self.installed.iter().find(|entry| {
                entry.id == app_id
                    && entry.origin == self.detail_origin
                    && entry.install_scope == self.detail_install_scope
            })
        {
            let mut entry = entry.clone();
            self.enrich_flathub_deployment(&mut entry);
            return Some(entry);
        }
        match self.detail_origin.as_str() {
            origin if origin == services::FLATHUB_REPOSITORY.origin => {
                self.flathub_catalog_entry(app_id)
            }
            origin if origin == services::ENZIMOS_REPOSITORY.origin => {
                self.enzimos_apps.iter().find(|entry| entry.id == app_id)
            }
            _ => None,
        }
        .cloned()
    }

    pub(crate) fn enrich_flathub_deployment(&self, entry: &mut AppEntry) {
        if let Some(catalogue) = self.flathub_metadata_for(entry) {
            if entry.icon_image.is_none() {
                entry.icon_image = catalogue.icon_image.clone();
            }
            if entry.summary.is_empty() {
                entry.summary.clone_from(&catalogue.summary);
            }
            entry.description.clone_from(&catalogue.description);
            entry.publisher.clone_from(&catalogue.publisher);
        }
    }

    fn flathub_metadata_for(&self, entry: &AppEntry) -> Option<&AppEntry> {
        if entry.from_flathub {
            self.flathub_catalog_entry(&entry.id)
        } else {
            None
        }
    }

    // Prefer the indexed catalogue; rail-only entries remain a fallback.
    pub(crate) fn catalog_entry(&self, app_id: &str) -> Option<&AppEntry> {
        self.enzimos_apps
            .iter()
            .find(|entry| entry.id == app_id)
            .or_else(|| self.flathub_catalog_entry(app_id))
    }

    pub(crate) fn flathub_catalog_entry(&self, app_id: &str) -> Option<&AppEntry> {
        if let Some(e) = self.catalog_index.entry(app_id) {
            return Some(e);
        }
        self.catalog
            .popular
            .iter()
            .chain(self.catalog.trending.iter())
            .chain(self.catalog.new.iter())
            .chain(self.catalog.updated.iter())
            .find(|e| e.id == app_id)
    }

    // Ranking rails contain catalogue IDs so each app retains one authoritative entry.
    pub(crate) fn adopt_catalog(&mut self, load: catalog::CatalogLoad) {
        self.catalog_cache_load_error = load.cache_load_error;
        // A failed refresh with nothing cached must not wipe a catalogue that
        // is already on screen.
        if load.index.is_empty() && !self.catalog_index.is_empty() {
            self.catalog_stale = true;
            self.catalog_error = load.error;
            return;
        }
        self.catalog = load.index.rails_catalogs();
        self.catalog_index = load.index;
        self.catalog_stale = load.stale;
        self.catalog_error = load.error;
        self.enrich_installed();

        self.retire_stale_featured();
    }

    pub(crate) fn apply_catalog_load(&mut self, load: catalog::CatalogLoad) -> Task<Message> {
        self.loading_catalog = false;
        self.adopt_catalog(load);
        Task::batch([
            self.ensure_initial_featured_image(),
            self.resume_catalog_detail(),
        ])
    }

    // Retire earlier replies when the public catalogue or deployment source changes eligibility.
    pub(crate) fn resume_catalog_detail(&mut self) -> Task<Message> {
        if self.route == Route::Detail
            && let Some(app_id) = self.detail_app_id.clone()
            && self.detail_metadata_authorized
                != self.detail_metadata_allowed(
                    &app_id,
                    &self.detail_origin,
                    &self.detail_install_scope,
                )
        {
            return self.batch1_open_app_detail_from(
                app_id,
                self.detail_origin.clone(),
                self.detail_install_scope.clone(),
            );
        }
        Task::none()
    }

    // Cached entries paint before network refresh, including stale entries.
    pub(crate) fn dispatch_catalog_cache_load(&mut self) -> Task<Message> {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        self.loading_catalog = true;
        self.catalog_error = None;
        let cache = self.cache_cap();
        let now = catalog::now_secs();
        let fixture = services::fixture_enabled();
        let task = self.catalog_owner.submit(generation, move |ctx| {
            Box::new(load_catalog_cache_phase(cache, now, fixture, &|| {
                ctx.is_cancelled()
            }))
        });
        Task::future(async move {
            match task.await.into_result() {
                Ok(phase) => Message::CatalogCacheLoaded { generation, phase },
                Err(error) => Message::CatalogUnavailable {
                    generation,
                    busy: matches!(error, enzui_core::blocking_task::BlockingTaskError::Busy),
                },
            }
        })
    }

    // Cache loading and its network refresh share one supersession key.
    pub(crate) fn dispatch_catalog_ingest(&mut self, generation: u64) -> Task<Message> {
        self.catalog_icons_task = None;
        self.active_icons.clear();
        self.home_icons.clear();
        self.row_icons.clear();
        self.loading_catalog = true;
        let cache = self.cache_cap();
        let source = std::sync::Arc::clone(&self.catalog_source);
        let task = self.catalog_owner.submit(generation, move |ctx| {
            Box::new(refresh_catalog_from(cache, source, &|| ctx.is_cancelled()))
        });
        Task::future(async move {
            match task.await.into_result() {
                Ok(load) => Message::CatalogIngested { generation, load },
                Err(error) => Message::CatalogUnavailable {
                    generation,
                    busy: matches!(error, enzui_core::blocking_task::BlockingTaskError::Busy),
                },
            }
        })
    }

    pub(crate) fn start_catalog_icons(&mut self) -> Task<Message> {
        if self.search_popup_open {
            return self.refresh_search_popup();
        }
        if self.cache_cap().is_none() || services::fixture_enabled() {
            return Task::none();
        }
        if self.route == Route::Discover
            || (self.route == Route::Categories && self.browse_category.is_none())
        {
            self.home_icons = startup_load::visible_icon_entries(&self.catalog_index)
                .into_iter()
                .map(|e| e.id)
                .collect();
        }
        let geometry = match self.route {
            Route::Search => self.search_scroll.clone(),
            Route::Categories if self.browse_category.is_some() => self.category_scroll.clone(),
            _ => return self.pump_icons(),
        };
        self.fetch_visible_row_icons(&geometry)
    }

    // Only one batch may occupy the catalogue worker. A newer viewport replaces
    // pending rows and takes priority over background previews.
    pub(crate) fn pump_icons(&mut self) -> Task<Message> {
        if self.catalog_icons_task.is_some() || self.loading_catalog || self.closing {
            return Task::none();
        }
        let Some(cache) = self.cache_cap() else {
            return Task::none();
        };
        let mut entries = Vec::new();
        let previews = !self.search_popup_open
            && (self.route == Route::Discover
                || (self.route == Route::Categories && self.browse_category.is_none()));
        while entries.len() < 4 {
            let Some(id) = self.row_icons.pop_front().or_else(|| {
                if previews {
                    self.home_icons.pop_front()
                } else {
                    None
                }
            }) else {
                break;
            };
            if let Some(entry) = self.catalog_index.entry(&id)
                && entry.icon_image.is_none()
                && !entry.icon_url.is_empty()
                && !self.active_icons.contains(&id)
            {
                self.active_icons.push(id);
                entries.push(entry.clone());
            }
        }
        if entries.is_empty() {
            return Task::none();
        }
        let generation = self.catalog_generation;
        let task = self.catalog_owner.submit(generation, move |ctx| {
            services::cache_icons_for(cache.icons(), &entries, &|| ctx.is_cancelled())
        });
        let (task, handle) = Task::future(async move {
            let icons = task.await.into_result().unwrap_or_default();
            Message::CatalogIconsLoaded { generation, icons }
        })
        .abortable();
        self.catalog_icons_task = Some(handle.abort_on_drop());
        task
    }

    // Advance the generation and dispatch a network refresh directly, so a
    // slower boot cache read or ingest still in flight cannot overwrite it.
    pub(crate) fn dispatch_catalog_refresh(&mut self) -> Task<Message> {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        self.catalog_error = None;
        self.dispatch_catalog_ingest(generation)
    }

    // Borrow indexed, rail-only and installed entries so cold catalogues retain sideloaded apps.
    pub(crate) fn catalog_candidates(&self) -> Vec<&AppEntry> {
        let mut out: Vec<&AppEntry> = Vec::with_capacity(self.catalog_index.len() + 64);
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for e in self
            .enzimos_apps
            .iter()
            .chain(self.installed.iter().filter(|entry| entry.from_enzimos))
        {
            if seen.insert(e.id.as_str()) {
                out.push(e);
            }
        }
        // The index is already unique. Only track the small set of overrides.
        out.extend(
            self.catalog_index
                .entries()
                .iter()
                .filter(|e| !seen.contains(e.id.as_str())),
        );
        for e in self
            .catalog
            .popular
            .iter()
            .chain(self.catalog.trending.iter())
            .chain(self.catalog.new.iter())
            .chain(self.catalog.updated.iter())
            .chain(self.installed.iter())
        {
            if self.catalog_index.entry(&e.id).is_none() && seen.insert(e.id.as_str()) {
                out.push(e);
            }
        }
        out
    }

    // Whether the shown catalogue was fetched by a settled refresh and only its
    // repository summary is outstanding, rather than a saved copy shown after a
    // failure. A refresh in flight clears the error before it has a result.
    pub(crate) fn catalog_summary_only_pending(&self) -> bool {
        !self.loading_catalog
            && self.catalog_error.is_none()
            && self.catalog_index.extra_data_pending()
    }

    // How old the shown catalogue is, in whole hours, for the stale banner.
    pub(crate) fn catalog_age_hours(&self) -> u64 {
        if self.catalog_index.fetched_at() == 0 {
            return 0;
        }
        self.catalog_index.age_secs(catalog::now_secs()) / 3600
    }

    // The validated icon for an app id, borrowed from whichever list holds it.
    //
    // An operation carries only an id and a name, and `app_entry` would clone
    // a whole entry, including its decoded image, per row per frame.
    pub(crate) fn app_icon_image(&self, app_id: &str) -> Option<&bounded_image::RenderImage> {
        if let Some(installed) = self.installed.iter().find(|entry| entry.id == app_id) {
            return installed.icon_image.as_ref().or_else(|| {
                self.flathub_metadata_for(installed)
                    .and_then(|entry| entry.icon_image.as_ref())
            });
        }
        self.catalog_entry(app_id)
            .and_then(|entry| entry.icon_image.as_ref())
    }
}
