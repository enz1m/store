//! Dual installations: projection, survival notices, and per-copy authorization.

use super::*;

// A failed installation read must not grant mutation authority for that scope.
#[test]
fn a_partial_update_read_cannot_retarget_an_update_at_the_user_installation() {
    let mut store = library_store(
        installed_in_both("org.test.Hero", "HeroApp"),
        vec![remote("flathub", "user")],
    );
    // What the executor produces when `--user` fails and `--system` answers.
    store.deliver_known_updates(vec![AvailableUpdate::system("org.test.Hero")]);
    store.refresh_projection();

    assert_eq!(
        store.update_authorization("org.test.Hero"),
        Authorization::Refused(SYSTEM_MANAGED),
        "a scope that did not answer cannot be the scope an action runs in"
    );
    assert_eq!(
        role_count(&nodes(&store), Role::Button, "Update HeroApp"),
        0
    );

    // Update all must skip it too: it is installed in the user scope, which is
    // exactly the wrong reason to act.
    let _ = store.update(Message::UpdateAllRequested);
    crate::install_consent::approve_fixture(&mut store);
    assert!(
        store.operations.is_empty(),
        "no operation may start for an update no user-scope query reported"
    );
}

// Repository conflicts require an explicit rename, replace or cancel decision.
