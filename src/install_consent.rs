//! Resolved-install permission consent with owned work and modal focus.
use crate::{Message, Store, flatpak, model::OpKind, services};
use enzui_core::modal::DismissCause;
use enzui_widgets::modal_host::{ModalFocusLifecycle, ModalHostEvent};
use iced::{Element, Length, Task};
use serde_json::{Value, json};

const SCOPE: &str = "store-install-consent";

/// One declared permission in a review, described and optionally blockable.
#[derive(Clone, Debug)]
pub(crate) struct Restriction {
    pub icon: &'static str,
    pub title: String,
    pub detail: String,
    /// Access that reaches beyond the app's own files and windows.
    pub broad: bool,
    /// An update requests this access and the installed version did not.
    pub added: bool,
    pub category: String,
    pub value: String,
    /// A user override can remove this access.
    pub blockable: bool,
    pub blocked: bool,
}

pub(crate) fn review_link(uri: &str) -> Option<String> {
    let id = uri.strip_prefix("enzim-store:review/")?;
    crate::flatpak_args::validate_app_id(id).ok()?;
    Some(id.to_owned())
}

impl Store {
    pub(crate) fn open_waiting_review(&mut self) -> Task<Message> {
        if !self.installed_known
            || !matches!(self.remotes_load, services::RemoteLoad::Loaded)
            || self.install_consent.is_some()
            || !self.pending_update_reviews.is_empty()
        {
            return Task::none();
        }
        let Some(id) = self.review_link.take().filter(|id| self.is_installed(id)) else {
            return Task::none();
        };
        let name = self.app_display_name(&id).unwrap_or_else(|| id.clone());
        let detail = self.batch1_open_app_detail(id.clone());
        let review = self.start_operation(id, name, OpKind::Update);
        if let Some(consent) = self.install_consent.as_mut() {
            consent.from_notice = true;
        }
        Task::batch([detail, review])
    }
}

pub(crate) struct Consent {
    pub(crate) batch: bool,
    from_notice: bool,
    pub generation: u64,
    pub kind: OpKind,
    pub app_id: String,
    pub name: String,
    pub remote: String,
    /// URL a removal record bound this review to; the resolved plan must agree.
    pub source_url: Option<String>,
    /// Branch and arch a removal record names; the review and the install use both.
    pub target: services::install_review::RefTarget,
    pub cancellation: services::OperationCancellation,
    pub focus: ModalFocusLifecycle,
    pub plan: Option<Value>,
    pub error: Option<String>,
    pub restrictions: Vec<Restriction>,
    pub details: bool,
    pub sources: bool,
    /// Updating an app that is installed only system-wide.
    pub system: bool,
    /// No permission service: the review reads repository metadata and the
    /// restrictions become a user override written by Store.
    pub direct: bool,
}

impl Store {
    #[cfg(test)]
    pub(crate) fn start_install_consent(&mut self, app_id: String, name: String) -> Task<Message> {
        self.start_transaction_consent(app_id, name, OpKind::Install)
    }

    pub(crate) fn start_transaction_consent(
        &mut self,
        app_id: String,
        name: String,
        kind: OpKind,
    ) -> Task<Message> {
        if self.install_consent.is_some() || self.a_modal_is_open() {
            return Task::none();
        }
        // An update of an app installed only system-wide (preinstalled Zen) goes to the
        // system installation and its system remote.
        let system = kind == OpKind::Update
            && self.installed_scope(&app_id) == services::InstallScope::System;
        let wanted = if system {
            services::InstallScope::System
        } else {
            services::InstallScope::User
        };
        let origin = self
            .installed
            .iter()
            .find(|entry| entry.id == app_id && entry.install_scope == wanted)
            .map(|entry| entry.origin.clone())
            .or_else(|| self.app_entry(&app_id).map(|entry| entry.origin));
        // Same lookup order as install_authorization: a removal record speaks only for apps nothing else names.
        let removed = if origin.is_none() {
            self.removed_origin(&app_id).cloned()
        } else {
            None
        };
        let remote = if kind == OpKind::Update {
            let origin = origin.unwrap_or_default();
            self.remotes
                .iter()
                .find(|remote| {
                    services::InstallScope::from_remote_options(&remote.options) == wanted
                        && remote.name == origin
                })
                .map(|remote| remote.name.clone())
        } else {
            self.install_remote(&app_id)
                .map(|remote| remote.name.clone())
        };
        let Some(remote) = remote else {
            let which = if system { "system" } else { "user" };
            return self.refuse_operation(
                &app_id,
                &name,
                kind,
                crate::i18n::format(
                    crate::i18n::localizer(),
                    "No eligible {which} repository is available",
                    &[("which", &(which))],
                ),
            );
        };
        let target = removed
            .as_ref()
            .map(|removed| {
                services::install_review::RefTarget::recorded(&removed.branch, &removed.arch)
            })
            .unwrap_or_default();
        // Without the permission service (any desktop but enzimOS) Store reads
        // the repository metadata itself and installs through Flatpak.
        let direct = !self.permission_service;
        let gpg_verify = self
            .remotes
            .iter()
            .find(|candidate| {
                candidate.name == remote
                    && services::InstallScope::from_remote_options(&candidate.options) == wanted
            })
            .is_none_or(|candidate| {
                !candidate
                    .options
                    .split(',')
                    .any(|option| option.trim() == "no-gpg-verify")
            });
        let Some(generation) = self.install_review_generation.checked_add(1) else {
            return Task::none();
        };
        self.install_review_generation = generation;
        let cancellation = services::OperationCancellation::default();
        let (focus, open) = ModalFocusLifecycle::open::<Message>(
            SCOPE,
            (self.route == crate::Route::Detail).then(|| {
                iced::advanced::widget::Id::from(format!(
                    "store-detail-{}:{app_id}",
                    if kind == OpKind::Update {
                        "update"
                    } else {
                        "install"
                    }
                ))
            }),
        );
        self.install_consent = Some(Consent {
            batch: false,
            from_notice: false,
            generation,
            kind,
            app_id: app_id.clone(),
            name,
            remote: remote.clone(),
            source_url: removed.map(|removed| removed.url),
            target: target.clone(),
            cancellation: cancellation.clone(),
            focus,
            plan: None,
            error: None,
            restrictions: Vec::new(),
            details: false,
            sources: false,
            system,
            direct,
        });
        let read = flatpak::owned_read_task(
            self.detail_owner.dispatcher(),
            generation,
            cancellation,
            move |token| {
                if direct {
                    services::direct_review::prepare(
                        &services::direct_review::DirectReviewRequest {
                            app_id: &app_id,
                            remote: &remote,
                            update: kind == OpKind::Update,
                            system,
                            gpg_verify,
                        },
                        &token,
                    )
                } else {
                    services::install_review::prepare(
                        &app_id,
                        &remote,
                        &target,
                        kind == OpKind::Update,
                        system,
                        &token,
                    )
                }
            },
            move |result| Message::InstallReviewLoaded(generation, result),
            move |terminal| {
                Message::InstallReviewLoaded(
                    generation,
                    Err(crate::i18n::format(
                        crate::i18n::localizer(),
                        "Permission review unavailable: {}",
                        &[("arg0", &(terminal.message()))],
                    )),
                )
            },
        );
        Task::batch([iced::advanced::widget::operate(open), read])
    }

    pub(crate) fn install_review_loaded(
        &mut self,
        generation: u64,
        result: Result<Value, String>,
    ) -> Task<Message> {
        let Some(consent) = self
            .install_consent
            .as_mut()
            .filter(|state| state.generation == generation)
        else {
            return Task::none();
        };
        match result {
            Ok(plan) => {
                let valid = if consent.direct {
                    services::direct_review::validate_plan(&plan, &consent.app_id, &consent.remote)
                } else {
                    services::install_review::validate_plan(&plan, &consent.app_id, &consent.remote)
                };
                if let Err(error) = valid {
                    consent.error = Some(error);
                    return Task::none();
                }
                if (plan["action"] == "update") != (consent.kind == OpKind::Update) {
                    consent.error =
                        Some(crate::i18n::label("Permission review action changed").into());
                    return Task::none();
                }
                if let (Some(expected), Some(url)) =
                    (&consent.source_url, plan["remote"]["url"].as_str())
                    && services::normalise_repository_url(expected)
                        != services::normalise_repository_url(url)
                {
                    consent.error = Some(
                        crate::i18n::label(
                            "The repository's address changed since this app was removed",
                        )
                        .into(),
                    );
                    return Task::none();
                }
                if !resolves_target(&plan, &consent.app_id, &consent.target) {
                    consent.error = Some(crate::i18n::label("The repository resolved a different version of this app than the one removed").into());
                    return Task::none();
                }
                consent.restrictions = restrictions(&plan, &consent.app_id);
                let unattended = !consent.from_notice
                    && (confirms_without_review(&plan)
                        || (consent.batch && !consent.direct && signatures_verified(&plan)));
                let mut titles = Vec::new();
                if unattended && consent.batch {
                    for row in consent.restrictions.iter().filter(|row| row.added) {
                        let title = match row.category.as_str() {
                            "system_bus" | "session_bus" if row.title.contains('.') => &row.detail,
                            _ => &row.title,
                        };
                        if !titles.contains(title) {
                            titles.push(title.clone());
                        }
                    }
                    if !undescribed_additions(&plan, &consent.restrictions).is_empty() {
                        titles.push(crate::i18n::label("New access in this update").into());
                    }
                }
                consent.plan = Some(plan);
                if unattended {
                    let app = consent.app_id.clone();
                    let task = self.confirm_install_consent();
                    if !titles.is_empty()
                        && let Some(attempt) = self.operation_attempts.get(&app)
                        && let Some(completion) = self
                            .operation_completions
                            .get_mut(&crate::model::OperationId::new(app, *attempt))
                    {
                        completion.new_access = titles;
                    }
                    return task;
                }
            }
            Err(error) if consent.kind == OpKind::Update => {
                let consent = self.install_consent.take().expect("checked consent");
                let close = consent.focus.close_for_host::<Message>().into_task();
                let failed = self.update_review_failed(&consent.app_id, &consent.name, error);
                return Task::batch([close, failed]);
            }
            Err(error) => consent.error = Some(error),
        }
        Task::none()
    }

    pub(crate) fn cancel_install_consent(&mut self) -> Task<Message> {
        self.confirmed_install = None;
        let Some(consent) = self.install_consent.take() else {
            return Task::none();
        };
        consent.cancellation.cancel();
        consent
            .focus
            .reduce::<Message>(ModalHostEvent::Dismissed(DismissCause::CancelAction))
            .into_task()
            .chain(self.start_next_review())
    }

    pub(crate) fn install_consent_host(&mut self, event: ModalHostEvent) -> Task<Message> {
        let Some(consent) = self.install_consent.as_ref() else {
            return Task::none();
        };
        let outcome = consent.focus.reduce::<Message>(event);
        if outcome.dismissed().is_some() {
            self.confirmed_install = None;
            if let Some(consent) = self.install_consent.take() {
                consent.cancellation.cancel();
                return outcome.into_task().chain(self.start_next_review());
            }
        }
        outcome.into_task()
    }

    pub(crate) fn block_install_permission(
        &mut self,
        index: usize,
        blocked: bool,
    ) -> Task<Message> {
        if let Some(consent) = self.install_consent.as_mut()
            && let Some(restriction) = consent.restrictions.get_mut(index)
            && restriction.blockable
        {
            restriction.blocked = blocked;
        }
        Task::none()
    }

    pub(crate) fn confirm_install_consent(&mut self) -> Task<Message> {
        let Some(consent) = self.install_consent.as_ref() else {
            return Task::none();
        };
        if consent.error.is_some() || consent.plan.is_none() {
            return Task::none();
        }
        let consent = self.install_consent.take().expect("checked consent");
        let plan = consent.plan.expect("checked resolved plan");
        let close = consent.focus.close_for_host::<Message>().into_task();
        self.confirmed_install = Some(services::install_review::ReviewedInstall {
            app_id: consent.app_id.clone(), update: consent.kind == OpKind::Update, remote: consent.remote, target: consent.target, token: plan["review_token"].as_str().unwrap_or_default().into(),
            changes: consent.restrictions.into_iter().filter(|restriction| restriction.blocked && restriction.blockable)
                .map(|restriction| json!({"category":restriction.category,"value":restriction.value,"allow":false})).collect(),
            system: consent.system,
            direct_plan: consent.direct.then_some(plan),
        });
        Task::batch([
            close,
            self.start_operation(consent.app_id, consent.name, consent.kind),
            self.start_next_install_retry(),
        ])
    }
}

// Whether the plan's repository and every package source verify signatures.
fn signatures_verified(plan: &Value) -> bool {
    plan["remote"]["gpg_verify"] == true
        && plan["operations"].as_array().is_some_and(|operations| {
            operations
                .iter()
                .all(|operation| operation["remote_identity"]["gpg_verify"] == true)
        })
}

// Whether an update plan asks for access the installed version did not have.
fn adds_access(plan: &Value) -> bool {
    plan["requires_consent"] != false
        || plan["permission_additions"]
            .as_array()
            .is_none_or(|additions| !additions.is_empty())
}

/// Whether a reviewed plan may proceed without the person confirming it: an
/// update that requests no new access, from a signed source when the
/// permission service resolved it. Every install waits for confirmation.
pub(crate) fn confirms_without_review(plan: &Value) -> bool {
    plan["action"] == "update"
        && !adds_access(plan)
        && (plan["direct"] == true || signatures_verified(plan))
}

/// A pinned reinstall's review must resolve the app on the recorded branch and arch.
fn resolves_target(
    plan: &Value,
    app_id: &str,
    target: &services::install_review::RefTarget,
) -> bool {
    if target.branch.is_none() && target.arch.is_none() {
        return true;
    }
    plan["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|op| op["ref"].as_str())
        .any(|reference| {
            let parts = reference.split('/').collect::<Vec<_>>();
            parts.len() == 4
                && parts[0] == "app"
                && parts[1] == app_id
                && target.arch.as_deref().is_none_or(|arch| parts[2] == arch)
                && target
                    .branch
                    .as_deref()
                    .is_none_or(|branch| parts[3] == branch)
        })
}

fn app_operation<'a>(plan: &'a Value, app_id: &str) -> Option<&'a Value> {
    plan["operations"].as_array()?.iter().find(|op| {
        op["ref"]
            .as_str()
            .is_some_and(|r| r.starts_with(&format!("app/{app_id}/")))
    })
}

/// `(category, value)` pairs an update adds, in restriction categories.
fn added_entries(plan: &Value) -> std::collections::BTreeSet<(String, String)> {
    let mut added = std::collections::BTreeSet::new();
    for change in plan["permission_additions"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let (Some(group), Some(key)) = (change["group"].as_str(), change["key"].as_str()) else {
            continue;
        };
        let category = match group {
            "Context" => {
                for entry in change["requested"].as_str().unwrap_or("").split(';') {
                    if !entry.is_empty() && !entry.starts_with("Removed restriction") {
                        added.insert((key.to_owned(), entry.to_owned()));
                    }
                }
                continue;
            }
            "Session Bus Policy" => "session_bus",
            "System Bus Policy" => "system_bus",
            "Environment" => "environment",
            _ => continue,
        };
        added.insert((category.to_owned(), key.to_owned()));
    }
    added
}

/// Whether a declared `[Context]` value has a matching user-override restriction.
fn blockable(category: &str, value: &str) -> bool {
    match category {
        "shared" => matches!(value, "network" | "ipc"),
        "sockets" => matches!(
            value,
            "x11"
                | "fallback-x11"
                | "wayland"
                | "pulseaudio"
                | "session-bus"
                | "system-bus"
                | "ssh-auth"
                | "pcsc"
                | "cups"
                | "gpg-agent"
        ),
        "devices" => matches!(value, "all" | "dri" | "kvm" | "shm" | "input" | "usb"),
        "features" => matches!(
            value,
            "devel" | "multiarch" | "bluetooth" | "canbus" | "per-app-dev-shm"
        ),
        "filesystems" => {
            !value.starts_with('-')
                && (!value.contains(':')
                    || value.ends_with(":ro")
                    || value.ends_with(":rw")
                    || value.ends_with(":create"))
        }
        _ => false,
    }
}

pub(crate) fn restrictions(plan: &Value, app_id: &str) -> Vec<Restriction> {
    let Some(operation) = app_operation(plan, app_id) else {
        return Vec::new();
    };
    let mut rows = permission_rows(
        &services::Permissions::from(&operation["metadata"]),
        app_id,
        &added_entries(plan),
    );
    for row in &mut rows {
        if plan["override_sources"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|source| {
                let policy = &source["policy"];
                let name = row.value.split('=').next().unwrap_or_default();
                match row.category.as_str() {
                    "system_bus" => policy["System Bus Policy"][name] == "none",
                    "session_bus" => policy["Session Bus Policy"][name] == "none",
                    "environment" => policy["Context"]["unset-environment"]
                        .as_str()
                        .is_some_and(|s| s.split(';').any(|v| v == name)),
                    key => policy["Context"][key]
                        .as_str()
                        .is_some_and(|s| s.split(';').any(|v| v.strip_prefix('!') == Some(name))),
                }
            })
        {
            row.added = false;
            row.blocked = true;
            row.blockable = false;
        }
    }
    rows.sort_by_key(|row| (!row.added, !row.broad, !row.visible()));
    // The permission worker accepts at most 64 edits per transaction.
    for row in rows.iter_mut().filter(|row| row.blockable).skip(64) {
        row.blockable = false;
    }
    rows
}

impl Restriction {
    pub(crate) fn visible(&self) -> bool {
        let name = self.value.split('=').next().unwrap_or_default();
        self.added
            || self.broad
            || match self.category.as_str() {
                "filesystems" => {
                    !(matches!(name, "xdg-run/enzui" | "xdg-run/enzui/center.sock")
                        || ((name.starts_with("~/.local/state/enzui/apps/")
                            || name.starts_with("xdg-state/enzui/apps/"))
                            && name.ends_with(".credential.json")))
                }
                "sockets" => matches!(
                    name,
                    "x11" | "fallback-x11" | "pulseaudio" | "session-bus" | "system-bus"
                ),
                "devices" => matches!(name, "input" | "all" | "usb"),
                "session_bus" | "system_bus" => {
                    name.contains('*')
                        || matches!(
                            name,
                            "org.freedesktop.Notifications"
                                | "org.gtk.Notifications"
                                | "org.freedesktop.GeoClue2"
                                | "org.freedesktop.Geoclue"
                                | "org.gnome.Shell"
                                | "org.gnome.Shell.Screenshot"
                                | "org.kde.KWin"
                                | "org.freedesktop.systemd1"
                                | "org.freedesktop.Flatpak"
                                | "org.gnome.Mutter.RemoteDesktop"
                                | "org.gnome.Mutter.ScreenCast"
                        )
                }
                _ => false,
            }
    }

    pub(crate) fn key(&self) -> String {
        match (self.category.as_str(), self.value.as_str()) {
            ("shared", "network")
            | ("filesystems", "host" | "home")
            | ("sockets", "x11" | "wayland" | "pulseaudio")
            | ("devices", "all") => self.value.clone(),
            _ => format!("{}:{}", self.category, self.value),
        }
    }
}

pub(crate) fn permission_rows(
    perms: &services::Permissions,
    app_id: &str,
    added: &std::collections::BTreeSet<(String, String)>,
) -> Vec<Restriction> {
    use crate::ui::detail::{
        PermissionItem, describe_bus_name, describe_device, describe_environment, describe_feature,
        describe_filesystem_for_app, describe_shared, describe_socket,
    };
    let mut rows = Vec::new();
    let mut push =
        |mut item: PermissionItem, category: &str, value: String, added: bool, blockable: bool| {
            if category == "filesystems" && item.title == value {
                let (root, rest) = value.split_once('/').unwrap_or((&value, ""));
                let root = match root {
                    "~" | "home" => crate::i18n::label("Your home folder"),
                    "xdg-config" => crate::i18n::label("Settings"),
                    "xdg-data" | "xdg-state" => crate::i18n::label("Files"),
                    "xdg-run" => crate::i18n::label("Desktop services"),
                    "" => crate::i18n::label("Files"),
                    dir if dir.starts_with("xdg-") => &describe_filesystem_for_app(dir, None).title,
                    dir => dir,
                };
                item.title = std::iter::once(root)
                    .chain(rest.split('/').filter(|part| !part.is_empty()))
                    .collect::<Vec<_>>()
                    .join(" › ");
            }
            if category == "environment" && added {
                item.detail = if value == "FONTCONFIG_FILE" {
                    String::new()
                } else {
                    value.clone()
                };
            }
            rows.push(Restriction {
                icon: item.icon,
                title: item.title,
                detail: item.detail,
                broad: item.broad,
                added,
                category: category.to_owned(),
                blockable: blockable
                    && !value.is_empty()
                    && value.len() <= 4096
                    && !value.chars().any(char::is_control),
                value,
                blocked: false,
            });
        };
    for (category, values) in [
        ("filesystems", &perms.filesystems),
        ("shared", &perms.shared),
        ("sockets", &perms.sockets),
        ("devices", &perms.devices),
        ("features", &perms.features),
    ] {
        for value in values
            .iter()
            .map(String::as_str)
            .filter(|v| !v.starts_with('!'))
        {
            let item = match category {
                "shared" => describe_shared(value),
                "sockets" => describe_socket(value),
                "devices" => describe_device(value),
                "filesystems" => describe_filesystem_for_app(value, Some(app_id)),
                _ => describe_feature(value),
            };
            // nofilesystem revokes a path, not its declared grant mode; GLib
            // escaping stays read-only in the raw review.
            let edit_value = if category == "filesystems" {
                value
                    .strip_suffix(":ro")
                    .or_else(|| value.strip_suffix(":rw"))
                    .or_else(|| value.strip_suffix(":create"))
                    .unwrap_or(value)
            } else {
                value
            };
            push(
                item,
                category,
                edit_value.to_owned(),
                added.contains(&(category.to_owned(), value.to_owned())),
                !value.contains('\\') && value.len() <= 4096 && blockable(category, value),
            );
        }
    }
    for (entries, category, system) in [
        (&perms.session_bus, "session_bus", false),
        (&perms.system_bus, "system_bus", true),
    ] {
        for entry in entries {
            let Some((name, access)) = entry.split_once(" = ") else {
                continue;
            };
            if access == "none" {
                continue;
            }
            push(
                describe_bus_name(name, access, system),
                category,
                format!("{name}={access}"),
                added.contains(&(category.to_owned(), name.to_owned())),
                matches!(access, "talk" | "own")
                    && zbus::names::WellKnownName::try_from(name.trim_end_matches(".*")).is_ok(),
            );
        }
    }
    for entry in &perms.environment {
        let Some((name, value)) = entry.split_once(" = ") else {
            continue;
        };
        push(
            describe_environment(name, value),
            "environment",
            name.to_owned(),
            added.contains(&("environment".to_owned(), name.to_owned())),
            !name.is_empty()
                && name.len() + 1 + value.len() <= 4096
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        );
    }
    rows
}

/// Whether a review row describes this added `(category, entry)`.
fn describes_addition(row: &Restriction, category: &str, entry: &str) -> bool {
    (row.added || row.blocked)
        && row.category == category
        && match category {
            "session_bus" | "system_bus" => row.value.split('=').next() == Some(entry),
            "filesystems" => {
                row.value == entry
                    || entry
                        .rsplit_once(':')
                        .is_some_and(|(path, _)| row.value == path)
            }
            _ => row.value == entry,
        }
}

/// Additions an update requests that no review row describes, as plain lines.
fn undescribed_additions(plan: &Value, rows: &[Restriction]) -> Vec<String> {
    plan["permission_additions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|change| {
            let key = change["key"].as_str().unwrap_or("");
            let requested = change["requested"].as_str().unwrap_or("");
            match change["group"].as_str() {
                Some("Context") => requested.split(';').any(|entry| {
                    !entry.is_empty() && !rows.iter().any(|row| describes_addition(row, key, entry))
                }),
                Some(group @ ("Session Bus Policy" | "System Bus Policy" | "Environment")) => {
                    let category = match group {
                        "Session Bus Policy" => "session_bus",
                        "System Bus Policy" => "system_bus",
                        _ => "environment",
                    };
                    !rows
                        .iter()
                        .any(|row| describes_addition(row, category, key))
                }
                _ => true,
            }
        })
        .map(|change| {
            format!(
                "{} · {}: {}",
                change["group"]
                    .as_str()
                    .unwrap_or(crate::i18n::label("Policy")),
                change["key"].as_str().unwrap_or(""),
                change["requested"]
                    .as_str()
                    .unwrap_or(crate::i18n::label("Removed policy restriction"))
            )
        })
        .collect()
}

/// The consent dialog's heading: a question naming the action and the app.
pub(crate) fn consent_title(kind: OpKind, name: &str) -> String {
    match kind {
        OpKind::Update => crate::i18n::format(
            crate::i18n::localizer(),
            "Update {name}?",
            &[("name", &(name))],
        ),
        _ => crate::i18n::format(
            crate::i18n::localizer(),
            "Install {name}?",
            &[("name", &(name))],
        ),
    }
}

/// How many packages the resolved plan deploys, in words.
pub(crate) fn package_count_label(count: usize) -> String {
    if count == 1 {
        "1 package".to_owned()
    } else {
        format!("{count} packages")
    }
}

/// Explains the restriction switches once, above them, instead of repeating
/// the same subtitle under every row.
const UPDATE_ACCESS: &str = "New permissions are on. You can turn them off below.";
pub(crate) const RESTRICTIONS_EXPLAINER: &str = "Turn off what the app should not use.";

pub(crate) fn present<'a>(
    store: &'a Store,
    size: iced::Size,
    background: Element<'a, Message>,
) -> Element<'a, Message> {
    use crate::ui::chrome;
    use enzui_core::semantics::HeadingLevel;
    use enzui_theme::spacing::SpaceToken;
    use enzui_widgets::capped_dialog_body::CappedDialogBody;
    use enzui_widgets::enz_text::{TextSize, TextTone, enz_text};
    use enzui_widgets::modal_host::enz_modal_host;
    use enzui_widgets::modal_surface::{ModalSurfaceTokens, enz_modal_surface};
    use enzui_widgets::scroll_view::{Axis, enz_scroll_view};
    use enzui_widgets::{ButtonKind, ButtonSize, enz_button};
    use iced::widget::{Space, column, row};

    let consent = store.install_consent.as_ref().expect("active consent");
    let update = consent.kind == OpKind::Update;
    let title = enz_text(consent_title(consent.kind, &consent.name))
        .size(TextSize::Title3)
        .weight(iced::font::Weight::Semibold)
        .heading(HeadingLevel::Page);
    let muted = |text: String| {
        enz_text(text)
            .size(TextSize::Footnote)
            .tone(TextTone::Muted)
    };
    let mut heading = column![title].spacing(3).width(Length::Fill);
    if consent.plan.is_some() && consent.error.is_none() {
        let subtitle = if update
            && consent
                .restrictions
                .iter()
                .any(|r| r.added && r.blockable && !r.blocked)
        {
            UPDATE_ACCESS
        } else {
            RESTRICTIONS_EXPLAINER
        };
        heading = heading.push(muted(crate::i18n::label(subtitle).to_owned()));
    }
    let header = row![
        chrome::app_icon(store.app_icon_image(&consent.app_id), &consent.name, 48.0),
        heading
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center);

    let mut body = column![].spacing(SpaceToken::Sm.px()).width(Length::Fill);

    if let Some(error) = &consent.error {
        body = body.push(
            chrome::failure_banner(
                crate::i18n::label("The permission review could not be completed"),
                Some(error.clone()),
            )
            .into_element(),
        );
    } else if let Some(plan) = &consent.plan {
        // Trust warnings lead: they qualify everything below them.
        if !signatures_verified(plan) {
            body = body.push(inline_warning(
                crate::i18n::label("Unsigned source"),
                crate::i18n::label("One or more package sources do not verify signatures. Install only if you trust these sources."),
            ));
        }
        if update
            && (consent.restrictions.iter().any(|r| r.added)
                || !undescribed_additions(plan, &consent.restrictions).is_empty())
        {
            body = body.push(muted(crate::i18n::label("This update changes requested access. Your existing restrictions remain in place.").to_owned()));
            for line in undescribed_additions(plan, &consent.restrictions) {
                body = body.push(
                    enz_text(format!(
                        "{} · {}",
                        crate::i18n::label("New"),
                        line.replace('/', " › ")
                    ))
                    .size(TextSize::Footnote),
                );
            }
        }
        let mut list = column![].width(Length::Fill);
        let mut count = 0;
        for (index, item) in consent.restrictions.iter().enumerate() {
            if item.visible() {
                list = list.push(review_row(item, index, false));
            } else {
                count += 1;
            }
        }
        list = list.push(iced::widget::container(chrome::hairline()).padding([6, 0]));
        let label = crate::i18n::label("Advanced");
        let chevron = if consent.details {
            "chevron-up"
        } else {
            "chevron-down"
        };
        let disclosure = row![
            iced::widget::container(permission_icon("sliders-horizontal")).center_x(48),
            enz_text(label).width(Length::Fill),
            muted(if consent.details || count == 0 {
                String::new()
            } else {
                count.to_string()
            }),
            enzui_widgets::icon::enz_icon(chevron)
                .size(16.0)
                .into_element()
        ]
        .spacing(8)
        .padding([10, 0])
        .align_y(iced::Alignment::Center);
        list = list.push(
            enzui_widgets::pressable::enz_pressable(
                disclosure.into(),
                Message::InstallConsentDetails,
            )
            .style(enzui_widgets::pressable::PressableStyle::Plain)
            .aria_label(label)
            .into_element(),
        );
        if consent.details {
            for (index, item) in consent
                .restrictions
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.visible())
            {
                list = list.push(review_row(item, index, true));
            }
        }
        body = body.push(list);
        if consent.details {
            let count = plan["operations"].as_array().map_or(0, Vec::len);
            body = body.push(muted(format!(
                "{} · {}",
                consent.remote,
                package_count_label(count)
            )));
            body = body.push(muted(crate::i18n::label("Existing user policies remain in place. Portal requests are handled when a feature is used. Broad static access can bypass portal prompts.").to_owned()));
            body = body.push(enzui_widgets::disclosure::enz_disclosure(
                crate::i18n::label("Full access and policy sources"),
                consent.sources,
                Message::InstallConsentSources,
            ));
        }
        if consent.details && consent.sources {
            if let Some(url) = plan["remote"]["url"].as_str() {
                body = body.push(muted(source_disclosure(crate::i18n::label("Source"), url)));
            }
            for operation in plan["operations"].as_array().expect("validated operations") {
                body = body.push(enz_text(operation["ref"].as_str().unwrap_or("").to_owned()));
                if let Some(url) = operation["remote_identity"]["url"].as_str() {
                    body = body.push(
                        enz_text(source_disclosure(crate::i18n::label("Package source"), url))
                            .size(TextSize::Footnote),
                    );
                }
                body = body.push(
                    enz_text(
                        serde_json::to_string_pretty(&operation["metadata"]).unwrap_or_default(),
                    )
                    .size(TextSize::Footnote),
                );
            }
            if !plan["override_sources"].is_null() {
                body = body.push(
                    enz_text(
                        serde_json::to_string_pretty(&plan["override_sources"]).unwrap_or_default(),
                    )
                    .size(TextSize::Footnote),
                );
            }
        }
    } else {
        body = body.push(
            row![
                enzui_widgets::spinner::enz_spinner(),
                muted(crate::i18n::format(
                    crate::i18n::localizer(),
                    "Checking packages and permissions for {}…",
                    &[("arg0", &(consent.name))]
                )),
            ]
            .spacing(SpaceToken::Sm.px())
            .align_y(iced::Alignment::Center),
        );
    }
    let actions = row![
        Space::new().width(Length::Fill),
        enz_button(crate::i18n::label("Cancel"), Message::InstallConsentCancel)
            .kind(ButtonKind::Quiet)
            .size(ButtonSize::Md)
            .min_width(96.0),
        enz_button(
            if update {
                crate::i18n::label("Update")
            } else {
                crate::i18n::label("Install")
            },
            Message::InstallConsentConfirm
        )
        .kind(ButtonKind::Accent)
        .size(ButtonSize::Md)
        .min_width(96.0)
        .enabled(consent.plan.is_some() && consent.error.is_none())
    ]
    .spacing(SpaceToken::Sm.px())
    .align_y(iced::Alignment::Center);
    let theme = store.theme_ref();
    let stack = CappedDialogBody::new(
        vec![header.into()],
        enz_scroll_view(body)
            .axis(Axis::Vertical)
            .width(Length::Fill)
            .height(Length::Shrink),
        vec![actions.into()],
        SpaceToken::Sm.px(),
        (size.height - 64.0).max(160.0),
    );
    let surface = enz_modal_surface(stack.into())
        .padding(24.0)
        .width(Length::Fixed((size.width - 48.0).clamp(240.0, 460.0)))
        .tokens(ModalSurfaceTokens::from_palette(&theme.palette))
        .into_element();
    enz_modal_host(background, Some(surface), Message::InstallConsentHost)
        .scoped_to(&consent.focus)
        .label(crate::i18n::label("Installation permissions"))
        .into_element()
}

pub(crate) fn permission_icon<'a>(icon: &'static str) -> Element<'a, Message> {
    enzui_widgets::icon::enz_icon(icon)
        .size(22.0)
        .tint_resolved(|theme| crate::theme::palette(theme).text)
        .into_element()
}

// A one-line warning: an icon, then the emphasised heading and its note as a
// single wrapping run.
fn inline_warning<'a>(heading: &str, note: &str) -> Element<'a, Message> {
    use enzui_theme::spacing::SpaceToken;
    use enzui_widgets::enz_text::{TextSize, enz_text};
    use iced::widget::{container, row};
    let line = format!("{heading}. {note}");
    row![
        container(
            enzui_widgets::icon::enz_icon("status.warning")
                .size(14.0)
                .tint_resolved(|theme| crate::theme::palette(theme).warning)
                .into_element()
        )
        .padding(iced::Padding::new(0.0).top(1.0)),
        enz_text(line)
            .size(TextSize::Footnote)
            .emphasize(0..heading.len() + 1)
            .into_element(),
    ]
    .spacing(SpaceToken::Xs.px() + 2.0)
    .align_y(iced::Alignment::Start)
    .into()
}

fn review_row<'a>(item: &Restriction, index: usize, advanced: bool) -> Element<'a, Message> {
    let control = (item.blockable || item.blocked).then(|| {
        let name = item.accessible_name();
        if advanced && item.blockable {
            iced::widget::container(
                enzui_widgets::checkbox::enz_checkbox(!item.blocked, "", move |allowed| {
                    Message::InstallConsentBlock(index, !allowed)
                })
                .aria_label(name)
                .into_element(),
            )
            .center_x(40)
            .into()
        } else {
            enzui_widgets::switch::switch(!item.blocked, move |allowed| {
                Message::InstallConsentBlock(index, !allowed)
            })
            .read_only(!item.blockable)
            .label(name)
            .into()
        }
    });
    item.line(control, advanced)
}

impl Restriction {
    pub(crate) fn accessible_name(&self) -> String {
        format!("{} {}", self.title, self.detail)
    }
    pub(crate) fn line<'a>(
        &self,
        control: Option<Element<'a, Message>>,
        advanced: bool,
    ) -> Element<'a, Message> {
        use enzui_widgets::enz_text::{TextSize, TextTone, enz_text};
        use iced::widget::{column, container, row};
        let mut text = column![enz_text(self.title.clone()).weight(iced::font::Weight::Medium)]
            .width(Length::Fill)
            .spacing(1);
        if !self.detail.is_empty() {
            text = text.push(
                enz_text(self.detail.clone())
                    .size(TextSize::Footnote)
                    .tone(TextTone::Muted),
            );
        }
        if self.added {
            text = text.push(
                enzui_widgets::badge::enz_badge(crate::i18n::label("New"))
                    .tone(enzui_widgets::badge::BadgeTone::Warning)
                    .into_element(),
            );
        }
        row![container(permission_icon(self.icon)).center_x(48), text]
            .extend(control)
            .spacing(8)
            .align_y(iced::Alignment::Center)
            .padding([if advanced { 5 } else { 8 }, 0])
            .into()
    }
}

fn source_disclosure(label: &str, url: &str) -> String {
    format!("{label}: {}", services::redact_url_credentials(url))
}

#[cfg(test)]
pub(crate) fn approve_fixture(store: &mut Store) {
    let Some(consent) = store.install_consent.as_ref() else {
        return;
    };
    let generation = consent.generation;
    let update = consent.kind == OpKind::Update;
    let (arch, branch) = (
        consent.target.arch.as_deref().unwrap_or("x86_64"),
        consent.target.branch.as_deref().unwrap_or("stable"),
    );
    let mut plan = json!({"schema_version":1,"review_token":"a".repeat(64),"remote":{"name":consent.remote},
        "operations":[{"type":"install","ref":format!("app/{}/{arch}/{branch}",consent.app_id),"commit":"b".repeat(64),"metadata":{"Context":{"shared":"network;","filesystems":"home:ro;","devices":"dri;","sockets":"wayland;"},"Session Bus Policy":{"org.example.Service":"talk"},"System Bus Policy":{"org.example.System":"talk"}}}],"override_sources":[]});
    if update {
        plan["action"] = json!("update");
        plan["installed"] =
            json!({"ref":format!("app/{}/x86_64/stable",consent.app_id),"commit":"b".repeat(64)});
        plan["requires_consent"] = json!(true);
        plan["permission_additions"] = json!([]);
    }
    let rows = restrictions(&plan, &consent.app_id);
    for category in [
        "shared",
        "filesystems",
        "devices",
        "sockets",
        "session_bus",
        "system_bus",
    ] {
        assert!(
            rows.iter().any(|row| row.category == category),
            "missing {category}"
        );
    }
    let _ = store.update(Message::InstallReviewLoaded(generation, Ok(plan)));
    let _ = store.update(Message::InstallConsentConfirm);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_never_hides_new_or_sensitive_access() {
        let plan = json!({"operations":[{"ref":"app/org.example.App/x86_64/stable",
            "metadata":{"Context":{"filesystems":"host;xdg-download:ro;","devices":"input;dri;",
            "sockets":"fallback-x11;wayland;"},"Session Bus Policy":{"org.freedesktop.Flatpak":"talk"}}}],
            "permission_additions":[{"group":"Context","key":"devices","requested":"dri"}]});
        let rows = restrictions(&plan, "org.example.App");
        assert_eq!(rows.len(), 7);
        assert!(rows[0].added);
        for row in rows {
            assert_eq!(row.visible(), row.value != "wayland");
        }
    }

    fn update_store() -> Store {
        let (mut store, ()) = Store::boot_for_test();
        store.installed = ["org.test.First", "org.test.Second"]
            .into_iter()
            .map(|id| services::AppEntry {
                id: id.into(),
                name: id.into(),
                origin: "flathub".into(),
                install_scope: services::InstallScope::User,
                ..Default::default()
            })
            .collect();
        store.set_updates_known(vec![
            services::AvailableUpdate::user("org.test.First"),
            services::AvailableUpdate::user("org.test.Second"),
        ]);
        store
    }
    fn update_plan(consent: &Consent, added: bool) -> Value {
        json!({"schema_version":1,"action":"update","review_token":"a".repeat(64),"remote":{"name":consent.remote},
            "installed":{"ref":format!("app/{}/x86_64/stable",consent.app_id),"commit":"b".repeat(64)},
            "operations":[{"type":"update","ref":format!("app/{}/x86_64/stable",consent.app_id),"commit":"c".repeat(64),"metadata":{"Application":{"name":consent.app_id},"Context":{"shared":"network;"}}}],
            "requires_consent":added,"permission_additions":[],"override_sources":[]})
    }

    #[test]
    fn update_all_counts_only_new_access_left_on_by_the_user() {
        let mut store = update_store();
        let _ = store.update(Message::UpdateAllRequested);
        let consent = store.install_consent.as_ref().unwrap();
        let generation = consent.generation;
        let mut plan = update_plan(consent, true);
        plan["remote"]["gpg_verify"] = json!(true);
        plan["operations"][0]["remote_identity"] = json!({"gpg_verify":true});
        plan["operations"][0]["metadata"]["Context"]["sockets"] = json!("pulseaudio;");
        plan["permission_additions"] = json!([
            {"group":"Context","key":"shared","requested":"network"},
            {"group":"Context","key":"sockets","requested":"pulseaudio"}
        ]);
        plan["override_sources"] = json!([{"policy":{"Context":{"shared":"!network;"}}}]);
        let _ = store.install_review_loaded(generation, Ok(plan));
        assert!(store.install_consent.is_none());
        let id = crate::model::OperationId::new("org.test.First", 1);
        assert_eq!(
            store.operation_completions[&id].new_access,
            [crate::i18n::label("Microphone and sound")]
        );
    }

    #[test]
    fn without_the_permission_service_an_update_adding_access_waits_with_it_highlighted() {
        let mut store = update_store();
        store.permission_service = false;
        let _ = store.update(Message::UpdateAllRequested);
        let consent = store.install_consent.as_ref().unwrap();
        let generation = consent.generation;
        let mut plan = update_plan(consent, true);
        plan["direct"] = json!(true);
        plan["operations"][0]["metadata"]["Context"]["sockets"] = json!("wayland;pulseaudio;");
        plan["permission_additions"] = json!([{"group":"Context","key":"sockets","previous":"wayland;","requested":"pulseaudio"}]);
        let _ = store.install_review_loaded(generation, Ok(plan));
        let consent = store.install_consent.as_ref().expect("review stays open");
        let added: Vec<_> = consent
            .restrictions
            .iter()
            .filter(|row| row.added)
            .map(|row| (row.value.as_str(), row.broad))
            .collect();
        assert_eq!(added, [("pulseaudio", true)]);
        assert!(store.operations.is_empty());
        assert!(crate::catalog_tests::render_finds(&store, UPDATE_ACCESS));
        let _ = store.update(Message::InstallConsentCancel);
        assert!(store.operations.is_empty());
        assert!(store.confirmed_install.is_none());
    }

    #[test]
    fn without_the_permission_service_an_install_shows_the_review_and_cancel_installs_nothing() {
        let mut store = store();
        store.permission_service = false;
        let _ = store.update(Message::InstallRequested(
            "org.test.Consent".into(),
            "Consent".into(),
        ));
        let consent = store.install_consent.as_ref().expect("review opens");
        assert!(consent.direct);
        let generation = consent.generation;
        let plan = json!({"direct":true,"action":"install","remote":{"name":consent.remote,"gpg_verify":true},
            "operations":[{"type":"install","ref":"app/org.test.Consent/x86_64/stable",
                "metadata":{"Application":{"name":"org.test.Consent"},"Context":{"filesystems":"home;","devices":"all;","shared":"network;"}}}]});
        let _ = store.install_review_loaded(generation, Ok(plan.clone()));
        let consent = store
            .install_consent
            .as_ref()
            .expect("waits for confirmation");
        assert_eq!(consent.restrictions.len(), 3);
        assert!(consent.restrictions.iter().all(|row| row.broad));
        assert!(crate::catalog_tests::render_finds(
            &store,
            RESTRICTIONS_EXPLAINER
        ));
        assert!(store.operations.is_empty());
        let _ = store.update(Message::InstallConsentCancel);
        assert!(store.install_consent.is_none());
        assert!(store.operations.is_empty());
        assert!(store.confirmed_install.is_none());

        let _ = store.update(Message::InstallRequested(
            "org.test.Consent".into(),
            "Consent".into(),
        ));
        let generation = store.install_consent.as_ref().unwrap().generation;
        let _ = store.install_review_loaded(generation, Ok(plan));
        let home = store
            .install_consent
            .as_ref()
            .unwrap()
            .restrictions
            .iter()
            .position(|row| row.value == "home")
            .unwrap();
        let _ = store.update(Message::InstallConsentBlock(home, true));
        let _ = store.update(Message::InstallConsentConfirm);
        assert_eq!(store.operations.len(), 1);
    }

    #[test]
    fn source_disclosures_hide_credentials_without_changing_review_identity() {
        let plan = json!({"remote":{"url":"https://user:secret@example.invalid/repo"},
            "operations":[{"remote_identity":{"url":"https://token:p@ss@example.invalid/runtime"}}]});
        let original = plan.clone();
        assert_eq!(
            source_disclosure("Source", plan["remote"]["url"].as_str().unwrap()),
            "Source: https://***@example.invalid/repo"
        );
        assert_eq!(
            source_disclosure(
                "Package source",
                plan["operations"][0]["remote_identity"]["url"]
                    .as_str()
                    .unwrap()
            ),
            "Package source: https://***@example.invalid/runtime"
        );
        assert_eq!(plan, original);
        assert_eq!(
            source_disclosure("Source", "https://dl.flathub.org/repo/"),
            "Source: https://dl.flathub.org/repo/"
        );
    }
    fn store() -> Store {
        let (mut store, ()) = Store::boot_for_test();
        store.catalog.popular = vec![services::AppEntry {
            id: "org.test.Consent".into(),
            name: "Consent".into(),
            origin: "flathub".into(),
            ..Default::default()
        }];
        store.refresh_projection();
        store
    }
    #[test]
    fn unresolved_review_cannot_install_and_dismissal_never_confirms() {
        for event in [
            ModalHostEvent::Dismissed(DismissCause::Escape),
            ModalHostEvent::Dismissed(DismissCause::Scrim),
        ] {
            let mut store = store();
            let _ = store.update(Message::InstallRequested(
                "org.test.Consent".into(),
                "Consent".into(),
            ));
            assert!(store.install_consent.is_some());
            assert!(store.operations.is_empty());
            let _ = store.update(Message::InstallConsentConfirm);
            assert!(store.operations.is_empty());
            let _ = store.update(Message::InstallConsentHost(event));
            assert!(store.install_consent.is_none());
            assert!(store.confirmed_install.is_none());
            assert!(store.operations.is_empty());
        }
    }

    fn signed_install_plan(consent: &Consent) -> Value {
        json!({"schema_version":1,"review_token":"a".repeat(64),"remote":{"name":consent.remote,"gpg_verify":true},
            "operations":[{"type":"install","ref":format!("app/{}/x86_64/stable",consent.app_id),"commit":"b".repeat(64),
                "remote_identity":{"gpg_verify":true},"metadata":{"Context":{"shared":"network;"}}}],"override_sources":[]})
    }

    #[test]
    fn only_updates_without_new_access_skip_confirmation() {
        let install = json!({"remote":{"gpg_verify":true},"operations":[
            {"remote_identity":{"gpg_verify":true}},{"remote_identity":{"gpg_verify":true}}]});
        assert!(!confirms_without_review(&install), "a signed install");
        let mut direct_install = install.clone();
        direct_install["direct"] = json!(true);
        assert!(!confirms_without_review(&direct_install));

        let mut update = install.clone();
        update["action"] = json!("update");
        update["requires_consent"] = json!(false);
        update["permission_additions"] = json!([]);
        assert!(confirms_without_review(&update));
        for (pointer, value) in [
            ("/remote/gpg_verify", json!(false)),
            ("/operations/1/remote_identity/gpg_verify", json!(false)),
            ("/operations/0/remote_identity", json!({})),
        ] {
            let mut unsigned = update.clone();
            *unsigned.pointer_mut(pointer).unwrap() = value;
            assert!(!confirms_without_review(&unsigned), "{pointer}");
        }
        for (field, value) in [
            ("requires_consent", json!(true)),
            ("requires_consent", Value::Null),
            (
                "permission_additions",
                json!([{"group":"Context","key":"devices","requested":"all"}]),
            ),
        ] {
            let mut added = update.clone();
            added[field] = value;
            assert!(!confirms_without_review(&added), "{field}");
        }
    }

    #[test]
    fn an_unsigned_review_waits_for_explicit_confirmation() {
        let mut store = store();
        let _ = store.update(Message::InstallRequested(
            "org.test.Consent".into(),
            "Consent".into(),
        ));
        let consent = store.install_consent.as_ref().unwrap();
        let generation = consent.generation;
        let mut plan = signed_install_plan(consent);
        plan["operations"][0]["remote_identity"]["gpg_verify"] = json!(false);
        let _ = store.install_review_loaded(generation, Ok(plan));
        assert!(
            store
                .install_consent
                .as_ref()
                .is_some_and(|c| c.plan.is_some())
        );
        assert!(store.operations.is_empty());
        let _ = store.update(Message::InstallConsentConfirm);
        assert!(store.install_consent.is_none());
        assert_eq!(store.operations.len(), 1);
    }

    #[test]
    fn a_confirmed_review_sends_only_the_switched_off_access() {
        let mut store = store();
        let _ = store.update(Message::InstallRequested(
            "org.test.Consent".into(),
            "Consent".into(),
        ));
        let consent = store.install_consent.as_ref().unwrap();
        let generation = consent.generation;
        let mut plan = signed_install_plan(consent);
        plan["operations"][0]["metadata"]["Context"]["filesystems"] = json!("home;");
        let _ = store.install_review_loaded(generation, Ok(plan));
        let home = store
            .install_consent
            .as_ref()
            .unwrap()
            .restrictions
            .iter()
            .position(|row| row.category == "filesystems")
            .unwrap();
        let _ = store.update(Message::InstallConsentBlock(home, true));
        let consent = store.install_consent.take().unwrap();
        let blocked: Vec<_> = consent
            .restrictions
            .iter()
            .filter(|row| row.blocked)
            .map(|row| format!("{}:{}", row.category, row.value))
            .collect();
        assert_eq!(blocked, ["filesystems:home"]);
        store.install_consent = Some(consent);
        let _ = store.update(Message::InstallConsentConfirm);
        assert_eq!(store.operations.len(), 1);
    }
}

#[cfg(test)]
mod policy_settlement_tests {
    use super::*;
    #[test]
    fn late_policy_result_cannot_modify_another_or_reopened_page() {
        let (mut store, ()) = Store::boot_for_test();
        store.route = crate::Route::Detail;
        store.detail_app_id = Some("org.test.Current".into());
        store.detail_generation = 5;
        let _ = store.open_sandbox_dialog();
        store.permission_toggles =
            crate::PermissionTogglesState::Ready(vec![services::PermissionToggle {
                key: "network".into(),
                label: "Network".into(),
                category: "network".into(),
                app_default: true,
                enabled: true,
            }]);
        for (app_id, generation) in [("org.test.Other", 5), ("org.test.Current", 4)] {
            let _ = store.update(Message::OwnedPermissionMutationFinished {
                app_id: app_id.into(),
                generation,
                completion: Box::new(Message::PermissionOverrideFinished {
                    key: "network".into(),
                    attempted: true,
                    previous: false,
                    result: Err(services::PermissionActionFailure::unavailable(
                        services::PermissionAction::Write,
                    )),
                }),
            });
            assert!(store.permission_toggles()[0].enabled);
            assert!(store.permission_error().is_none());
        }
    }
}
