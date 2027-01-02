//! Library rows: installed rows, operation rows, errors, and
//! repository rows.

use super::RowDensity;
use crate::model::OperationState;
use crate::services::{AppEntry, RemoteInfo};
use crate::ui::chrome::{self, ChipTone};
use crate::{Message, Store};
use enzui_theme::spacing::SpaceToken;
use enzui_widgets::button::{ButtonKind, ButtonSize, enz_button};
use enzui_widgets::toolbar_icon::enz_toolbar_icon;
use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Length, Padding};

pub(super) const ROW_PROGRESS_PILL_WIDTH: f32 = 116.0;

/// Resolve Update from its reporting installation independently of the installed copy used by Remove; no reported update yields no control.
pub(crate) fn installed_row<'a>(
    entry: &AppEntry,
    density: RowDensity,
    update: Option<crate::services::Authorization>,
    operation: Option<&OperationState>,
    checking: bool,
) -> Element<'a, Message> {
    let running = operation.filter(|op| !op.finished);
    // An update that no longer waits has no failure to explain.
    let failure = operation
        .filter(|_| !checking)
        .filter(|op| op.kind != crate::model::OpKind::Update || entry.update_available)
        .and_then(|op| op.error.clone());
    // Whether this row offers its own Update control. When it does, the
    // control (under the "Available updates" heading) already says so, and
    // the "Update available" chip only crowded the metadata strip until it
    // elided; it stays for an update this build cannot apply.
    let update_offered =
        entry.update_available && update.is_some_and(crate::services::Authorization::is_allowed);
    // Shared subtitle fallback prevents an empty band when every metadata chip is absent.
    let subtitle = chrome::AppRowSubtitle::<Message>::new(entry.id.clone())
        .app_badges(entry)
        .push_chip_if(
            (!entry.from_enzimos || density.shows_origin()) && !entry.version.is_empty(),
            || chrome::icon_chip("tag", entry.version.clone(), ChipTone::Muted),
        )
        .push_chip_if(
            (!entry.from_enzimos || density.shows_origin()) && !entry.size.is_empty(),
            || chrome::icon_chip("hard-drive", entry.size.clone(), ChipTone::Muted),
        )
        .push_chip_if(
            !entry.from_enzimos && density.shows_origin() && !entry.origin.is_empty(),
            || chrome::icon_chip("server", entry.origin.clone(), ChipTone::Muted),
        )
        .push_chip_if(
            entry.update_available && !update_offered && density.shows_update_chip(),
            || {
                chrome::icon_chip(
                    "arrow-down-to-line",
                    crate::i18n::label("Update available"),
                    ChipTone::Accent,
                )
            },
        );

    let subtitle = failure.map_or_else(|| subtitle.build(), failure_line);

    let id_for_update = entry.id.clone();
    let name_for_update = entry.name.clone();
    let id_for_remove = entry.id.clone();
    let name_for_remove = entry.name.clone();
    let detail_message = Message::open_app_detail(entry);
    let row_detail_message = detail_message.clone();

    // Offered controls and reducer mutations must use the same authoritative installation decision.
    let mutation = if entry.also_installed_in.contains(&entry.install_scope) {
        crate::services::Authorization::Refused(crate::removal::MULTIPLE)
    } else {
        entry.install_scope.mutation()
    };

    let mut actions = row![]
        .spacing(SpaceToken::Space3.px())
        .align_y(Alignment::Center);

    actions = actions.push(
        enz_toolbar_icon("info", detail_message)
            .aria_label(crate::i18n::format(
                crate::i18n::localizer(),
                "Details for {}",
                &[("arg0", &(entry.name))],
            ))
            .tooltip(crate::i18n::label("Details")),
    );
    if checking {
        actions = actions.push(super::update_progress(&entry.name));
    } else if let Some(op) = running {
        let progress = if op.cancel.cancel_is_actionable() || !op.cancel.offers_cancel() {
            chrome::progress_pill(
                op.kind.verb(),
                &op.name,
                op.completion(),
                Length::Fixed(ROW_PROGRESS_PILL_WIDTH),
                ButtonSize::Sm.tokens().height,
            )
        } else {
            // Reaping: the cancelled attempt's message replaces the meter.
            chrome::muted_line(op.message.clone())
        };
        actions = actions.push(progress);
        if let Some(cancel) = chrome::cancel_icon(op) {
            actions = actions.push(cancel);
        }
    }
    if checking || running.is_some() {
        return chrome::app_row(
            entry.icon_image.as_ref(),
            &entry.name,
            subtitle,
            actions.into(),
            row_detail_message,
            None,
        );
    }
    // The "Update available" subtitle chip above is published for every scope
    // — a pending system update must not be invisible just because this build
    // cannot apply it — but the button that would apply it is only offered
    // where it can succeed.
    if update_offered {
        actions = actions.push(if !density.shows_action_labels() {
            enz_toolbar_icon(
                "arrow-down-to-line",
                Message::UpdateRequested(id_for_update, name_for_update),
            )
            .aria_label(crate::i18n::format(
                crate::i18n::localizer(),
                "Update {}",
                &[("arg0", &(entry.name))],
            ))
            .tooltip(crate::i18n::label("Update"))
            .into()
        } else {
            Element::from(
                enz_button(
                    crate::i18n::label("Update"),
                    Message::UpdateRequested(id_for_update, name_for_update),
                )
                .kind(ButtonKind::Accent)
                .size(ButtonSize::Sm)
                // The accessible name must not change with the window width.
                // The narrow rung above already says "Update <app>", because a
                // glyph-only button has to; this rung published the bare
                // visible text "Update" instead, so the same control answered
                // to two different names depending on how wide the window
                // happened to be — and in a list of installed apps, "Update"
                // alone does not say which app. The visible copy stays
                // "Update": the label is short because the row is tight, and
                // the row's own name supplies the context a sighted user has.
                .aria_label(crate::i18n::format(
                    crate::i18n::localizer(),
                    "Update {}",
                    &[("arg0", &(entry.name))],
                )),
            )
        });
    } else if entry.update_available
        && let Some(refusal) = update.and_then(crate::services::Authorization::refusal)
    {
        // The update is real and stays visible — hiding it would be the
        // original "the system scope was never read" defect again — but this
        // build cannot apply it. The row says which, in the update's own
        // vocabulary; the Remove disclosure below is a separate answer to a
        // separate question and may differ.
        actions = actions.push(refusal_chip(refusal));
    }
    match mutation.refusal() {
        None => {
            // Disclose any surviving installation before allowing removal of just this copy.
            if entry.system_copy_remains() {
                actions = actions.push(notice_chip(crate::services::SYSTEM_COPY_REMAINS));
            }
            // Remove is a *confirm*, never a direct uninstall — the
            // destructive-op guard from round one's plan.md, kept.
            actions = actions.push(
                enz_toolbar_icon(
                    "trash-2",
                    Message::UninstallConfirmRequested(id_for_remove, name_for_remove),
                )
                .aria_label(crate::i18n::format(
                    crate::i18n::localizer(),
                    "Remove {}",
                    &[("arg0", &(entry.name))],
                ))
                .tooltip(""),
            );
        }
        Some(refusal) => actions = actions.push(refusal_chip(refusal)),
    }

    chrome::app_row(
        entry.icon_image.as_ref(),
        &entry.name,
        subtitle,
        actions.into(),
        row_detail_message,
        None,
    )
}

/// Why the app's last operation failed, in place of its metadata.
fn failure_line<'a>(reason: String) -> Element<'a, Message> {
    let reason = crate::i18n::text(&reason);
    row![
        enzui_widgets::icon::enz_icon("circle-alert")
            .size(12.0)
            .tint_resolved(|theme| crate::theme::palette(theme).tone_error_fg),
        chrome::muted_line(reason),
    ]
    .spacing(SpaceToken::Xs.px())
    .align_y(Alignment::Center)
    .into()
}

// The same [`chrome::app_row`] and [`chrome::operation_slot`] the installed
// rows and the other routes use, so one list is not rendered by two grammars.
// A failed install shows its reason and can be retried from its row.
pub(super) fn operation_row<'a>(
    op: &OperationState,
    icon: Option<&crate::bounded_image::RenderImage>,
) -> Element<'a, Message> {
    // A live operation reports in the subtitle so the name keeps the row's
    // flexible width; the trailing slot holds only Cancel. A settled one keeps
    // its past-tense chip.
    let (subtitle, trailing): (Element<'a, Message>, Element<'a, Message>) =
        if let Some(reason) = &op.error {
            let retry = (op.kind == crate::model::OpKind::Install).then(|| {
                enz_button(
                    crate::i18n::label("Retry"),
                    Message::InstallRequested(op.app_id.clone(), op.name.clone()),
                )
                .kind(ButtonKind::Accent)
                .size(ButtonSize::Sm)
            });
            (failure_line(reason.clone()), row![].push(retry).into())
        } else if op.finished {
            (
                chrome::muted_line(op.app_id.clone()),
                chrome::operation_slot(op, Length::Shrink, true),
            )
        } else {
            // The same pill and Cancel an installed app's row shows.
            let progress = if op.cancel.cancel_is_actionable() || !op.cancel.offers_cancel() {
                chrome::progress_pill(
                    op.kind.verb(),
                    &op.name,
                    op.completion(),
                    Length::Fixed(ROW_PROGRESS_PILL_WIDTH),
                    ButtonSize::Sm.tokens().height,
                )
            } else {
                // Reaping: the cancelled attempt's message replaces the meter.
                chrome::muted_line(op.message.clone())
            };
            let mut trailing = row![progress]
                .spacing(SpaceToken::Space3.px())
                .align_y(Alignment::Center);
            if let Some(cancel) = chrome::cancel_icon(op) {
                trailing = trailing.push(cancel);
            }
            (chrome::muted_line(op.app_id.clone()), trailing.into())
        };

    chrome::app_row(
        icon,
        &op.name,
        subtitle,
        trailing,
        Message::OpenAppDetail(op.app_id.clone()),
        None,
    )
}

/// Report installed-read failure only after loading settles and without replacing a populated list with a stale error.
pub(super) fn read_failure(store: &Store) -> Option<String> {
    if store.loading_installed || !store.installed.is_empty() {
        return None;
    }
    store.last_error.clone()
}

/// The title of the installed-read-failed page. Not "no apps": a failure the
/// user can act on. Mirrors [`crate::ui::discover::catalog_error_title`].
pub(super) fn installed_error_title() -> &'static str {
    crate::i18n::label("Couldn’t read your installed apps")
}

/// The body of the installed-read-failed page, carrying the underlying failure
/// so the user is not told to retry a missing-`flatpak` error forever.
/// Mirrors [`crate::ui::discover::catalog_error_description`].
pub(super) fn installed_error_description(error: &str) -> String {
    installed_error_description_in(crate::i18n::localizer(), error)
}

pub(crate) fn installed_error_description_in(
    localizer: &enzui_core::localization::Localizer,
    error: &str,
) -> String {
    let error = error.to_owned();
    crate::i18n::format(localizer, INSTALLED_ERROR_BODY, &[("error", &error)])
}

const INSTALLED_ERROR_BODY: &str = "flatpak could not be asked what is installed, so this list is not empty — it is unknown. Check that flatpak is installed and try again. ({error})";

/// Describe failed repository reads separately from a successfully empty configuration.
pub(crate) fn repositories_error_title() -> &'static str {
    crate::i18n::label("Couldn’t read your repositories")
}

/// The body of the repositories-read-failed page, carrying flatpak's own
/// diagnostic so Retry is not offered forever against an unfixable cause.
/// Mirrors [`installed_error_description`].
pub(crate) fn repositories_error_description(error: &str) -> String {
    repositories_error_description_in(crate::i18n::localizer(), error)
}

pub(crate) fn repositories_error_description_in(
    localizer: &enzui_core::localization::Localizer,
    error: &str,
) -> String {
    let error = error.to_owned();
    crate::i18n::format(localizer, REPOSITORIES_ERROR_BODY, &[("error", &error)])
}

const REPOSITORIES_ERROR_BODY: &str = "flatpak could not be asked which repositories are configured, so this list is not empty — it is unknown. Until it is known, apps cannot be installed, because Store cannot tell which repository would supply them. ({error})";

// A remote's display title, falling back to its name.
pub(crate) fn remote_title(remote: &RemoteInfo) -> String {
    if remote.title.is_empty() {
        remote.name.clone()
    } else {
        remote.title.clone()
    }
}

// Show installation scope so same-named repositories remain distinguishable.
pub(crate) fn remote_scope(remote: &RemoteInfo) -> Option<&'static str> {
    use crate::services::InstallScope;
    match InstallScope::from_remote_options(&remote.options) {
        InstallScope::User => Some(crate::i18n::label("User")),
        InstallScope::System => Some(crate::i18n::label("System")),
        // A remotes `options` cell never names an installation, so `Named` is
        // unreachable here; both non-answers keep the caller's "Unknown scope".
        InstallScope::Named(_) | InstallScope::Unknown => None,
    }
}

// Repository and app controls share the same mutation-authority decision.
pub(crate) fn remote_is_removable(remote: &RemoteInfo) -> bool {
    !crate::services::InstallScope::from_remote_options(&remote.options).is_system_managed()
}

// Keep refusal labels at every density: they provide the disclosure’s accessible name.
pub(crate) fn refusal_chip<'a>(refusal: crate::services::Refusal) -> Element<'a, Message> {
    chrome::icon_chip("lock", refusal.label, ChipTone::Muted)
}

// Keep partial-removal warnings named at every density; another installation may remain.
pub(crate) fn notice_chip<'a>(notice: crate::services::Notice) -> Element<'a, Message> {
    chrome::icon_chip("triangle-alert", notice.label, ChipTone::Warning)
}

pub(crate) const UPDATE_RETRY_LABEL: &str = "Retry update check";

pub(crate) const UPDATE_UNKNOWN_HEADING: &str = "Update check failed";

pub(crate) const UPDATE_PARTIAL_HEADING: &str = "Update check incomplete";

/// Disclose unknown update scopes, bounded failure reasons and partial-result limits, offering only actionable retries.
pub(crate) fn update_check_notice<'a>(store: &Store) -> Option<Element<'a, Message>> {
    let unknown = store.update_discovery.unknown_scopes();
    if unknown.is_empty() {
        return None;
    }
    let partial = store.updates_available().len();
    let heading = if partial == 0 {
        crate::i18n::label(UPDATE_UNKNOWN_HEADING)
    } else {
        UPDATE_PARTIAL_HEADING
    };
    // The chip primitive directly, not `notice_chip`: a `services::Notice`
    // pairs a chip label with the sentence a confirm dialog shows before an
    // action, and this band qualifies no action and precedes no dialog.
    // Borrowing the type with an empty `reason` would make it mean two things.
    let mut lines = column![
        row![
            chrome::icon_chip("triangle-alert", heading, ChipTone::Warning),
            Space::new().width(Length::Fill),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(SpaceToken::Xxs.px());

    for report in &unknown {
        let scope = report.scope.label();
        let reason = report
            .failure()
            .map(crate::services::UpdateScanFailure::disclosure)
            .unwrap_or_default();
        lines = lines.push(chrome::muted_caption(format!("{scope}: {reason}")));
    }
    if partial > 0 {
        // Stated explicitly rather than implied by the heading: a user
        // scanning the list needs to know the number they can see is a floor.
        lines = lines.push(chrome::muted_caption(format!(
            "{partial} pending update{} found in the installations that \
             answered; there may be more.",
            if partial == 1 { "" } else { "s" }
        )));
    } else {
        lines = lines.push(chrome::muted_caption(
            "No pending updates could be determined. This is not the same as \
             being up to date.",
        ));
    }
    if store.update_discovery.offers_retry() {
        let in_flight = store.update_check_in_flight();
        lines = lines.push(
            enz_button(
                if in_flight {
                    crate::i18n::label("Checking for updates…")
                } else {
                    crate::i18n::label(UPDATE_RETRY_LABEL)
                },
                Message::UpdateCheckRetryRequested,
            )
            .kind(ButtonKind::Quiet)
            .size(ButtonSize::Sm)
            .icon("refresh-cw")
            // App-specific: this page also has a Refresh in the titlebar and a
            // per-row Update, so a bare "Retry" would not say what it retries.
            .aria_label(crate::i18n::label(UPDATE_RETRY_LABEL))
            // A retry already running must not be startable again; the label
            // changes too, so the state is visible and not only announced.
            .enabled(!in_flight),
        );
    }
    Some(
        container(lines)
            .padding(
                Padding::new(0.0)
                    .left(SpaceToken::Xs.px())
                    .top(SpaceToken::Xs.px())
                    .bottom(SpaceToken::Xs.px()),
            )
            .width(Length::Fill)
            .into(),
    )
}
