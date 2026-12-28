//! Rating labels and dialog constants.

/// Reflect whether the ratings breakdown is visible while retaining its summary.
pub(crate) fn ratings_breakdown_toggle_label(open: bool) -> &'static str {
    if open {
        crate::i18n::label("Hide rating breakdown")
    } else {
        crate::i18n::label("Show rating breakdown")
    }
}

/// An unavailable detail context is loading, not a confirmed empty screenshot list.
pub(crate) fn loading_screenshots_copy() -> &'static str {
    crate::i18n::label("Loading screenshots\u{2026}")
}

pub(crate) fn whats_new_heading() -> &'static str {
    crate::i18n::label("What\u{2019}s New")
}

/// The ODRS attribution line rendered below the ratings histogram.
pub(crate) fn ratings_attribution() -> &'static str {
    crate::i18n::label("Ratings from Open Desktop Ratings Service (ODRS).")
}

/// The "Update all" button label in the Library view.
pub(crate) fn update_all_label() -> &'static str {
    crate::i18n::label("Update all")
}

/// The dimensionless maximum dialog-height fraction; multiply by window height rather than treating it as pixels.
pub(crate) const DIALOG_HEIGHT_FRACTION: f32 = 0.8;
