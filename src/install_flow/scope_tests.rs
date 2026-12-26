//! Install scope and refusal: unmutable rows, updates by scope, and authorization.

use super::*;
use crate::services::ENZIM_REPOSITORY;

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
        )
    };
    assert_eq!(
        fail(serde_json::json!({"status": "installation-failed"})),
        (true, 1)
    );
    // The next one would meet a full disk too.
    assert_eq!(
        fail(serde_json::json!({"reason": "out-of-space"})),
        (false, 0)
    );
}
