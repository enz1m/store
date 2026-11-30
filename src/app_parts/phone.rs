//! Phone-only update code: the system Back.

use super::*;

use iced::Task;

// Phone Back (the system back gesture, delivered as Alt+Left) on every route, even when an open
// dialog or a field took the key: PhoneBack closes the top thing first
pub(crate) fn classify_phone_back(event: &iced::Event) -> Option<Message> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. })
            if enzui_widgets::phone::is_phone()
                && enzui_widgets::phone::is_back_key(key, *modifiers) =>
        {
            Some(Message::PhoneBack)
        }
        _ => None,
    }
}

impl Store {
    /// Phone: the system back gesture (`Message::PhoneBack`)
    pub(crate) fn phone_back(&mut self) -> Task<Message> {
        // an open dialog closes first (topmost first), like Escape / its Cancel
        use enzui_core::modal::DismissCause;
        if self.titlebar_overflow_open {
            self.titlebar_overflow_open = false;
            return Task::none();
        }
        if self.search_popup_open {
            return self.update(Message::SearchPopupDismissed);
        }
        if self.library_sort_menu_open {
            return self.update(Message::LibrarySortMenu(false));
        }
        if self.install_consent.is_some() {
            return self.update(Message::InstallConsentCancel);
        }
        if self.pending_uninstall.is_some() {
            return self.update(Message::UninstallConfirmEvent(
                enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(DismissCause::Escape),
            ));
        }
        if self.screenshot_viewer.is_some() {
            return self.update(Message::ScreenshotViewerEvent(
                enzui_widgets::full_screen_overlay::FullScreenOverlayEvent::Dismissed(
                    DismissCause::Escape,
                ),
            ));
        }
        if self.pending_remote_removal.is_some() {
            return self.update(Message::RemoveRemoteConfirmEvent(
                enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(
                    enzui_core::modal::DismissCause::Escape,
                ),
            ));
        }
        if self.add_remote_form.is_some() {
            return self.update(Message::AddRemoteCancelled);
        }
        if self.repositories_focus.is_some() {
            return self.update(Message::CloseRepositoriesDialog);
        }
        if self.sandbox_dialog_open {
            return self.update(Message::CloseSandboxDialog);
        }
        if self.permissions_dialog_open {
            return self.update(Message::ClosePermissionsDialog);
        }
        if self.release_history_open {
            return self.update(Message::CloseReleaseHistory);
        }
        if self.ratings_breakdown_open {
            return self.update(Message::ToggleRatingsBreakdown);
        }
        if self.library_activity_open && self.route == Route::Library {
            return self.update(Message::LibraryActivityToggled);
        }
        // a sub-page (details, a category, search, an expanded collection) goes back; a
        // section goes to Discover; at Discover the system leaves the app
        if self.expanded_collection.is_some()
            || self.browse_category.is_some()
            || matches!(self.route, Route::Detail | Route::Search)
        {
            self.batch1_back()
        } else if self.route != Route::Discover {
            self.update(Message::Navigate(Route::Discover))
        } else {
            Task::none()
        }
    }
}
