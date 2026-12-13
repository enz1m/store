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
fn progress_parser_extracts_finer_signals_from_real_flatpak_formats() {
    let real_line = "Installing 1/7… █▌                     8%  9.9\u{00a0}kB/s  05:45";
    let sample = parse_flatpak_progress_sample(real_line).expect("parse real flatpak line");
    assert_eq!(sample.percent_ten_thousandths, 80_000);
    assert_eq!(sample.phase.as_deref(), Some("Installing 1/7…"));
    assert_eq!(sample.downloaded_bytes, None);
    let rate = sample.rate.expect("parsed transfer rate");
    assert!((rate.bytes_per_sec - 9_900.0).abs() < 1e-6);
    assert!((rate.half_step_bps - 50.0).abs() < 1e-6);

    let zero_rate =
        parse_flatpak_progress_sample("Installing 1/7…                        0%  0 bytes/s")
            .expect("parse zero-rate line");
    assert_eq!(zero_rate.percent_ten_thousandths, 0);
    assert!(!zero_rate.rate.expect("zero rate").is_positive());

    let fractional = parse_flatpak_progress_sample("Downloading…  12.75%  1.5 MiB/s")
        .expect("parse fractional percent");
    assert_eq!(fractional.percent_ten_thousandths, 127_500);
    assert!((fractional.progress() - 0.1275).abs() < 1e-5);
    assert!((fractional.rate.expect("MiB/s").bytes_per_sec - 1_572_864.0).abs() < 1e-3);

    let bytes_line =
        parse_flatpak_progress_sample("Installing 1/7…  8%  12.4\u{00a0}MB/147.8\u{00a0}MB")
            .expect("parse downloaded bytes");
    assert_eq!(bytes_line.downloaded_bytes, Some(12_400_000));
    assert_eq!(bytes_line.rate, None);
}

// GLib's `g_format_size`, which Flatpak uses for its transfer rate.
fn glib_format_size(size: u64) -> String {
    match size {
        1 => "1 byte".to_owned(),
        0..1_000 => format!("{size} bytes"),
        1_000..1_000_000 => format!("{:.1}\u{00a0}kB", size as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}\u{00a0}MB", size as f64 / 1e6),
        _ => format!("{:.1}\u{00a0}GB", size as f64 / 1e9),
    }
}

// One Flatpak 1.18 progress line as `progress_changed_cb` prints it to a pipe.
fn flatpak_progress_line(phase: &str, percent: u64, transferred: u64, elapsed: u64) -> String {
    let mut line = format!("{phase} ▌                    {percent:>3}%");
    if let Some(average) = transferred.checked_div(elapsed) {
        line.push_str(&format!("  {}/s", glib_format_size(average)));
        if elapsed > 3 && percent > 0 {
            let remaining = (elapsed as f64 * 100.0 / percent as f64) as u64 - elapsed;
            line.push_str(&format!("  {:02}:{:02}", remaining / 60, remaining % 60));
        }
    }
    line
}

struct SimulatedOperation<'a> {
    // Times are seconds after the process starts.
    rate_origin: f64,
    label_at: f64,
    first_line_at: f64,
    end_at: f64,
    download_size: u64,
    bytes_at: &'a dyn Fn(f64) -> u64,
    delay: &'a dyn Fn(u64) -> f64,
}

// Replays Flatpak's once-a-second lines and returns the arrival times counted
// as progress, each of which must follow new bytes since the previous one.
fn replay_operation(op: &SimulatedOperation<'_>) -> Vec<f64> {
    let t0 = std::time::Instant::now();
    let at = |secs: f64| t0 + Duration::from_secs_f64(secs);
    let mut tracker = StreamProgressTracker::new(t0);
    assert!(
        tracker
            .observe_at("Installing 1/1…".as_bytes(), "app", at(op.label_at))
            .1
    );
    let mut counted_bytes = (op.bytes_at)(op.label_at);
    let mut counted = vec![op.label_at];
    let mut arrival = op.label_at;
    let mut n = 0;
    loop {
        let computed = op.first_line_at + n as f64;
        if computed > op.end_at {
            break;
        }
        let transferred = (op.bytes_at)(computed);
        let elapsed = (computed - op.rate_origin).floor() as u64;
        let percent = (transferred * 100 / op.download_size).min(99);
        let line = flatpak_progress_line("Installing 1/1…", percent, transferred, elapsed);
        arrival = (computed + (op.delay)(n)).max(arrival);
        if tracker.observe_at(line.as_bytes(), "app", at(arrival)).1 {
            assert!(
                transferred > counted_bytes,
                "counted {line:?} at {arrival:.2}s with {transferred} bytes, \
                 no more than {counted_bytes} at the previous count"
            );
            counted_bytes = transferred;
            counted.push(arrival);
        }
        n += 1;
    }
    counted
}

fn max_gap(counted: &[f64], until: f64) -> f64 {
    let mut gap: f64 = 0.0;
    let mut previous = counted[0];
    for &at in counted[1..]
        .iter()
        .filter(|&&at| at <= until)
        .chain([&until])
    {
        gap = gap.max(at - previous);
        previous = at;
    }
    gap
}

#[test]
fn slow_download_staying_on_one_integer_percentage_survives_while_identical_repeat_stalls() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::test_scratch::path("stall-watchdog-finer-progress");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");

    // 1. Stays on 8% for ~900ms (> 350ms stall window) while reporting live transfer rate + ETA.
    let slow_same_pct = dir.join("fake-flatpak-same-pct");
    std::fs::write(
        &slow_same_pct,
        "#!/bin/sh\n\
printf 'Installing 1/7…\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… █▌                     8%%  7.6 kB/s  00:57\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… █▌                     8%%  9.0 kB/s  01:09\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… █▌                     8%%  8.8 kB/s  01:32\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… █▌                     8%%  9.7 kB/s  01:43\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… █▌                     8%%  9.4 kB/s  02:06\\n'\n\
sleep 0.15\n\
printf 'Installing 1/7… ████████████████████ 100%%\\n'\n\
exit 0\n",
    )
    .expect("write same-pct fixture");
    std::fs::set_permissions(&slow_same_pct, std::fs::Permissions::from_mode(0o755))
        .expect("chmod same-pct fixture");

    let args = vec![
        "install".into(),
        "--user".into(),
        "-y".into(),
        "--".into(),
        "org.test.App".into(),
    ];
    let cancellation = OperationCancellation::default();
    let mut sink = |_u: ProgressUpdate| {};
    run_flatpak_streaming_with_stall(
        &slow_same_pct,
        &args,
        "org.test.App",
        &cancellation,
        Some(Duration::from_millis(350)),
        &mut sink,
    )
    .expect("slow download staying on 8% with live transfer rate must not be killed");

    // 2. Repeating the exact identical positive-rate line MUST still be caught as stalled.
    let repeated_identical = dir.join("fake-flatpak-identical");
    std::fs::write(
        &repeated_identical,
        "#!/bin/sh\n\
for _ in 1 2 3 4 5 6 7 8; do\n\
  printf 'Installing 1/7… █▌                     8%%  9.7 kB/s  01:43\\n'\n\
  sleep 0.12\n\
done\n\
exit 0\n",
    )
    .expect("write identical fixture");
    std::fs::set_permissions(&repeated_identical, std::fs::Permissions::from_mode(0o755))
        .expect("chmod identical fixture");

    let err = run_flatpak_streaming_with_stall(
        &repeated_identical,
        &args,
        "org.test.App",
        &cancellation,
        Some(Duration::from_millis(350)),
        &mut sink,
    )
    .expect_err("repeated identical line must still trigger stall watchdog");
    assert!(
        err.contains("The download stopped making progress"),
        "expected stall error, got: {err}"
    );
}
