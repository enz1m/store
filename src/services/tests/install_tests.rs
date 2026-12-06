//! Installation cells and mutation scope.

use super::*;

#[test]
fn a_fresh_install_resolves_its_repository_and_never_guesses_a_scope() {
    let remote = |name: &str, options: &str| RemoteInfo {
        name: name.into(),
        title: name.into(),
        url: FLATHUB_REPOSITORY.url.into(),
        options: options.into(),
    };
    let user_only = vec![remote("flathub", "user")];
    let system_only = vec![remote("flathub", "system")];
    // The ordinary "added in both scopes" layout, which is exactly why the
    // Repositories page grew a scope caption.
    let both = vec![remote("flathub", "system"), remote("flathub", "user")];
    let loaded = RemoteLoad::Loaded;

    // --- the two positive answers ------------------------------------------
    assert_eq!(
        install_authorization("flathub", &loaded, &user_only),
        Authorization::Allowed(MutationScope::USER),
        "a user repository can supply it"
    );
    assert_eq!(
        install_authorization("flathub", &loaded, &both),
        Authorization::Allowed(MutationScope::USER),
        "with the same repository in both scopes the user one wins — it is the \
         one this build can install from, and the refs are identical"
    );
    assert_eq!(
        install_authorization("flathub", &loaded, &system_only),
        Authorization::Refused(SYSTEM_REMOTE_ONLY),
        "the verified production failure: --user cannot resolve a ref that \
         only a system-wide repository carries"
    );

    // --- every unknown is its own refusal, never an install ----------------
    let no_repositories: Vec<RemoteInfo> = Vec::new();
    let unrelated = vec![RemoteInfo {
        name: "gnome-nightly".into(),
        title: "GNOME Nightly".into(),
        url: "https://nightly.gnome.org/gnome-nightly.flatpakrepo".into(),
        options: "user".into(),
    }];
    for (origin, load, remotes, expected, why) in [
        (
            "flathub",
            RemoteLoad::Loading,
            &user_only,
            REPOSITORIES_LOADING,
            "the read has not answered, so nothing is known yet",
        ),
        (
            "flathub",
            RemoteLoad::Failed("flatpak exited with status 1".into()),
            &user_only,
            REPOSITORIES_UNAVAILABLE,
            "the read failed, so nothing is known at all",
        ),
        (
            "flathub",
            RemoteLoad::Loaded,
            &no_repositories,
            REPOSITORY_UNKNOWN,
            "loaded and empty is an answer: nothing can supply it",
        ),
        (
            "flathub",
            RemoteLoad::Loaded,
            &unrelated,
            REPOSITORY_UNKNOWN,
            "loaded with no matching repository",
        ),
        (
            "",
            RemoteLoad::Loaded,
            &user_only,
            REPOSITORY_UNKNOWN,
            "the row carries no origin, so there is nothing to match on",
        ),
        (
            "   ",
            RemoteLoad::Loaded,
            &user_only,
            REPOSITORY_UNKNOWN,
            "a blank origin is an absent origin",
        ),
    ] {
        assert_eq!(
            install_authorization(origin, &load, remotes),
            Authorization::Refused(expected),
            "{why}: this must be a stated refusal, never a guessed --user"
        );
    }

    // The four unknowns do not share one sentence: a user who is waiting, a
    // user who must retry, and a user who must add a repository need different
    // instructions.
    let distinct = [
        REPOSITORIES_LOADING.label,
        REPOSITORIES_UNAVAILABLE.label,
        REPOSITORY_UNKNOWN.label,
        SYSTEM_REMOTE_ONLY.label,
    ];
    for (i, a) in distinct.iter().enumerate() {
        for b in &distinct[i + 1..] {
            assert_ne!(a, b, "two repository refusals must not share a label");
        }
    }
}

#[test]
fn official_catalog_only_installs_from_the_configured_official_url() {
    let remote = |name: &str, url: &str| RemoteInfo {
        name: name.into(),
        title: name.into(),
        url: url.into(),
        options: "user".into(),
    };
    let configured = remote("renamed-enzimos", ENZIMOS_REPOSITORY.url);
    let same_name = remote("enzimos", "https://example.org/repo/");
    assert_eq!(
        install_authorization(
            ENZIMOS_REPOSITORY.origin,
            &RemoteLoad::Loaded,
            std::slice::from_ref(&same_name),
        ),
        Authorization::Refused(REPOSITORY_UNKNOWN),
    );
    assert_eq!(
        install_authorization(
            ENZIMOS_REPOSITORY.origin,
            &RemoteLoad::Loaded,
            &[same_name, configured],
        ),
        Authorization::Allowed(MutationScope::USER),
    );
}

#[test]
fn stalled_direct_install_kills_child_process_group_and_returns_clear_error() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::test_scratch::path("stall-watchdog-kill");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let pid_file = dir.join("pids.txt");
    let script = dir.join("fake-flatpak-stall");
    // Emit initial progress, spawn a child sleeper in the same process group,
    // repeat the same percentage (which must not reset the stall timer), and hang.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
sleep 60 &\n\
child=$!\n\
printf '%s %s\\n' \"$$\" \"$child\" > '{pid}'\n\
printf 'Installing 1/1... 44%%\\n'\n\
sleep 0.15\n\
printf 'Installing 1/1... 44%%  0 bytes/s\\n'\n\
wait \"$child\"\n",
            pid = pid_file.display()
        ),
    )
    .expect("write stall fixture");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("chmod stall fixture");

    let args = vec![
        "install".into(),
        "--user".into(),
        "-y".into(),
        "--".into(),
        "org.test.App".into(),
    ];
    let cancellation = OperationCancellation::default();
    let mut updates = Vec::new();
    let mut sink = |u: ProgressUpdate| updates.push(u.progress);

    let err = run_flatpak_streaming_with_stall(
        &script,
        &args,
        "org.test.App",
        &cancellation,
        Some(Duration::from_millis(350)),
        &mut sink,
    )
    .expect_err("stalled install must fail");

    assert!(
        err.contains("The download stopped making progress"),
        "expected plain stall error, got: {err}"
    );
    assert!(
        !cancellation.is_cancelled_for_bridge(),
        "stall watchdog must not masquerade as user cancellation"
    );
    assert!(
        !updates.is_empty(),
        "progress before stall should have been forwarded"
    );

    let pids = std::fs::read_to_string(&pid_file).expect("read recorded pids");
    for token in pids.split_whitespace() {
        let proc_dir = std::path::Path::new("/proc").join(token);
        assert!(
            !proc_dir.exists(),
            "stalled process-group member {token} should be reaped before returning"
        );
    }
}

#[test]
fn slow_but_progressing_download_is_not_killed_by_stall_watchdog() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::test_scratch::path("stall-watchdog-slow-ok");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let script = dir.join("fake-flatpak-slow");
    // Total runtime (~750 ms) exceeds the 350 ms stall window, but each
    // percentage step advances every 150 ms.
    std::fs::write(
        &script,
        "#!/bin/sh\n\
for pct in 10 25 40 60 80 100; do\n\
  printf 'Installing 1/1... %s%%\\n' \"$pct\"\n\
  sleep 0.15\n\
done\n\
exit 0\n",
    )
    .expect("write slow fixture");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("chmod slow fixture");

    let args = vec![
        "install".into(),
        "--user".into(),
        "-y".into(),
        "--".into(),
        "org.test.App".into(),
    ];
    let cancellation = OperationCancellation::default();
    let mut updates = Vec::new();
    let mut sink = |u: ProgressUpdate| updates.push((u.progress * 100.0).round() as u32);

    run_flatpak_streaming_with_stall(
        &script,
        &args,
        "org.test.App",
        &cancellation,
        Some(Duration::from_millis(350)),
        &mut sink,
    )
    .expect("slow but steadily progressing download must complete");

    assert_eq!(updates, vec![10, 25, 40, 60, 80, 100]);
}
