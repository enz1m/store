//! Fourth reducer batch: catalog, install, operations, remotes.

use super::*;

use iced::Task;

impl Store {
    pub(crate) fn batch4_remotes_read_terminated(
        &mut self,
        request: u64,
        terminal: flatpak::ReadTaskError,
    ) -> Task<Message> {
        self.deferred_owned_reads.retry_settled(request);
        let intent = OwnedReadIntent::Remotes { request };
        if !self.owned_read_is_current(&intent) {
            return self.pump_deferred_owned_read();
        }
        self.pending_catalog_install = None;
        self.remotes_load =
            services::RemoteLoad::Failed(read_terminal_text("Repository read", terminal));
        let permission_read = self.resume_detail_permission_read();
        if terminal == flatpak::ReadTaskError::Busy {
            self.retain_deferred_owned_read(intent);
            permission_read
        } else {
            Task::batch([permission_read, self.pump_deferred_owned_read()])
        }
    }

    #[allow(
        clippy::boxed_local,
        reason = "Consume the boxed event payload without copying its catalog data"
    )]
    pub(crate) fn batch4_catalog_cache_loaded(
        &mut self,
        generation: u64,
        phase: Box<CatalogCachePhase>,
    ) -> Task<Message> {
        if generation != self.catalog_generation {
            // A newer refresh advanced the generation while this cache
            // read was in flight; discarding it keeps the newer answer.
            return Task::none();
        }
        let phase = *phase;
        self.adopt_catalog(phase.paint);
        let detail = self.resume_catalog_detail();
        if phase.needs_ingest {
            Task::batch([self.dispatch_catalog_ingest(generation), detail])
        } else {
            self.loading_catalog = false;
            Task::batch([
                self.ensure_initial_featured_image(),
                detail,
                self.start_catalog_icons(),
            ])
        }
    }

    #[allow(
        clippy::boxed_local,
        reason = "Consume the boxed event payload without copying its catalog data"
    )]
    pub(crate) fn batch4_catalog_ingested(
        &mut self,
        generation: u64,
        load: Box<catalog::CatalogLoad>,
    ) -> Task<Message> {
        if generation != self.catalog_generation {
            // A stale boot or superseded ingest cannot overwrite the
            // catalogue a newer refresh is resolving.
            return Task::none();
        }
        let paint = self.apply_catalog_load(*load);
        Task::batch([paint, self.start_catalog_icons()])
    }

    pub(crate) fn batch4_catalog_unavailable(
        &mut self,
        generation: u64,
        busy: bool,
    ) -> Task<Message> {
        if generation != self.catalog_generation {
            return Task::none();
        }
        self.loading_catalog = false;
        self.catalog_error = Some(if busy {
            "The catalog is busy. Try again.".to_owned()
        } else {
            "The catalog is temporarily unavailable. Try again.".to_owned()
        });
        Task::none()
    }

    pub(crate) fn batch4_install_requested(&mut self, id: String, name: String) -> Task<Message> {
        if self.can_prepare_enzimos_install(&id) {
            if self.catalog_remote_adding.is_some() {
                return Task::none();
            }
            self.pending_catalog_install = Some(crate::app_state::PendingCatalogInstall {
                route: self.route,
                generation: self.detail_generation,
                id,
                name,
            });
            return self.batch5_add_catalog_remote(services::ENZIM_REPOSITORY.origin.into());
        }
        self.start_operation(id, name, OpKind::Install)
    }

    pub(crate) fn batch4_update_requested(&mut self, id: String, name: String) -> Task<Message> {
        // The individual review now owns this decision, including Cancel.
        self.pending_update_reviews.retain(|(app, _)| app != &id);
        self.start_operation(id, name, OpKind::Update)
    }

    pub(crate) fn batch4_update_all_requested(&mut self) -> Task<Message> {
        // Snapshot the pending-update set before any operation starts,
        // so a concurrent load cannot change the set mid-loop.
        let pending: Vec<_> = self
            .updates_available()
            .iter()
            // Update only apps whose update this build can apply: user-reported ones, and system
            // updates of apps installed only system-wide. Other updates remain visible.
            .filter(|update| self.update_authorization(&update.app_id).is_allowed())
            .map(|update| {
                let id = &update.app_id;
                let name = self.app_display_name(id).unwrap_or_else(|| id.clone());
                (id.clone(), name)
            })
            .collect();
        // A queue entry whose start was refused (a modal was open, a busy
        // worker, another operation on that app) leaves the queue non-empty
        // with nothing in flight. Only an actual consent dialog or running
        // update means "already updating"; otherwise rebuild the queue.
        if self.install_consent.is_some()
            || self
                .operations
                .iter()
                .any(|op| op.kind == OpKind::Update && !op.finished)
        {
            return Task::none();
        }
        self.pending_update_reviews = pending.into();
        self.start_next_review()
    }

    pub(crate) fn start_next_review(&mut self) -> Task<Message> {
        if self.install_consent.is_some()
            || self
                .operations
                .iter()
                .any(|op| op.kind == OpKind::Update && !op.finished)
        {
            return Task::none();
        }
        if let Some((id, name)) = self.pending_update_reviews.pop_front() {
            let task = self.start_operation(id.clone(), name, OpKind::Update);
            if let Some(review) = self.install_consent.as_mut().filter(|r| r.app_id == id) {
                review.batch = true;
            }
            return task;
        }
        self.start_next_install_retry()
    }

    /// Each install is asked about, so it waits for the dialog before it, and
    /// its failure stays until its own turn comes.
    pub(crate) fn start_next_install_retry(&mut self) -> Task<Message> {
        while self.install_consent.is_none()
            && !self.a_modal_is_open()
            && self.operation_cancels.len() < crate::OPERATION_CONCURRENCY_LIMIT
            && let Some((id, attempt)) = self.pending_install_retries.pop_front()
        {
            let Some(at) = self
                .operations
                .iter()
                .position(|op| op.app_id == id && op.attempt == attempt && self.can_retry(op))
            else {
                continue;
            };
            let name = self.operations.remove(at).name;
            let task = self.start_operation(id, name, OpKind::Install);
            if self.install_consent.is_some() {
                return task;
            }
        }
        Task::none()
    }

    pub(crate) fn batch4_uninstall_confirm_requested(
        &mut self,
        id: String,
        name: String,
    ) -> Task<Message> {
        // The guard: a removal opens a dialog, it does not remove.
        // Only offer per-user data deletion when removing the last installed copy;
        // a surviving system copy still uses the user's app data directory.
        let scope = self.installed_scope(&id);
        if let Some(reason) = self.action_authorization(&id, OpKind::Uninstall).refusal() {
            return self.refuse_operation(&id, &name, OpKind::Uninstall, reason.reason.into());
        }
        let other_copy_remains = self.system_copy_survives_removal(&id);
        let checkbox = (!other_copy_remains).then(|| {
            enzui_core::confirm::ConfirmCheckbox::new(crate::i18n::label("Also delete app data"))
        });
        self.pending_uninstall_web_apps = if id == "dev.enzim.Browser" && !other_copy_remains {
            count_browser_web_apps()
        } else {
            0
        };
        self.pending_uninstall_ref = crate::removal::installed_ref(&self.installed, &id, &scope);
        self.pending_uninstall_scope = scope;
        self.pending_uninstall = Some((id.clone(), name));
        self.confirm_state = enzui_core::confirm::ConfirmState::new(checkbox);
        self.uninstall_check += 1;
        let serial = self.uninstall_check;
        self.uninstall_running = None;
        let program = self.flatpak_program.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    crate::cli_remove::is_flatpak_running(
                        &id,
                        &services::ProcessFlatpakExecutor::for_program(&program),
                    )
                })
                .await
                .unwrap_or_else(|_| Err("Could not check whether this app is running.".into()))
            },
            move |result| Message::UninstallChecked(serial, result),
        )
    }

    pub(crate) fn batch4_uninstall_confirm_event(
        &mut self,
        event: ConfirmDialogEvent,
    ) -> Task<Message> {
        match event {
            ConfirmDialogEvent::Resolved(cause) => {
                // `snapshot` captures the decision and final checkbox state atomically,
                // mapping only the explicit affirmative action to confirmation.
                let state = std::mem::replace(
                    &mut self.confirm_state,
                    enzui_core::confirm::ConfirmState::new(None),
                );
                let result = state.snapshot(cause);
                let pending = self.pending_uninstall.take();
                let confirmed_scope = std::mem::replace(
                    &mut self.pending_uninstall_scope,
                    services::InstallScope::Unknown,
                );
                self.pending_uninstall_web_apps = 0;
                match (result.is_confirmed(), pending) {
                    (true, Some((id, name))) => {
                        if self.pending_uninstall_ref.is_none()
                            || self.installed_scope(&id) != confirmed_scope
                            || self.pending_uninstall_ref
                                != crate::removal::installed_ref(
                                    &self.installed,
                                    &id,
                                    &confirmed_scope,
                                )
                            || self.uninstall_running.is_none()
                            || result.confirmed_and_checked()
                                && self.system_copy_survives_removal(&id)
                        {
                            return self.refuse_operation(
                                &id,
                                &name,
                                OpKind::Uninstall,
                                "The installation changed. Try again.".into(),
                            );
                        }
                        let delete = result.confirmed_and_checked()
                            && !self.system_copy_survives_removal(&id);
                        self.start_uninstall(id, name, delete, self.uninstall_running == Some(true))
                    }
                    _ => Task::none(),
                }
            }

            ConfirmDialogEvent::FocusNext | ConfirmDialogEvent::FocusPrevious => {
                // The confirm dialog is the only presentation, so it is
                // always topmost when open.
                match event.focus_operation::<Message>(true) {
                    Some(op) => iced::advanced::widget::operate(op),
                    None => Task::none(),
                }
            }
            ConfirmDialogEvent::CheckboxToggled(checked) => {
                self.confirm_state.toggle(checked);
                Task::none()
            }
        }
    }

    pub(crate) fn batch4_focus_next(&mut self) -> Task<Message> {
        // Modal hosts own Tab; a second outer traversal would move focus outside the scrim.
        if self.a_modal_is_open() {
            Task::none()
        } else {
            operate(traverse::<Message>(Traversal::Next))
        }
    }

    // Ctrl+F opens the search popup (or keeps it open) with the caret in
    // its field; on the Search page, the page's own field takes it.
    pub(crate) fn batch4_focus_search(&mut self) -> Task<Message> {
        if self.a_modal_is_open() {
            return Task::none();
        }
        if self.route == Route::Search {
            return operate(iced::advanced::widget::operation::focusable::focus(
                iced::advanced::widget::Id::new(crate::ui::search::INLINE_SEARCH_FIELD_ID),
            ));
        }
        self.open_search_popup()
    }

    pub(crate) fn search_field_text(&self) -> &str {
        self.search_debounce
            .as_ref()
            .map_or(&self.search_query, |(q, _)| q)
    }

    pub(crate) fn edit_search(&mut self, query: String, popup: bool) -> Task<Message> {
        self.search_revision = self.search_revision.wrapping_add(1);
        let revision = self.search_revision;
        // A small catalogue is cheaper to filter immediately. A route change
        // or clearing the field should also take effect on this event.
        if query.trim().is_empty()
            || self.catalog_index.len() < 256
            || (!popup && self.route != Route::Search)
        {
            self.search_debounce = None;
            if popup {
                self.search_query = query;
                return self.refresh_search_popup();
            }
            return self.batch2_search_input(query);
        }
        let (task, handle) = Task::future(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            Message::SearchSettled(revision)
        })
        .abortable();
        self.search_debounce = Some((query, handle.abort_on_drop()));
        task
    }

    pub(crate) fn commit_search_edit(&mut self, popup: bool) -> Task<Message> {
        let Some((query, _)) = self.search_debounce.take() else {
            return Task::none();
        };
        if popup {
            self.search_query = query;
            self.refresh_search_popup()
        } else {
            self.batch2_search_input(query)
        }
    }

    pub(crate) fn open_search_popup(&mut self) -> Task<Message> {
        self.search_popup_open = true;
        let icons = self.refresh_search_popup();
        let focus = operate(iced::advanced::widget::operation::focusable::focus(
            iced::advanced::widget::Id::new(crate::ui::search_popup::SEARCH_POPUP_FIELD_ID),
        ));
        Task::batch([icons, focus])
    }

    // The popup's best matches for the query, computed once per edit rather
    // than on every frame; any of them still without an icon has it fetched.
    pub(crate) fn refresh_search_popup(&mut self) -> Task<Message> {
        let (rows, total) = crate::model::indexed_search(
            self.catalog_candidates().into_iter(),
            &self.search_query,
            self.filters,
            &self.support_index,
            &self.installed_ids(),
            &self.update_ids(),
            Some((
                &self.catalog_index,
                crate::ui::search_popup::SEARCH_POPUP_RESULTS,
            )),
        );
        self.search_popup_total = total;
        self.search_popup_results = rows;
        self.row_icons = self.missing_icons(self.search_popup_results.iter());
        self.pump_icons()
    }

    fn missing_icons<'a>(
        &self,
        entries: impl Iterator<Item = &'a AppEntry>,
    ) -> std::collections::VecDeque<String> {
        entries
            .filter(|entry| entry.icon_image.is_none() && !entry.icon_url.is_empty())
            .filter(|entry| !self.active_icons.contains(&entry.id))
            .map(|entry| entry.id.clone())
            .collect()
    }

    // A self-realising list scrolled: record the offset its next build
    // realises rows at, and fetch icons for the rows now in view.
    pub(crate) fn list_scrolled(
        &mut self,
        geometry: &enzui_widgets::scroll_view::ScrollGeometryCell,
        offset: f32,
    ) -> Task<Message> {
        // A scroll report can arrive before the widget publishes its offset.
        if let Some(mut measured) = geometry.get()
            && measured.translation.y != offset
        {
            measured.translation.y = offset;
            geometry.set(measured);
        }
        self.fetch_visible_row_icons(geometry)
    }

    // Icons for the rows of the current list that a viewport at the
    // geometry's offset shows, with a screen of margin below.
    pub(crate) fn fetch_visible_row_icons(
        &mut self,
        geometry: &enzui_widgets::scroll_view::ScrollGeometryCell,
    ) -> Task<Message> {
        // Rows read mid-update must reflect this message's changes.
        self.sync_projection();
        let (offset, height) = geometry.get().map_or((0.0, 1000.0), |g| {
            (g.translation.y, g.bounds.height.max(1.0))
        });
        let pitch = crate::ui::chrome::row_pitch().max(1.0);
        let first = (offset / pitch).floor().max(0.0) as usize;
        let count = ((2.0 * height) / pitch).ceil() as usize + 1;
        self.row_icons = self.missing_icons(self.rows().iter().skip(first).take(count));
        self.pump_icons()
    }

    // Every result for the query, on the Search page with its filters; the
    // query joins the recent searches as Enter in a search field does.
    pub(crate) fn search_popup_show_all(&mut self) -> Task<Message> {
        self.search_popup_open = false;
        if self.search_query.trim().is_empty() {
            return Task::none();
        }
        let saved = self.batch2_search_submitted();
        if self.route != Route::Search {
            self.previous_route = self.route;
            self.route = Route::Search;
        }
        let to_top = Self::scroll_geometry_to_top(&self.search_scroll, SEARCH_LIST_ID);
        let geometry = self.search_scroll.clone();
        let icons = self.fetch_visible_row_icons(&geometry);
        Task::batch([saved, to_top, icons])
    }

    pub(crate) fn batch4_focus_previous(&mut self) -> Task<Message> {
        if self.a_modal_is_open() {
            Task::none()
        } else {
            operate(traverse::<Message>(Traversal::Previous))
        }
    }

    pub(crate) fn batch4_operation_event(&mut self, event: flatpak::OpEvent) -> Task<Message> {
        self.apply_operation_event(event)
    }

    pub(crate) fn batch4_operation_poll(&mut self) -> Task<Message> {
        self.poll_operation_completions()
    }

    pub(crate) fn batch4_cancel_operation_requested(
        &mut self,
        id: model::OperationId,
    ) -> Task<Message> {
        if !self.cancel_is_actionable(&id) {
            return Task::none();
        }
        // Signal first, then record. The token is what stops the
        // child; the row state is only what the page says about it.
        if let Some(cancellation) = self.operation_cancels.get(&id) {
            cancellation.cancel();
        }
        if let Some(op) = self
            .operations
            .iter_mut()
            .find(|op| op.is_in_flight() && op.app_id == id.app_id && op.attempt == id.attempt)
        {
            // NOT terminal. The group has been signalled, not reaped:
            // the worker still has to wait out `TERM_GRACE`, escalate
            // to KILL, reap the leader and join both readers. The row
            // says "Cancelling…" until `OpEvent::Finished` arrives,
            // because claiming success while a child survives is the
            // one thing this issue forbids outright.
            op.cancel = model::CancelState::Cancelling;
            op.message = CANCELLING_MESSAGE.to_owned();
        }
        // The Activity row loses its Cancel control for the same
        // reason the button goes disabled: it is no longer actionable,
        // and it must not vanish.
        if let Some(key) = self.active_activity_keys.get(&id).copied()
            && let Some(mut row) = self.activity_center.get(key).cloned()
        {
            row.controls.clear();
            row.detail = Some(CANCELLING_MESSAGE.to_owned());
            let now = self.activity_now_ms();
            let _ = self.activity_center.publish(row, now);
            self.sync_activity_schedule();
        }
        Task::none()
    }

    pub(crate) fn batch4_activity_prune(&mut self, deadline: u64) -> Task<Message> {
        self.activity_schedule.fired();
        let _ = self.activity_center.prune(deadline);
        self.sync_activity_schedule();
        Task::none()
    }

    pub(crate) fn batch4_clear_finished_tasks(&mut self) -> Task<Message> {
        self.operations.retain(|o| !o.finished);
        let terminal: Vec<_> = self
            .activity_center
            .iter()
            .filter(|row| row.phase.is_terminal())
            .map(|row| row.key)
            .collect();
        for key in terminal {
            let _ = self.activity_center.dismiss(key);
        }
        self.sync_activity_schedule();
        Task::none()
    }

    pub(crate) fn batch4_clear_recently_uninstalled(&mut self) -> Task<Message> {
        self.recently_uninstalled.clear();
        Task::none()
    }

    pub(crate) fn batch4_add_remote_opened(&mut self) -> Task<Message> {
        self.open_add_remote()
    }

    pub(crate) fn batch4_add_remote_name_changed(&mut self, name: String) -> Task<Message> {
        self.edit_add_remote_draft(|form| form.name = name);
        Task::none()
    }

    pub(crate) fn batch4_add_remote_url_changed(&mut self, url: String) -> Task<Message> {
        self.edit_add_remote_draft(|form| form.url = url);
        Task::none()
    }

    pub(crate) fn batch4_add_remote_submit(&mut self) -> Task<Message> {
        let Some(form) = self.add_remote_form.as_ref() else {
            return Task::none();
        };
        let name = form.name.trim().to_owned();
        let url = form.url.trim().to_owned();
        // Validate BEFORE shelling out. A bad URL is never handed to
        // `flatpak remote-add`; the error is shown inline instead.
        match model::validate_remote(&name, &url) {
            Ok(()) => {
                // Read current remote configuration before mutation; keep the draft until conflicts and failures settle.
                if let Some(form) = self.add_remote_form.as_mut() {
                    form.error = None;
                    form.conflict = None;
                    form.busy = true;
                }
                let generation = self.add_remote_generation;
                let task = self.read_owner.submit(generation, move |_ctx| {
                    services::plan_remote_add_request(&name, &url)
                });
                read_pool_task(
                    task,
                    move |result| Message::RemoteAddPlanned(generation, result),
                    move |_error| {
                        Message::RemoteAddPlanned(
                            generation,
                            Err(READ_POOL_REMOTE_REFUSAL.to_owned()),
                        )
                    },
                )
            }
            Err(err) => {
                if let Some(form) = self.add_remote_form.as_mut() {
                    form.error = Some(err.message().to_owned());
                }
                Task::none()
            }
        }
    }

    pub(crate) fn batch4_add_remote_cancelled(&mut self) -> Task<Message> {
        self.dismiss_add_remote(enzui_core::modal::DismissCause::CancelAction)
    }
}

fn count_browser_web_apps() -> usize {
    let Some(dir) = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })
        .map(|d| d.join("xdg-desktop-portal/applications"))
    else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("dev.enzim.Browser.WebApp.w"))
                .and_then(|rest| rest.strip_suffix(".desktop"))
                .is_some_and(|hex| {
                    hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                })
        })
        .count()
}
