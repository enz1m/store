//! Install scope and refusal: unmutable rows, updates by scope, and authorization.

use super::*;

// **The hermeticity gate.** A store built in a test spawns a program that
// cannot exist, so no reducer test can reach the host's Flatpak installation
// even by driving a real Install or Remove message to completion.
//
// The previous revision of this suite let three tests run
// `flatpak <verb> --user -y -- org.test.*` against the developer's machine.
// Those ids do not resolve, so nothing was modified — but "it fails before it
// can do damage" is a different promise from "it cannot run", and a suite
// whose behaviour depends on the host not having an app called `org.test.Hero`
// answers differently on someone else's machine.
//
#[test]
fn no_store_test_can_reach_the_host_flatpak() {
    let store = browse_store();
    assert_eq!(
        store.flatpak_program,
        std::path::Path::new(crate::services::NO_FLATPAK_PROGRAM),
        "a test store must spawn the absent guard program, never the host's \
         flatpak"
    );
    assert!(
        !store.flatpak_program.exists(),
        "the guard program must not exist on this machine: {}",
        store.flatpak_program.display()
    );
}

// "Update all" starts only the updates this build can authorize, and leaves
// the rest visible rather than queueing refusals nobody asked for.
//
#[test]
fn update_all_starts_only_the_scopes_this_build_can_authorize() {
    let mut store = browse_store();
    let _ = store.update(Message::InstalledLoaded(Ok(vec![
        installed_in("org.test.UserApp", "UserApp", InstallScope::User, "flathub"),
        installed_in(
            "org.test.SystemApp",
            "SystemApp",
            InstallScope::System,
            "flathub",
        ),
        installed_in(
            "org.test.UnknownApp",
            "UnknownApp",
            InstallScope::Unknown,
            "flathub",
        ),
        installed_in(
            "org.test.NamedApp",
            "NamedApp",
            InstallScope::Named("extra".into()),
            "flathub",
        ),
    ])));
    store.deliver_known_updates(vec![
        AvailableUpdate::user("org.test.UserApp"),
        AvailableUpdate::system("org.test.SystemApp"),
        AvailableUpdate::system("org.test.UnknownApp"),
        AvailableUpdate::in_scope("org.test.NamedApp", InstallScope::Named("extra".into())),
    ]);
    assert_eq!(
        store.updates_available().len(),
        4,
        "every scope's pending update stays visible"
    );

    let _ = store.update(Message::UpdateAllRequested);
    crate::install_consent::approve_fixture(&mut store);
    assert_eq!(
        store
            .operations
            .iter()
            .map(|op| op.app_id.as_str())
            .collect::<Vec<_>>(),
        ["org.test.UserApp"],
        "Update all must not queue work that could only be refused"
    );
    assert_eq!(
        store.operations[0].error, None,
        "the one started update is a real operation, not a refusal"
    );
    // Updates run one at a time; the system-only app's update is queued next,
    // and the unknown- and named-installation updates are not queued at all.
    assert_eq!(
        store
            .pending_update_reviews
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["org.test.SystemApp"]
    );
}

#[test]
fn update_check_replaces_the_row_and_bulk_actions_without_a_dialog() {
    let apps = ["org.test.One", "org.test.Two"];
    let mut store = library_store(
        apps.map(|id| installed_user(id, id)).into(),
        vec![remote("flathub", "user")],
    );
    store.deliver_known_updates(apps.map(AvailableUpdate::user).into());
    let _ = store.update(Message::UpdateAllRequested);
    let view = nodes(&store);
    assert_eq!(role_count(&view, Role::Group, "Updating org.test.One"), 1);
    assert_eq!(role_count(&view, Role::Button, "Update all"), 0);
    assert_eq!(role_count(&view, Role::Button, "Cancel"), 0);
}

#[test]
fn update_all_skips_a_missing_repository_and_reviews_the_next_app() {
    let mut store = library_store(
        vec![
            installed_in("org.test.One", "One", InstallScope::User, "missing"),
            installed_user("org.test.Two", "Two"),
        ],
        vec![remote("flathub", "user")],
    );
    store.deliver_known_updates(
        ["org.test.One", "org.test.Two"]
            .map(AvailableUpdate::user)
            .into(),
    );
    let _ = store.update(Message::UpdateAllRequested);

    assert_eq!(
        store.install_consent.as_ref().unwrap().app_id,
        "org.test.Two"
    );
    let _ = store.update(Message::InstallConsentCancel);
    assert_eq!(store.failure_notices[0].apps[0].0, "org.test.One");
}

#[test]
fn update_all_continues_after_one_app_fails() {
    let apps = ["org.test.One", "org.test.Two", "org.test.Three"];
    let mut store = library_store(
        apps.map(|id| installed_user(id, id)).into(),
        vec![remote("flathub", "user")],
    );
    store.deliver_known_updates(apps.map(AvailableUpdate::user).into());
    let _ = store.update(Message::UpdateAllRequested);
    let mut fail = |result: serde_json::Value| {
        crate::install_consent::approve_fixture(&mut store);
        let running = store.operations.iter().find(|op| !op.finished).unwrap();
        let id = crate::model::OperationId::new(running.app_id.clone(), running.attempt);
        let terminal = crate::flatpak::OperationTerminal::Failed(
            crate::services::install_review::confirm_failure(&result),
        );
        let _ = store.update(Message::OperationEvent(crate::flatpak::OpEvent::Finished {
            id,
            terminal,
        }));
        (
            store.install_consent.is_some(),
            store.pending_update_reviews.len(),
            store.failure_notices.len(),
        )
    };
    assert_eq!(
        fail(serde_json::json!({"status": "installation-failed"})),
        (true, 1, 0)
    );
    // The next one would meet a full disk too.
    assert_eq!(
        fail(serde_json::json!({"reason": "out-of-space"})),
        (false, 0, 1)
    );
    // All three are told in one notice, and its button starts them again.
    let reasons: Vec<_> = store
        .operations
        .iter()
        .map(|op| op.error.as_deref())
        .collect();
    assert_eq!(
        reasons,
        [
            Some(crate::services::UNKNOWN_REASON),
            Some(crate::services::OUT_OF_SPACE),
            Some(crate::services::OUT_OF_SPACE)
        ]
    );
    let notice = store.failure_notices[0].clone();
    assert_eq!(notice.apps.len(), 3);
    let _ = store.retry_toasted_failure(notice.id);
    assert!(store.operations.iter().all(|op| op.error.is_none()));
    assert!(store.install_consent.is_some());
    assert_eq!(store.pending_update_reviews.len(), 2);
}

#[test]
fn retried_installs_are_reviewed_one_after_the_other() {
    let mut store = browse_store();
    let apps = ["org.test.Hero", "org.test.Second"];
    let failed = apps.map(|id| {
        let _ = store.refuse_operation(id, id, OpKind::Install, "broken".into());
        (id.to_owned(), 1)
    });
    let _ = store.retry_failed(&failed);
    let reviewed = |store: &Store| store.install_consent.as_ref().map(|c| c.app_id.clone());
    let waiting = |store: &Store| -> Vec<String> {
        let failed = store.operations.iter().filter(|op| op.error.is_some());
        failed.map(|op| op.app_id.clone()).collect()
    };
    assert_eq!(reviewed(&store).as_deref(), Some(apps[0]));
    assert_eq!(
        waiting(&store),
        [apps[1]],
        "its failure stays until its turn"
    );
    let _ = store.cancel_install_consent();
    assert_eq!(reviewed(&store).as_deref(), Some(apps[1]));
    assert!(waiting(&store).is_empty());
}
