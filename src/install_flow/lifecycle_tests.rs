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
fn mutation_lifecycle_worker_panic_becomes_terminal_after_owner_reclaims_slot() {
    let mut store = browse_store();
    let id = OperationId::new("org.test.Panic", 1);
    store.operations.push(OperationState::attempt(
        id.app_id.clone(),
        "Panic",
        OpKind::Install,
        id.attempt,
    ));
    store.operation_cancels.insert(
        id.clone(),
        crate::services::OperationCancellation::default(),
    );
    struct ExitOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for ExitOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }
    let worker_exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exit = ExitOnDrop(std::sync::Arc::clone(&worker_exited));
    let completion =
        store
            .mutation_owner
            .submit(id.attempt, move |_| -> crate::flatpak::OperationTerminal {
                let _exit = exit;
                panic!("forced mutation worker panic")
            });
    store.operation_completions.insert(
        id.clone(),
        crate::OperationCompletion {
            task: Box::pin(completion),
            progress_drained: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            worker_exited,
        },
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while store.in_flight_operation(&id).is_some() {
        drop(store.update(Message::OperationPoll));
        assert!(
            std::time::Instant::now() < deadline,
            "panicking mutation attempt did not settle within the bounded wait"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let operation = store
        .operations
        .iter()
        .find(|operation| operation.app_id == id.app_id && operation.attempt == id.attempt)
        .expect("panicking attempt remains visible");
    assert!(operation.finished);
    assert_eq!(operation.message, "Failed");
    assert!(
        operation
            .error
            .as_deref()
            .is_some_and(|error| error.contains("ended unexpectedly"))
    );
    assert!(!store.operation_cancels.contains_key(&id));
    assert!(!store.operation_completions.contains_key(&id));
    while store.mutation_owner.dispatcher().snapshot().live() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "panicking mutation owner did not reclaim the exact worker slot"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn a_completed_uninstall_lets_the_catalogue_offer_install_again() {
    let mut s = browse_store();
    let _ = s.update(Message::InstalledLoaded(Ok(vec![installed_user(
        "org.test.Hero",
        "HeroApp",
    )])));
    s.refresh_projection();
    assert_eq!(
        role_count(&nodes(&s), Role::Button, "Install HeroApp"),
        0,
        "an installed app must not be offered for install"
    );

    let _ = s.update(Message::UninstallConfirmRequested(
        "org.test.Hero".into(),
        "HeroApp".into(),
    ));
    let _ = s.update(Message::UninstallConfirmEvent(
        enzui_widgets::confirm_dialog::ConfirmDialogEvent::Resolved(
            enzui_core::modal::DismissCause::DefaultAction,
        ),
    ));
    let _ = s.update(Message::OperationEvent(crate::flatpak::OpEvent::Finished {
        id: current_operation_id(&s, "org.test.Hero"),
        terminal: crate::flatpak::OperationTerminal::Succeeded,
    }));
    s.refresh_projection();

    assert!(
        !s.is_installed("org.test.Hero"),
        "a completed uninstall must drop the app from the installed list"
    );
    let ns = nodes(&s);
    assert_eq!(
        role_count(&ns, Role::Button, "Install HeroApp"),
        1,
        "the catalogue row must offer install again once the app is gone; \
         labels: {:?}",
        labels(&ns)
    );
}

#[test]
fn uninstall_args_include_delete_data_only_when_selected() {
    let keep = crate::services::uninstall_args(
        "org.test.Hero",
        crate::services::MutationScope::USER,
        false,
    )
    .expect("valid keep-data uninstall args");
    assert_eq!(keep, ["uninstall", "--user", "-y", "--", "org.test.Hero"]);

    let delete = crate::services::uninstall_args(
        "org.test.Hero",
        crate::services::MutationScope::USER,
        true,
    )
    .expect("valid delete-data uninstall args");
    assert_eq!(
        delete,
        [
            "uninstall",
            "--user",
            "-y",
            "--delete-data",
            "--",
            "org.test.Hero"
        ]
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
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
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
        let _ = s.update(Message::InstalledLoaded(Ok(vec![installed_user(
            "org.test.Hero",
            "HeroApp",
        )])));
        let _ = s.update(Message::UninstallConfirmRequested(
            "org.test.Hero".into(),
            "HeroApp".into(),
        ));
        assert!(
            !s.confirm_state.is_checked(),
            "app-data deletion must default to unchecked"
        );
        let before_nodes = nodes(&s);
        assert_eq!(
            role_count(&before_nodes, Role::CheckBox, "Also delete app data"),
            1,
            "confirm dialog must present the opt-in delete-data checkbox"
        );
        assert!(
            crate::catalog_tests::render_finds(
                &s,
                "settings and data in your home folder are kept"
            ),
            "unchecked dialog must explain that settings and data are kept"
        );

        if check_delete_data {
            let _ = s.update(Message::UninstallConfirmEvent(
                enzui_widgets::confirm_dialog::ConfirmDialogEvent::CheckboxToggled(true),
            ));
            assert!(s.confirm_state.is_checked());
            assert!(
                crate::catalog_tests::render_finds(&s, "permanently deletes")
                    && crate::catalog_tests::render_finds(&s, "home folder"),
                "checked dialog must explain what is permanently deleted"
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
        delete_line.contains("--delete-data -- org.test.Hero"),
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

#[test]
fn failed_install_toast_offers_retry_that_restarts_install() {
    let mut s = browse_store();
    s.remotes = vec![RemoteInfo {
        name: "flathub".into(),
        title: "Flathub".into(),
        url: "https://dl.flathub.org/repo/".into(),
        options: "user".into(),
    }];
    s.remotes_load = RemoteLoad::Loaded;
    let id = crate::model::OperationId::new("org.test.Hero", 1);
    s.operations.push(OperationState::attempt(
        "org.test.Hero",
        "HeroApp",
        OpKind::Install,
        1,
    ));
    let _ = s.update(Message::OperationEvent(crate::flatpak::OpEvent::Finished {
        id,
        terminal: crate::flatpak::OperationTerminal::Failed(
            "The download stopped making progress. Check your network connection and try again."
                .into(),
        ),
    }));

    assert_eq!(s.toasted_failures.len(), 1);
    let toast_id = s.toasted_failures[0].3;
    let toast_nodes = nodes(&s);
    assert!(
        toast_nodes.iter().any(|n| {
            n.semantics
                .label
                .as_deref()
                .is_some_and(|l| l.contains("Couldn’t install HeroApp"))
        }),
        "failure toast must show localized install failure title; labels: {:?}",
        labels(&toast_nodes)
    );
    assert!(
        crate::catalog_tests::render_finds(&s, "The download stopped making progress"),
        "failure toast must show stall explanation"
    );
    assert_eq!(
        role_count(&toast_nodes, Role::Button, "Retry"),
        1,
        "failure toast must offer Retry action"
    );

    let _ = s.update(Message::Toast(
        enzui_widgets::toast_host::ToastEvent::Action(
            toast_id,
            crate::i18n::label("Retry").to_owned(),
        ),
    ));
    assert!(
        s.toasted_failures.is_empty(),
        "retrying must clear the dismissed failure toast"
    );
    assert!(
        s.install_consent
            .as_ref()
            .is_some_and(|c| c.app_id == "org.test.Hero" && c.kind == OpKind::Install),
        "clicking Retry on a failed install toast must restart the install flow"
    );
}

// Test mutations resolve to NO_FLATPAK_PROGRAM so no test can invoke host Flatpak.
