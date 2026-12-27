use crate::install_consent::{Consent, Restriction, restrictions};
use crate::{Message, Route, Store, bounded_image, model::OpKind, services};
use enzui_core::semantics::HeadingLevel;
use enzui_widgets::capped_dialog_body::CappedDialogBody;
use enzui_widgets::disclosure::enz_disclosure;
use enzui_widgets::divider::enz_divider;
use enzui_widgets::enz_text::{TextSize, TextTone, enz_text};
use enzui_widgets::icon::enz_icon;
use enzui_widgets::modal_host::{ModalFocusLifecycle, enz_modal_host};
use enzui_widgets::modal_surface::{ModalSurfaceTokens, enz_modal_surface};
use enzui_widgets::scroll_view::{Axis, enz_scroll_view};
use enzui_widgets::surface::{SurfaceTone, enz_surface};
use enzui_widgets::switch::switch;
use enzui_widgets::tab_pill::{TabListWidth, enz_tab_list};
use enzui_widgets::{ButtonKind, ButtonSize, enz_button};
use iced::widget::{Column, Space, column, row};
use iced::{Element, Length, Size, Task};
use serde_json::json;

pub(crate) fn option() -> Option<u8> {
    if std::env::var("ENZUI_FIXTURE").as_deref() != Ok("1") {
        return None;
    }
    std::env::var("STORE_PERMISSION_MOCKUP").ok()?.parse().ok()
}

pub(crate) fn stage(store: &mut Store) -> Task<Message> {
    let app_id = "dev.enzim.Studio";
    let icon_image = bounded_image::decode_local_svg_icon(
        include_bytes!("../assets/studio-fixture.svg"),
        &|| false,
    )
    .map(bounded_image::RenderImage::Remote);
    store.enzimos_apps.push(services::AppEntry {
        id: app_id.into(),
        name: "Studio".into(),
        summary: "Record and edit screen demonstrations".into(),
        description: "Capture a screen or window, then edit the recording with zooms, captions and a voice-over.".into(),
        license: "MIT".into(),
        publisher: "enzUI contributors".into(),
        origin: services::ENZIM_REPOSITORY.origin.into(),
        from_enzimos: true,
        icon_image,
        ..Default::default()
    });
    store.route = Route::Detail;
    store.detail_app_id = Some(app_id.into());
    store.detail_origin = services::ENZIM_REPOSITORY.origin.into();
    store.screenshots.clear();
    let plan = json!({
        "action": "install",
        "remote": { "name": "enzim", "gpg_verify": true },
        "operations": [{
            "ref": "app/dev.enzim.Studio/x86_64/stable",
            "remote_identity": { "gpg_verify": true },
            "metadata": {
                "Context": {
                    "sockets": "wayland;pulseaudio;",
                    "devices": "dri;",
                    "filesystems": "xdg-videos/Studio:create;xdg-run/enzui/center.sock:ro;~/.local/state/enzui/apps/dev.enzim.Studio.credential.json:ro;"
                },
                "Session Bus Policy": {
                    "dev.enzim.AI1": "talk",
                    "org.a11y.Bus": "talk",
                    "dev.enzim.Settings": "talk",
                    "org.kde.StatusNotifierWatcher": "talk"
                },
                "Environment": { "MALLOC_MMAP_THRESHOLD_": "131072" }
            }
        }],
        "override_sources": []
    });
    let (focus, op) = ModalFocusLifecycle::open::<Message>("store-install-consent", None);
    store.install_consent = Some(Consent {
        generation: 1,
        kind: OpKind::Install,
        app_id: app_id.into(),
        name: "Studio".into(),
        remote: "enzim".into(),
        source_url: None,
        target: Default::default(),
        cancellation: Default::default(),
        focus,
        restrictions: restrictions(&plan, app_id),
        plan: Some(plan),
        error: None,
        details: false,
        system: false,
        direct: false,
    });
    iced::advanced::widget::operate(op)
}

type View<'a> = Element<'a, Message>;

fn copy(permission: &Restriction) -> (&str, &str, bool) {
    match permission.value.as_str() {
        "pulseaudio" => ("Sound", "Play and record audio.", true),
        "xdg-videos/Studio" => (
            "Studio video folder",
            "Read and save files in Videos/Studio.",
            true,
        ),
        "dev.enzim.AI1=talk" => (
            "Automatic captions",
            "Turn speech into captions on this device.",
            true,
        ),
        "org.a11y.Bus=talk" => (
            "Accessibility",
            "Work with screen readers and assistive tools.",
            true,
        ),
        "wayland" => ("Window display", "Show Studio’s windows.", false),
        "dri" => (
            "Graphics acceleration",
            "Use the graphics card to draw previews.",
            false,
        ),
        "xdg-run/enzui/center.sock" => (
            "Activity updates",
            "Connect to the desktop activity service.",
            false,
        ),
        "dev.enzim.Settings=talk" => (
            "Desktop settings",
            "Read system appearance preferences.",
            false,
        ),
        "org.kde.StatusNotifierWatcher=talk" => (
            "Tray integration",
            "Show an indicator in the system tray.",
            false,
        ),
        "MALLOC_MMAP_THRESHOLD_" => (
            "Memory allocation setting",
            "Set MALLOC_MMAP_THRESHOLD_ to 131072.",
            false,
        ),
        _ => (&permission.title, &permission.detail, false),
    }
}

fn caption(text: impl Into<String>) -> enzui_widgets::enz_text::EnzText {
    enz_text(text.into())
        .size(TextSize::Footnote)
        .tone(TextTone::Muted)
}

fn heading(text: &'static str) -> enzui_widgets::enz_text::EnzText {
    enz_text(text)
        .size(TextSize::Body)
        .weight(iced::font::Weight::Semibold)
        .heading(HeadingLevel::Section)
}

fn permission_switch(index: usize, permission: &Restriction) -> View<'static> {
    switch(!permission.blocked, move |allowed| {
        Message::InstallConsentBlock(index, !allowed)
    })
    .label(copy(permission).0.to_owned())
    .into()
}

fn permission_row<'a>(index: usize, permission: &'a Restriction, compact: bool) -> View<'a> {
    let (name, detail, _) = copy(permission);
    let broad = permission.broad;
    let icon = enz_icon(permission.icon)
        .size(15.0)
        .tint_resolved(move |theme| {
            let palette = crate::theme::palette(theme);
            if broad {
                palette.warning
            } else {
                palette.text_muted
            }
        })
        .into_element();
    let label = enz_text(name)
        .size(TextSize::Body)
        .weight(iced::font::Weight::Medium);
    let toggle = permission_switch(index, permission);
    if compact {
        enz_surface(
            column![
                row![icon, Space::new().width(Length::Fill), toggle]
                    .align_y(iced::Alignment::Center),
                label,
                caption(detail),
            ]
            .spacing(4),
        )
        .padding(10)
        .radius(8.0)
        .tone(SurfaceTone::SurfaceAlt)
        .fill_width()
        .into_element()
    } else {
        row![
            icon,
            column![label, caption(detail)]
                .width(Length::Fill)
                .spacing(1),
            toggle,
        ]
        .spacing(10)
        .padding([6, 9])
        .align_y(iced::Alignment::Center)
        .into()
    }
}

fn list<'a>(items: &[(usize, &'a Restriction)]) -> View<'a> {
    let mut group = Column::new().width(Length::Fill).padding([2, 0]);
    for &(index, permission) in items {
        group = group.push(permission_row(index, permission, false));
    }
    enz_surface(group)
        .tone(SurfaceTone::SurfaceAlt)
        .radius(8.0)
        .fill_width()
        .into_element()
}

fn grid<'a>(items: &[(usize, &'a Restriction)]) -> View<'a> {
    let mut grid = Column::new().width(Length::Fill).spacing(8);
    for pair in items.chunks(2) {
        let mut line = row![].spacing(8).width(Length::Fill);
        for &(index, permission) in pair {
            line = line.push(permission_row(index, permission, true));
        }
        grid = grid.push(line);
    }
    grid.into()
}

fn action(label: &'static str, icon: &'static str) -> View<'static> {
    enz_button(label, Message::InstallConsentDetails)
        .icon(icon)
        .kind(ButtonKind::Secondary)
        .size(ButtonSize::Md)
        .into()
}

pub(crate) fn view<'a>(store: &'a Store, size: Size, background: View<'a>, option: u8) -> View<'a> {
    let consent = store.install_consent.as_ref().expect("active consent");
    let (everyday, technical): (Vec<_>, Vec<_>) = consent
        .restrictions
        .iter()
        .enumerate()
        .partition(|(_, permission)| copy(permission).2);
    let count = technical.len();
    let open = consent.details;
    let wide = option == 4 && open && size.width >= 760.0;
    let subpage = open && (option == 5 || option == 4 && !wide);
    let title = if subpage {
        "Advanced permissions"
    } else {
        "Install Studio?"
    };
    let header = column![
        enz_text(title)
            .size(TextSize::Headline)
            .weight(iced::font::Weight::Semibold)
            .heading(HeadingLevel::Page),
        caption(if subpage {
            "Studio · enzim"
        } else {
            "enzim · 1 package"
        }),
    ]
    .spacing(3);

    let notice = row![
        enz_icon("status.warning")
            .size(15.0)
            .tint_resolved(|theme| crate::theme::palette(theme).warning)
            .into_element(),
        caption("Sound and desktop activity access can reach outside Studio’s sandbox."),
    ]
    .spacing(7)
    .align_y(iced::Alignment::Center);
    let instructions = caption("Turn off any access you want to block.");
    let mut body = column![].spacing(10).width(Length::Fill);
    match option {
        1 => {
            body = body.push(notice).push(instructions).push(list(&everyday));
            body = body.push(enz_divider().into_element());
            body = body.push(
                enz_disclosure(format!("Advanced ({count})"), open, |_| {
                    Message::InstallConsentDetails
                })
                .into_element(),
            );
            if open {
                body = body.push(list(&technical));
            }
        }
        2 => {
            let advanced = open.then(|| {
                column![
                    heading("Advanced permissions"),
                    enz_scroll_view(list(&technical))
                        .axis(Axis::Vertical)
                        .width(Length::Fill)
                        .height(Length::Fixed((size.height - 224.0).clamp(160.0, 352.0))),
                ]
                .spacing(8)
                .into()
            });
            let popover = enzui_widgets::popover::enz_popover(
                action("Advanced", "sliders-horizontal"),
                advanced,
                || Message::InstallConsentMockupTab(false),
            )
            .alignment(enzui_core::placement::Alignment::End)
            .label("Advanced permissions")
            .width((size.width - 80.0).clamp(255.0, 380.0))
            .into_element();
            let header = row![
                heading("App access"),
                Space::new().width(Length::Fill),
                popover
            ]
            .align_y(iced::Alignment::Center);
            body = body.push(header).push(notice).push(instructions);
            body = body.push(if size.width >= 470.0 {
                grid(&everyday)
            } else {
                list(&everyday)
            });
        }
        3 => {
            let tabs = enz_tab_list(["App access", "Advanced"], usize::from(open), |tab| {
                Message::InstallConsentMockupTab(tab == 1)
            })
            .aria_label("App permissions")
            .width_policy(TabListWidth::Fill)
            .into_element();
            body = body.push(
                enz_surface(tabs)
                    .tone(SurfaceTone::SurfaceAlt)
                    .radius(15.0)
                    .padding(3)
                    .fill_width()
                    .into_element(),
            );
            body = body.push(notice).push(instructions);
            body = body.push(if open {
                list(&technical)
            } else {
                list(&everyday)
            });
        }
        4 if wide => {
            let left = column![heading("App access"), notice, instructions, list(&everyday)]
                .spacing(8)
                .width(Length::FillPortion(45));
            let right = column![
                row![
                    heading("Advanced permissions"),
                    Space::new().width(Length::Fill),
                    action("Hide", "panel-right-close"),
                ]
                .align_y(iced::Alignment::Center),
                list(&technical),
            ]
            .width(Length::FillPortion(55))
            .spacing(8);
            body = body.push(row![left, right].spacing(16));
        }
        _ if subpage => {
            body = body.push(notice).push(instructions);
            let (system, integration): (Vec<_>, Vec<_>) =
                technical.iter().copied().partition(|(_, permission)| {
                    matches!(
                        permission.value.as_str(),
                        "wayland" | "dri" | "MALLOC_MMAP_THRESHOLD_"
                    )
                });
            body = body
                .push(heading("Display and performance"))
                .push(list(&system));
            body = body
                .push(heading("Desktop integration"))
                .push(list(&integration));
        }
        _ => {
            body = body.push(notice).push(instructions).push(list(&everyday));
            if option == 5 {
                body = body.push(enz_divider().into_element()).push(
                    row![
                        caption(format!("{count} system and desktop integration settings")),
                        Space::new().width(Length::Fill),
                        action("Advanced", "chevron-right"),
                    ]
                    .align_y(iced::Alignment::Center),
                );
            }
        }
    }

    let actions: View<'_> = if subpage {
        row![
            enz_button("Back to app access", Message::InstallConsentDetails)
                .icon("chevron-left")
                .kind(ButtonKind::Quiet)
                .size(ButtonSize::Md),
            Space::new().width(Length::Fill),
            enz_button("Done", Message::InstallConsentDetails)
                .kind(ButtonKind::Accent)
                .size(ButtonSize::Md),
        ]
        .spacing(8)
        .into()
    } else {
        let advanced = if option == 4 && !wide {
            action("Advanced", "panel-right-open")
        } else {
            Space::new().into()
        };
        row![
            advanced,
            Space::new().width(Length::Fill),
            enz_button("Cancel", Message::InstallConsentCancel)
                .kind(ButtonKind::Quiet)
                .size(ButtonSize::Md),
            enz_button("Install", Message::InstallConsentConfirm)
                .icon("download")
                .kind(ButtonKind::Accent)
                .size(ButtonSize::Md),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into()
    };

    let theme = store.theme_ref();
    let stack = CappedDialogBody::new(
        vec![header.into()],
        enz_scroll_view(body)
            .axis(Axis::Vertical)
            .width(Length::Fill)
            .height(Length::Shrink),
        vec![actions],
        12.0,
        (size.height - 44.0).max(190.0),
    );
    let surface = enz_modal_surface(stack.into())
        .padding(theme.spacing.md())
        .width(Length::Fixed(
            (size.width - 36.0).clamp(240.0, if wide { 780.0 } else { 520.0 }),
        ))
        .tokens(ModalSurfaceTokens::from_palette(&theme.palette))
        .into_element();
    enz_modal_host(background, Some(surface), Message::InstallConsentHost)
        .scoped_to(&consent.focus)
        .label("Installation permissions")
        .into_element()
}
