use super::*;
use iced::widget::column;

/// One permission, described.
pub(crate) struct PermissionItem {
    pub icon: &'static str,
    pub title: String,
    pub detail: String,
    /// Access wide enough to note: it reaches beyond the app's own files.
    pub broad: bool,
}

fn item(
    icon: &'static str,
    title: &'static str,
    detail: &'static str,
    broad: bool,
) -> PermissionItem {
    PermissionItem {
        icon,
        title: crate::i18n::label(title).to_owned(),
        detail: crate::i18n::label(detail).to_owned(),
        broad,
    }
}

fn raw(icon: &'static str, title: String, detail: String, broad: bool) -> PermissionItem {
    PermissionItem {
        icon,
        title,
        detail,
        broad,
    }
}

pub(crate) fn describe_shared(value: &str) -> PermissionItem {
    match value {
        "network" => item(
            "globe",
            "Internet",
            "Use the internet and your local network.",
            true,
        ),
        "ipc" => item(
            "share-2",
            "Shared memory with other apps",
            "Needed by X11 apps to draw efficiently.",
            false,
        ),
        other => raw("share-2", other.to_owned(), String::new(), false),
    }
}

pub(crate) fn describe_socket(value: &str) -> PermissionItem {
    match value {
        "wayland" => item("app-window", "Wayland display", "Show its windows.", false),
        "x11" => item(
            "app-window",
            "X11 display",
            "Show its windows the older way, which lets it see other X11 windows and keystrokes.",
            true,
        ),
        "fallback-x11" => item(
            "app-window",
            "X11 display when Wayland is missing",
            "Show its windows the older way, which lets it see other X11 windows and keystrokes.",
            true,
        ),
        // Direct PulseAudio access records the microphone without a portal prompt.
        "pulseaudio" => item(
            "mic",
            "Microphone and sound",
            "Play and record audio.",
            true,
        ),
        "pcsc" => item(
            "credit-card",
            "Smart cards",
            "Use smart card readers.",
            false,
        ),
        "cups" => item("printer", "Printing", "Print documents.", false),
        "ssh-auth" => item(
            "key",
            "SSH agent",
            "Use your SSH keys to sign in to servers.",
            true,
        ),
        "gpg-agent" => item(
            "key",
            "GPG agent",
            "Use your GPG keys to sign and decrypt.",
            true,
        ),
        "session-bus" => item(
            "message-square",
            "All desktop services",
            "Talk to every service on your desktop session.",
            true,
        ),
        "system-bus" => item(
            "message-square",
            "All system services",
            "Talk to every system service.",
            true,
        ),
        other => raw("cable", other.to_owned(), String::new(), false),
    }
}

pub(crate) fn describe_device(value: &str) -> PermissionItem {
    match value {
        "all" => item(
            "camera",
            "Camera and all devices",
            "Cameras, microphones, game controllers, USB devices and more.",
            true,
        ),
        "dri" => item(
            "monitor",
            "Graphics acceleration",
            "Use the graphics card.",
            false,
        ),
        "kvm" => item("cpu", "Virtualization", "Run virtual machines.", false),
        "shm" => item(
            "memory-stick",
            "Shared memory",
            "Share memory with other apps.",
            false,
        ),
        "input" => item(
            "keyboard",
            "Input devices",
            "Read keyboards, mice and game controllers directly, including what you type in other apps.",
            true,
        ),
        "usb" => item("usb", "USB devices", "Use USB devices directly.", false),
        other => raw("cpu", other.to_owned(), String::new(), false),
    }
}

pub(crate) fn describe_feature(value: &str) -> PermissionItem {
    match value {
        "devel" => item("bug", "Development tools", "Debug other programs.", true),
        "multiarch" => item(
            "cpu",
            "32-bit programs",
            "Run programs built for other architectures.",
            false,
        ),
        "bluetooth" => item("bluetooth", "Bluetooth", "Use Bluetooth devices.", false),
        "canbus" => item("cable", "CAN bus", "Use CAN bus devices.", false),
        "per-app-dev-shm" => item(
            "memory-stick",
            "Shared memory per app",
            "Keep shared memory for this app's own instances.",
            false,
        ),
        other => raw("layers", other.to_owned(), String::new(), false),
    }
}

pub(crate) fn describe_filesystem_for_app(value: &str, app_id: Option<&str>) -> PermissionItem {
    let (path, mode) = match value.rsplit_once(':') {
        Some((path, mode @ ("ro" | "rw" | "create"))) => (path, mode),
        _ => (value, "rw"),
    };
    let access = crate::i18n::label(match mode {
        "ro" => "Read only.",
        "create" => "Read and write, and create it if missing.",
        _ => "Read and write.",
    })
    .to_owned();
    let named = |icon: &'static str, title: &'static str, broad: bool| PermissionItem {
        icon,
        title: crate::i18n::label(title).to_owned(),
        detail: access.clone(),
        broad,
    };
    match path {
        "host" => named("hard-drive", "All files on this computer", true),
        "host-os" => named("hard-drive", "System programs and libraries", true),
        "host-etc" => named("hard-drive", "System settings", true),
        "home" | "~" => named("house", "Your home folder", true),
        "xdg-desktop" => named("folder", "Your Desktop folder", false),
        "xdg-documents" => named("folder", "Your Documents folder", false),
        "xdg-download" => named("folder-down", "Your Downloads folder", false),
        "xdg-music" => named("music", "Your Music folder", false),
        "xdg-pictures" => named("image", "Your Pictures folder", false),
        "xdg-videos" => named("video", "Your Videos folder", false),
        "xdg-run/pipewire-0" => PermissionItem {
            icon: "video",
            title: crate::i18n::label("Audio and video streams").to_owned(),
            detail: crate::i18n::label("Use PipeWire, for screen sharing and cameras.").to_owned(),
            broad: false,
        },
        "xdg-run/enzui" | "xdg-run/enzui/center.sock" if mode == "ro" => PermissionItem {
            icon: "layers",
            title: crate::i18n::label("Desktop integration").to_owned(),
            detail: crate::i18n::label("Connect to enzimOS desktop services.").to_owned(),
            broad: false,
        },
        "xdg-run/enzui/center.sock" => item(
            "layers",
            "Desktop integration",
            "Connect to enzimOS desktop services.",
            false,
        ),
        enzui_run if subpath_of(enzui_run, "xdg-run/enzui") => PermissionItem {
            icon: "folder",
            title: enzui_run.to_owned(),
            detail: access,
            broad: true,
        },
        enzui_state
            if mode == "ro"
                && app_id.is_some_and(|id| {
                    enzui_state == format!("~/.local/state/enzui/apps/{id}.credential.json")
                        || enzui_state == format!("xdg-state/enzui/apps/{id}.credential.json")
                }) =>
        {
            PermissionItem {
                icon: "key-round",
                title: crate::i18n::label("App integration credentials").to_owned(),
                detail: crate::i18n::label("Use app credentials for enzimOS desktop integration.")
                    .to_owned(),
                broad: false,
            }
        }
        flatpak if subpath_of(flatpak, "xdg-data/flatpak") => {
            named("layers", "Flatpak apps and their permissions", true)
        }
        autostart if subpath_of(autostart, "xdg-config/autostart") => {
            named("power", "Programs started when you sign in", true)
        }
        other => PermissionItem {
            icon: "folder",
            title: other.to_owned(),
            detail: access,
            broad: escapes_app_files(other) || subpath_of(other, "xdg-state/enzui/apps"),
        },
    }
}

fn subpath_of(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

// Desktop configuration and data can hold startup programs, launchers and other apps' overrides.
fn escapes_app_files(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with('~')
        || ["home", "xdg-config", "xdg-data"]
            .iter()
            .any(|root| subpath_of(path, root))
}

// Talking to these session services starts arbitrary programs outside the sandbox.
const HOST_COMMAND_SERVICES: &[&str] = &["org.freedesktop.Flatpak", "org.freedesktop.systemd1"];

fn runs_host_commands(name: &str) -> bool {
    HOST_COMMAND_SERVICES
        .iter()
        .any(|service| name == *service || name.starts_with(&format!("{service}.")))
}

/// One D-Bus name an app may talk to or own, as its own row.
pub(crate) fn describe_bus_name(name: &str, policy: &str, system: bool) -> PermissionItem {
    if policy == "talk" {
        match name {
            "org.freedesktop.Notifications" | "org.gtk.Notifications" => {
                return item("bell", "Notifications", "Show notifications.", false);
            }
            "org.freedesktop.Avahi" if system => {
                return raw(
                    "network",
                    crate::i18n::label("Find devices on your network").into(),
                    crate::i18n::label("System services").into(),
                    true,
                );
            }
            "org.freedesktop.GeoClue2" | "org.freedesktop.Geoclue" => {
                return item("map-pin", "Location", "Find your location.", false);
            }
            _ => {}
        }
    }
    if !system && name == "org.a11y.Bus" && matches!(policy, "talk" | "see") {
        return PermissionItem {
            icon: "accessibility",
            title: crate::i18n::label("Accessibility services").to_owned(),
            detail: crate::i18n::label("Work with screen readers and assistive tools.").to_owned(),
            broad: false,
        };
    }
    if !system && name == "org.a11y.Bus" && policy == "own" {
        return raw(
            "message-square",
            format!("{name} ({})", crate::i18n::label("provides it")),
            crate::i18n::label("Desktop services").to_owned(),
            true,
        );
    }
    let line = match policy {
        "own" => format!("{name} ({})", crate::i18n::label("provides it")),
        _ => name.to_owned(),
    };
    if !system && policy != "see" && runs_host_commands(name) {
        let detail =
            crate::i18n::label("Start any program on this computer without the sandbox's limits.");
        return raw(
            "terminal",
            crate::i18n::label("Programs outside the sandbox").to_owned(),
            format!("{detail}\n{line}"),
            true,
        );
    }
    let detail = if system {
        crate::i18n::label("System services")
    } else {
        crate::i18n::label("Desktop services")
    };
    raw(
        "message-square",
        line,
        detail.to_owned(),
        system || name.contains('*'),
    )
}

/// One environment variable the app's metadata sets.
pub(crate) fn describe_environment(name: &str, value: &str) -> PermissionItem {
    let title = if name == "FONTCONFIG_FILE" {
        "Font settings"
    } else {
        "Startup option"
    };
    raw(
        "layers",
        crate::i18n::text(title),
        format!("{name}={value}"),
        false,
    )
}

pub(super) fn permission_list<'a>(store: &Store, width: Option<f32>) -> Element<'a, Message> {
    let app = store.detail_app_id_ref().unwrap_or("");
    let checked = store
        .shared_permission_snapshot
        .as_ref()
        .filter(|s| store.is_installed(app) && s["subject"]["app_id"] == app)
        .map(Box::as_ref);
    let mut rows = if let Some(snapshot) = checked {
        crate::services::installed_rows(snapshot)
    } else if let Some(perms) = store.detail_permissions() {
        crate::install_consent::permission_rows(perms, app, &Default::default())
    } else {
        return chrome::muted_line(crate::i18n::label("Permission metadata is unavailable."));
    };
    rows.sort_by_key(|r| !r.broad);
    let control = |item: &crate::install_consent::Restriction| -> Option<Element<'a, Message>> {
        checked.as_ref()?;
        let key = item.key();
        let toggle = store.permission_toggles().iter().find(|t| t.key == key)?;
        item.blockable.then(|| {
            enzui_widgets::switch::switch(toggle.enabled, move |enabled| {
                Message::TogglePermission(key.clone(), enabled)
            })
            .label(item.accessible_name())
            .into()
        })
    };
    if rows.is_empty() {
        return chrome::muted_line(crate::i18n::label("No sandbox exceptions declared"));
    }
    let mut list = column![].spacing(16).width(Length::Fill);
    if checked.is_none() && store.is_installed(app) {
        list = list.push(chrome::muted_line(crate::i18n::label(
            "Declared permissions only",
        )));
    }
    if let Some(width) = width {
        let visible: Vec<_> = rows.iter().filter(|r| r.visible()).collect();
        let columns = if width < 560.0 {
            1
        } else if width < 840.0 {
            2
        } else {
            3
        };
        for chunk in visible.chunks(columns) {
            let mut cells = row![].spacing(28);
            for item in chunk {
                let text = column![
                    enz_text(item.title.clone()).weight(iced::font::Weight::Medium),
                    enz_text(item.detail.clone())
                        .size(TextSize::Footnote)
                        .tone(TextTone::Muted)
                ]
                .spacing(1)
                .width(Length::Fill);
                cells = cells.push(
                    row![crate::install_consent::permission_icon(item.icon), text]
                        .extend(control(item))
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .width(Length::Fill),
                );
            }
            for _ in chunk.len()..columns {
                cells = cells.push(Space::new().width(Length::Fill));
            }
            list = list.push(cells);
        }
    } else {
        for item in rows {
            list = list.push(item.line(control(&item), true));
        }
    }
    if checked.is_some() {
        list = list.push(chrome::muted_line(crate::i18n::label(
            "Changes take effect next time the app opens.",
        )));
    }
    if let Some(error) = store.permission_error() {
        list = list.push(
            enz_text(error.to_owned())
                .size(TextSize::Footnote)
                .color_resolved(|t| crate::theme::palette(t).danger),
        );
    }
    list.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Permissions;

    fn perms(build: impl FnOnce(&mut Permissions)) -> Permissions {
        let mut perms = Permissions::default();
        build(&mut perms);
        perms
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn broad_flags(perms: &Permissions) -> Vec<bool> {
        crate::install_consent::permission_rows(perms, "", &Default::default())
            .into_iter()
            .map(|item| item.broad)
            .collect()
    }

    #[test]
    fn access_that_can_leave_the_sandbox_is_broad() {
        for filesystem in [
            "~/.ssh",
            "~/.bashrc:ro",
            "home/Projects",
            "xdg-config",
            "xdg-config/autostart:create",
            "xdg-config/systemd",
            "xdg-data/flatpak/overrides",
            "xdg-data/applications",
            "/etc",
        ] {
            let p = perms(|p| p.filesystems = strings(&[filesystem]));
            assert_eq!(broad_flags(&p), [true], "{filesystem}");
        }
        for device in ["all", "input"] {
            let p = perms(|p| p.devices = strings(&[device]));
            assert_eq!(broad_flags(&p), [true], "{device}");
        }
        for socket in ["pulseaudio", "x11", "session-bus", "system-bus", "ssh-auth"] {
            let p = perms(|p| p.sockets = strings(&[socket]));
            assert_eq!(broad_flags(&p), [true], "{socket}");
        }
        for policy in [
            "org.freedesktop.Flatpak = talk",
            "org.freedesktop.systemd1 = talk",
            "org.freedesktop.* = talk",
        ] {
            let p = perms(|p| p.session_bus = strings(&[policy]));
            assert_eq!(broad_flags(&p), [true], "{policy}");
        }
    }

    #[test]
    fn enzui_integration_and_a11y_only_match_exact_safe_forms() {
        let app = Some("dev.enzim.Weather");
        for safe in [
            describe_filesystem_for_app(
                "~/.local/state/enzui/apps/dev.enzim.Weather.credential.json:ro",
                app,
            ),
            describe_filesystem_for_app(
                "xdg-state/enzui/apps/dev.enzim.Weather.credential.json:ro",
                app,
            ),
            describe_filesystem_for_app("xdg-run/enzui:ro", app),
            describe_bus_name("org.a11y.Bus", "talk", false),
            describe_bus_name("org.a11y.Bus", "see", false),
        ] {
            assert!(!safe.broad, "expected non-broad for {}", safe.title);
            assert!(
                !safe.title.contains("xdg-run")
                    && !safe.title.contains(".credential.json")
                    && !safe.title.contains("org.a11y.Bus"),
                "expected friendly title, got {}",
                safe.title
            );
        }

        for (raw_fs, expected_substr) in [
            ("~/.local/state/enzui/apps:ro", "enzui/apps"),
            (
                "~/.local/state/enzui/apps/dev.enzim.Other.credential.json:ro",
                "Other.credential.json",
            ),
            (
                "~/.local/state/enzui/apps/dev.enzim.Weather.credential.json:rw",
                "Weather.credential.json",
            ),
            (
                "~/.local/state/enzui/apps/dev.enzim.Weather.credential.json:create",
                "Weather.credential.json",
            ),
            (
                "~/.local/state/enzui/apps/dev.enzim.Weather.credential.json",
                "Weather.credential.json",
            ),
            ("xdg-run/enzui:rw", "xdg-run/enzui"),
            ("xdg-run/enzui:create", "xdg-run/enzui"),
            ("xdg-run/enzui", "xdg-run/enzui"),
            ("xdg-run/enzui/extra:ro", "xdg-run/enzui/extra"),
        ] {
            let item = describe_filesystem_for_app(raw_fs, app);
            assert!(item.broad, "expected broad for {raw_fs}");
            assert!(
                item.title.contains(expected_substr),
                "expected raw path {expected_substr} in title, got {}",
                item.title
            );
        }

        let own_a11y = describe_bus_name("org.a11y.Bus", "own", false);
        assert!(own_a11y.broad, "expected broad for org.a11y.Bus=own");
        assert!(own_a11y.title.contains("org.a11y.Bus"));
    }
}
