//! Phone-only views: the bottom bar of sections.

use iced::Element;

use crate::{Message, Route, Store};

/// Phone: Discover / Categories / Library in a bottom bar (an app's page keeps it, like the
/// App Store and Play Store)
pub(crate) fn with_nav_bar<'a>(
    store: &'a Store,
    route: Route,
    shell: Element<'a, Message>,
) -> Element<'a, Message> {
    use enzui_widgets::phone::{NavItem, enz_nav_pages};
    let current = match route {
        Route::Detail | Route::Search => store.previous_route,
        r => r,
    };
    let items = crate::ui::topbar::NAV_ROUTES
        .iter()
        .map(|r| NavItem::new(r.icon(), r.title(), *r == current, Message::Navigate(*r)))
        .collect();
    // the sections swipe sideways too (the featured carousel keeps its own swipe)
    // the sections swipe sideways too (the featured carousel keeps its own swipe); the bar is
    // solid or floating as Settings says
    enz_nav_pages(shell, items)
}
