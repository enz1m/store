//! Install and uninstall lifecycle: the action slot, progress, and navigation.

use super::*;

#[test]
fn exact_attempt_cancel_signals_once_and_stays_visible_until_terminal_settlement() {
    let mut store = browse_store();
    drop(store.update(Message::Navigate(Route::Library)));
    let id = OperationId::new("org.test.Hero", 42);
    let cancellation = crate::services::OperationCancellation::default();
    store.operations.push(OperationState::attempt(
        id.app_id.clone(),
        "HeroApp",
        OpKind::Install,
        id.attempt,
    ));
    store
        .operation_cancels
        .insert(id.clone(), cancellation.clone());

    let before = nodes(&store);
    let cancel_before = before
        .iter()
        .find(|node| node.semantics.label.as_deref() == Some("Cancel installing HeroApp"))
        .unwrap_or_else(|| {
            panic!(
                "a live operation exposes its exact Cancel action; labels: {:?}",
                labels(&before)
            )
        });
    assert!(!cancel_before.semantics.disabled);

    drop(
        store.update(Message::CancelOperationRequested(OperationId::new(
            id.app_id.clone(),
            id.attempt - 1,
        ))),
    );
    assert!(!cancellation.is_cancelled_for_bridge());
    assert_eq!(store.operations[0].cancel, CancelState::Idle);

    drop(store.update(Message::CancelOperationRequested(id.clone())));
    assert!(cancellation.is_cancelled_for_bridge());
    assert_eq!(store.operations[0].cancel, CancelState::Cancelling);
    assert_eq!(store.operations[0].message, crate::CANCELLING_MESSAGE);
    let cancelling = nodes(&store);
    let cancel_after = cancelling
        .iter()
        .find(|node| node.semantics.label.as_deref() == Some("Cancel installing HeroApp"))
        .expect("Cancel remains visible while the process group settles");
    assert!(cancel_after.semantics.disabled);

    drop(store.update(Message::CancelOperationRequested(id.clone())));
    assert_eq!(store.operations[0].cancel, CancelState::Cancelling);
    drop(
        store.update(Message::OperationEvent(crate::flatpak::OpEvent::Finished {
            id: id.clone(),
            terminal: crate::flatpak::OperationTerminal::Cancelled,
        })),
    );
    assert!(store.operations[0].finished);
    assert_eq!(store.operations[0].cancel, CancelState::Cancelled);
    assert!(store.operations[0].progress < 1.0);
    assert!(!store.operation_cancels.contains_key(&id));
    assert_eq!(
        nodes(&store)
            .iter()
            .filter(|node| node.semantics.label.as_deref() == Some("Cancel installing HeroApp"))
            .count(),
        0
    );
}

#[test]
fn uninstall_confirm_offers_opt_in_delete_data_and_passes_flag_only_when_checked() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::test_scratch::path("uninstall-delete-data");
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let log_path = dir.join("invocations.log");
    let fake_flatpak = dir.join("fake-flatpak");
    std::fs::write(
        &fake_flatpak,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = list ]; then printf 'org.test.Hero\\tHeroApp\\t1\\tstable\\tflathub\\t1 MB\\tuser\\tHero\\tx86_64\\tabc\\n'; fi\nexit 0\n",
            log_path.display()
        ),
    )
    .expect("write fake flatpak");
    std::fs::set_permissions(&fake_flatpak, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake flatpak");

    let run_uninstall = |check_delete_data: bool| -> String {
        let _ = std::fs::remove_file(&log_path);
        let mut s = browse_store();
        s.flatpak_program = fake_flatpak.clone();
        let mut installed = installed_user("org.test.Hero", "HeroApp");
        installed.deployed_arch = "x86_64".into();
        installed.branch = "stable".into();
        let _ = s.update(Message::InstalledLoaded(Ok(vec![installed])));
        let _ = s.update(Message::UninstallConfirmRequested(
            "org.test.Hero".into(),
            "HeroApp".into(),
        ));
        assert!(
            !s.confirm_state.is_checked(),
            "app-data deletion must default to unchecked"
        );
        let _ = s.update(Message::UninstallChecked(s.uninstall_check, Ok(false)));
        let before_nodes = nodes(&s);
        assert_eq!(
            role_count(&before_nodes, Role::RadioButton, "Keep app data"),
            1,
            "confirm dialog must present the Keep app data choice"
        );
        assert_eq!(
            role_count(&before_nodes, Role::RadioButton, "Delete app data"),
            1,
            "confirm dialog must present the Delete app data choice"
        );
        assert!(
            crate::catalog_tests::render_finds(&s, "Your app data stays"),
            "default dialog must explain that settings and data are kept"
        );

        if check_delete_data {
            let _ = s.update(Message::UninstallConfirmEvent(
                enzui_widgets::confirm_dialog::ConfirmDialogEvent::CheckboxToggled(true),
            ));
            assert!(s.confirm_state.is_checked());
            assert!(
                crate::catalog_tests::render_finds(&s, "deletes your app data"),
                "delete-data choice must explain what is permanently deleted"
            );
        }

        let op_task = s.update(Message::UninstallConfirmEvent(
            enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(
                enzui_core::modal::DismissCause::DefaultAction,
            ),
        ));
        if let Some(mut stream) = iced_test::runtime::task::into_stream(op_task) {
            use iced::futures::StreamExt as _;
            iced_test::futures::futures::executor::block_on(async {
                while let Some(action) = stream.next().await {
                    if let iced_test::runtime::Action::Output(message) = action {
                        let _ = s.update(message);
                    }
                }
            });
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let _ = s.update(Message::OperationPoll);
            if s.operation_completions.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            s.operation_completions.is_empty(),
            "uninstall worker should finish within the test deadline"
        );
        std::fs::read_to_string(&log_path).expect("read fake flatpak invocation log")
    };

    let keep_log = run_uninstall(false);
    let keep_line = keep_log
        .lines()
        .find(|line| line.starts_with("uninstall --user -y"))
        .expect("uninstall invocation logged");
    assert!(
        !keep_line.contains("--delete-data"),
        "unchecked removal must not pass --delete-data: {keep_line}"
    );

    let delete_log = run_uninstall(true);
    let delete_line = delete_log
        .lines()
        .find(|line| line.starts_with("uninstall --user -y"))
        .expect("uninstall invocation logged");
    assert!(
        delete_line.contains("--delete-data -- app/org.test.Hero/x86_64/stable"),
        "checked removal must pass --delete-data: {delete_line}"
    );
}

#[test]
fn uninstall_confirm_resets_checkbox_after_cancel_and_omits_it_when_system_copy_survives() {
    let mut s = browse_store();
    let _ = s.update(Message::InstalledLoaded(Ok(vec![installed_user(
        "org.test.Hero",
        "HeroApp",
    )])));
    let _ = s.update(Message::UninstallConfirmRequested(
        "org.test.Hero".into(),
        "HeroApp".into(),
    ));
    let _ = s.update(Message::UninstallConfirmEvent(
        enzui_widgets::confirm_dialog::ConfirmDialogEvent::CheckboxToggled(true),
    ));
    assert!(s.confirm_state.is_checked());
    let _ = s.update(Message::UninstallConfirmEvent(
        enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(
            enzui_core::modal::DismissCause::CancelAction,
        ),
    ));
    let _ = s.update(Message::UninstallConfirmRequested(
        "org.test.Hero".into(),
        "HeroApp".into(),
    ));
    assert!(
        !s.confirm_state.is_checked(),
        "reopening Remove after Keep must reset the checkbox to unchecked"
    );

    let mut dual = browse_store();
    let mut system_copy = installed_user("org.test.Hero", "HeroApp");
    system_copy.install_scope = crate::services::InstallScope::System;
    let _ = dual.update(Message::InstalledLoaded(Ok(vec![
        installed_user("org.test.Hero", "HeroApp"),
        system_copy,
    ])));
    let _ = dual.update(Message::UninstallConfirmRequested(
        "org.test.Hero".into(),
        "HeroApp".into(),
    ));
    assert!(
        dual.confirm_state.checkbox().is_none(),
        "dual-installed app removal must not offer deleting shared app data"
    );
}

// Test mutations resolve to NO_FLATPAK_PROGRAM so no test can invoke host Flatpak.
