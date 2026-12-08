//! Featured image loading and scroll helpers.

use super::*;

use iced::Task;

impl Store {
    // Start one selected-hero load. The placeholder is `Loading` before the
    // task returns so paging has immediate feedback.
    pub(crate) fn ensure_featured_image(&mut self, app_id: String) -> Task<Message> {
        if app_id.is_empty() {
            return Task::none();
        }
        // A deferred hero holds a Loading placeholder but no live submission, so
        // paging back re-drives it; an inflight or resolved hero is reused.
        if let Some(index) = self.featured_deferred.iter().position(|id| id == &app_id) {
            self.featured_deferred.remove(index);
            return self.dispatch_featured_load(app_id);
        }
        if self.featured_images.contains_key(&app_id) {
            return Task::none();
        }
        // An enzimOS app shown from its installed copy waits for its
        // catalogue listing, which names its artwork.
        if self.is_enzimos_featured(&app_id) && !self.enzimos_apps.iter().any(|e| e.id == app_id) {
            return Task::none();
        }
        self.dispatch_featured_load(app_id)
    }

    // Submit one hero load onto the bounded read pool under a fresh generation.
    //
    // Awaiting the returned [`BlockingTask`] offloads the metadata read, curl
    // transport and decode onto a pool worker. A saturated pool settles the
    // submission as `Busy` without running the closure.
    pub(crate) fn dispatch_featured_load(&mut self, app_id: String) -> Task<Message> {
        let Some(cache) = self.cache_cap() else {
            return Task::none();
        };
        self.featured_generation = self.featured_generation.wrapping_add(1);
        let generation = self.featured_generation;
        self.featured_generations.insert(app_id.clone(), generation);
        self.featured_images
            .insert(app_id.clone(), featured_image::HeroImageState::Loading);
        let cache_root = cache.featured_cache_path().to_path_buf();
        let refused_app = app_id.clone();
        // An enzimOS app's artwork comes from its own catalogue listing; its
        // id is never sent to Flathub.
        let enzimos_shot = self
            .is_enzimos_featured(&app_id)
            .then(|| self.enzimos_banner_shot(&app_id));
        let task = self
            .read_owner
            .submit(generation, move |_ctx| match enzimos_shot {
                Some(Some(url)) => featured_image::load_enzimos(cache_root, app_id, url),
                Some(None) => featured_image::HeroImageOutcome {
                    app_id,
                    brand: None,
                    result: Err("no screenshot supplied".to_owned()),
                },
                None => featured_image::load(cache_root, app_id),
            });
        read_pool_task(
            task,
            move |outcome| Message::FeaturedImageLoaded {
                generation,
                outcome,
            },
            move |error| Message::FeaturedImageRefused {
                app_id: refused_app,
                generation,
                busy: matches!(error, enzui_core::blocking_task::BlockingTaskError::Busy),
            },
        )
    }

    // Whether a hero settlement still governs its app: it names the app's live
    // generation and the app remains a current hero page.
    pub(crate) fn featured_settlement_is_current(&self, app_id: &str, generation: u64) -> bool {
        self.featured_generations.get(app_id) == Some(&generation)
            && self.current_featured_ids().iter().any(|id| id == app_id)
    }

    // Re-drive at most one still-current retained hero intent; a retired intent
    // is dropped. A re-refused intent returns to the queue for a later tick,
    // so this never resubmits the request refused in the same turn.
    pub(crate) fn retry_one_deferred_featured(&mut self) -> Task<Message> {
        while !self.featured_deferred.is_empty() {
            let app_id = self.featured_deferred.remove(0);
            if self.current_featured_ids().iter().any(|id| id == &app_id) {
                return self.dispatch_featured_load(app_id);
            }
            self.featured_generations.remove(&app_id);
            self.featured_images.remove(&app_id);
        }
        Task::none()
    }

    /// The enzimOS apps the banner features: the curated apps first, then
    /// the remaining enzimOS apps, up to the curated count.
    pub(crate) fn enzimos_featured_entries(&self) -> Vec<&AppEntry> {
        let mut entries = self.enzimos_home_entries();
        entries.sort_by_key(|entry| {
            featured_image::ENZIMOS_FEATURED_ORDER
                .iter()
                .position(|id| *id == entry.id)
                .unwrap_or(usize::MAX)
        });
        entries.truncate(featured_image::ENZIMOS_FEATURED_ORDER.len());
        entries
    }

    fn is_enzimos_featured(&self, app_id: &str) -> bool {
        self.enzimos_featured_entries()
            .iter()
            .any(|entry| entry.id == app_id)
    }

    // The first screenshot of an enzimOS app's catalogue listing.
    fn enzimos_banner_shot(&self, app_id: &str) -> Option<String> {
        let detail = self
            .enzimos_apps
            .iter()
            .find(|entry| entry.id == app_id)?
            .enzimos_detail
            .as_ref()?;
        detail
            .screenshot_candidates
            .first()?
            .sizes
            .first()
            .map(|size| size.src.clone())
            .filter(|url| !url.is_empty())
    }

    // Current hero ids in fallback order: enzimOS apps when the enzimOS
    // repository lists any, otherwise Flathub's leading apps. Kept
    // effect-free so it is safe to call while adopting a catalogue, before
    // the projection cache is synced.
    pub(crate) fn current_featured_ids(&self) -> Vec<String> {
        let enzimos = self.enzimos_featured_entries();
        if !enzimos.is_empty() {
            return enzimos.into_iter().map(|entry| entry.id.clone()).collect();
        }
        let source = if !self.catalog.popular.is_empty() {
            &self.catalog.popular
        } else if !self.catalog.trending.is_empty() {
            &self.catalog.trending
        } else {
            &self.catalog.new
        };
        source
            .iter()
            .take(3)
            .map(|entry| entry.id.clone())
            .collect()
    }

    // Drop artwork for apps that left the banner, so the memory bound holds
    // and a load still in flight for a dropped page cannot revive it.
    pub(crate) fn retire_stale_featured(&mut self) {
        let current = self.current_featured_ids();
        self.featured_images
            .retain(|app_id, _| current.iter().any(|id| id == app_id));
        self.featured_generations
            .retain(|app_id, _| current.iter().any(|id| id == app_id));
        self.featured_deferred
            .retain(|app_id| current.iter().any(|id| id == app_id));
        if self
            .featured_page
            .as_ref()
            .is_some_and(|page| !current.iter().any(|id| id == page.as_str()))
        {
            self.featured_page = None;
        }
    }

    // Warm the shown banner page and its neighbours so paging either way
    // does not reveal a fresh loading placeholder.
    pub(crate) fn ensure_initial_featured_image(&mut self) -> Task<Message> {
        let ids = self.current_featured_ids();
        let count = ids.len();
        if count == 0 {
            return Task::none();
        }
        let shown = self
            .featured_page
            .as_ref()
            .and_then(|page| ids.iter().position(|id| id == page.as_str()))
            .unwrap_or(0);
        let mut wanted: Vec<String> = Vec::with_capacity(3);
        for index in [shown, (shown + 1) % count, (shown + count - 1) % count] {
            if !wanted.contains(&ids[index]) {
                wanted.push(ids[index].clone());
            }
        }
        let tasks: Vec<_> = wanted
            .into_iter()
            .map(|id| self.ensure_featured_image(id))
            .collect();
        Task::batch(tasks)
    }

    // Send a virtual list back to the top: the realisation window this frame
    // (the geometry cell the build reads) and the scrollable's own pixel
    // offset (the operation). The old `self.*_scroll = 0.0` did only the
    // first half, and only by accident.
    pub(crate) fn scroll_geometry_to_top(
        cell: &enzui_widgets::scroll_view::ScrollGeometryCell,
        id: &'static str,
    ) -> Task<Message> {
        if let Some(g) = cell.get() {
            cell.set(enzui_widgets::scroll_view::ScrollGeometry {
                translation: iced::Vector::ZERO,
                ..g
            });
        }
        Self::scroll_to_top_operation(id)
    }

    pub(crate) fn scroll_to_top_operation(id: &'static str) -> Task<Message> {
        iced::widget::operation::scroll_to(
            iced::advanced::widget::Id::new(id),
            iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
            iced::advanced::widget::operation::Animation::Instant,
        )
    }
}
