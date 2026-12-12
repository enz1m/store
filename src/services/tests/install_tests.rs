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

#[test]
fn progress_tracks_the_entire_package_sequence() {
    for (line, expected) in [
        ("Installing 1/4…  100%", 0.25),
        ("Installing 2/4…  0%", 0.25),
        ("Updating 3/4... 50%", 0.625),
        ("Installing 0/0…  25%", 0.25),
        ("Installing 5/4…  25%", 0.25),
    ] {
        assert_eq!(
            parse_flatpak_progress_sample(line).unwrap().progress(),
            expected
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

#[test]
fn progress_tracker_counts_finer_progress_and_rejects_stalled_decaying_or_identical_lines() {
    let t0 = std::time::Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    let mut tracker = StreamProgressTracker::new(t0);

    // Real Flatpak 1.18.0 throttled download stuck at 8% while transferring ~9.5 kB/s.
    assert!(
        tracker
            .observe_at("Installing 1/7…".as_bytes(), "app", at(0))
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  7.6\u{00a0}kB/s  00:57".as_bytes(),
                "app",
                at(5_170)
            )
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  9.0\u{00a0}kB/s  01:09".as_bytes(),
                "app",
                at(6_670)
            )
            .1
    );
    // The same average 1.5 s later can come from an unchanged total on a
    // truncated clock, but holding it for longer cannot.
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  9.0\u{00a0}kB/s  01:32".as_bytes(),
                "app",
                at(8_170)
            )
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  9.0\u{00a0}kB/s  01:55".as_bytes(),
                "app",
                at(20_000)
            )
            .1
    );

    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  9.0\u{00a0}kB/s  01:55".as_bytes(),
                "app",
                at(20_500)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "  Installing 1/7… █▌                     8%  9.0\u{00a0}kB/s  01:55  ".as_bytes(),
                "app",
                at(21_000)
            )
            .1
    );

    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  0 bytes/s".as_bytes(),
                "app",
                at(23_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  0 bytes/s  02:00".as_bytes(),
                "app",
                at(24_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  0.0 kB/s  02:30".as_bytes(),
                "app",
                at(25_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                    9%  0 bytes/s".as_bytes(),
                "app",
                at(26_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  03:00".as_bytes(),
                "app",
                at(27_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▌                     8%  03:15".as_bytes(),
                "app",
                at(28_000)
            )
            .1
    );
    // Flatpak draws the bar from the integer percentage, so a different bar
    // at the same percentage only means its width changed.
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▋                     8%".as_bytes(),
                "app",
                at(29_000)
            )
            .1
    );

    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▋                     8.4%".as_bytes(),
                "app",
                at(30_000)
            )
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▋                     8.5%".as_bytes(),
                "app",
                at(31_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▋                     8.4%".as_bytes(),
                "app",
                at(32_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▋                     8.5%".as_bytes(),
                "app",
                at(33_000)
            )
            .1
    );

    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▋                     8.5%  12.4 MB/147.8 MB".as_bytes(),
                "app",
                at(34_000)
            )
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 1/7… █▋                     8.5%  12.6 MB/147.8 MB".as_bytes(),
                "app",
                at(35_000)
            )
            .1
    );
    assert!(
        !tracker
            .observe_at(
                "Installing 1/7… █▋                     8.5%  12.5 MB/147.8 MB".as_bytes(),
                "app",
                at(36_000)
            )
            .1
    );

    assert!(
        tracker
            .observe_at("Installing 2/7…".as_bytes(), "app", at(37_000))
            .1
    );
    assert!(
        tracker
            .observe_at(
                "Installing 2/7… ▍                      2%  1.0\u{00a0}MB/s".as_bytes(),
                "app",
                at(38_000)
            )
            .1
    );

    // Real Flatpak 1.18.0 stall replay: the cumulative average decays during
    // libcurl retries, so neither retry resets the watchdog.
    let mut stalled = StreamProgressTracker::new(t0);
    assert!(
        stalled
            .observe_at("Installing 1/7…".as_bytes(), "app", at(0))
            .1
    );
    assert!(
        !stalled
            .observe_at(
                "Installing 1/7…                        0%  0 bytes/s".as_bytes(),
                "app",
                at(68)
            )
            .1
    );
    assert!(
        stalled
            .observe_at(
                "Installing 1/7… ▍                      2%  6.4\u{00a0}kB/s".as_bytes(),
                "app",
                at(2_169)
            )
            .1
    );
    assert!(
        !stalled
            .observe_at(
                "Installing 1/7… ▍                      2%  334 bytes/s  31:02".as_bytes(),
                "app",
                at(38_205)
            )
            .1
    );
    assert!(
        !stalled
            .observe_at(
                "Installing 1/7… ▍                      2%  186 bytes/s  55:32".as_bytes(),
                "app",
                at(68_237)
            )
            .1
    );

    // Display rounding on a stalled 50 MB download (50 MB / 40 s shows 1.3 MB/s).
    let mut rounded = StreamProgressTracker::new(t0);
    assert!(
        rounded
            .observe_at("Installing 1/1…".as_bytes(), "app", at(0))
            .1
    );
    assert!(
        rounded
            .observe_at(
                "Installing 1/1… ████                   20%  5.0\u{00a0}MB/s".as_bytes(),
                "app",
                at(10_000)
            )
            .1
    );
    assert!(
        !rounded
            .observe_at(
                "Installing 1/1… ████                   20%  1.3\u{00a0}MB/s  02:40".as_bytes(),
                "app",
                at(40_000)
            )
            .1
    );

    // A stall right after a bare percentage line, before any rate was printed.
    let mut pre_rate_stall = StreamProgressTracker::new(t0);
    assert!(
        pre_rate_stall
            .observe_at("Installing 1/7…".as_bytes(), "app", at(0))
            .1
    );
    assert!(
        pre_rate_stall
            .observe_at(
                "Installing 1/7… ▍                      2%".as_bytes(),
                "app",
                at(300)
            )
            .1
    );
    assert!(
        !pre_rate_stall
            .observe_at(
                "Installing 1/7… ▍                      2%  334 bytes/s  31:02".as_bytes(),
                "app",
                at(38_205)
            )
            .1
    );
    assert!(
        !pre_rate_stall
            .observe_at(
                "Installing 1/7… ▍                      2%  186 bytes/s  55:32".as_bytes(),
                "app",
                at(68_237)
            )
            .1
    );
}

#[test]
fn progress_tracker_never_counts_a_zero_rate_sample() {
    for line in [
        "Installing 1/1… 8% 0 bytes/s 00:01",
        "Installing 1/1… 8% 0.0 kB/s 00:02",
        "Installing 1/1… 8% 0bytes/s 00:03",
        "Installing 1/1… 8% 0.0kB/s 00:04",
        "Installing 1/1…                        0%  0 bytes/s",
    ] {
        let t0 = std::time::Instant::now();
        let mut tracker = StreamProgressTracker::new(t0);
        assert!(
            tracker
                .observe_at("Installing 1/1…".as_bytes(), "app", t0)
                .1
        );
        assert!(
            !tracker
                .observe_at(line.as_bytes(), "app", t0 + Duration::from_secs(1))
                .1,
            "{line}"
        );
    }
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
fn late_blackout_never_resets_watchdog_whatever_the_rate_clock_offset() {
    // A healthy 9.95 kB/s transfer whose rate clock starts before, with, or
    // well after the phase label, then a blackout. Truncated elapsed seconds,
    // truncated averages and decimal rounding all follow Flatpak.
    for rate_origin in [-2.0, 0.0, 0.4, 9.0, 60.0] {
        for blackout_at in [70.0, 300.0, 600.0] {
            let bytes_at = |t: f64| (9_950.0 * (t.min(blackout_at) - rate_origin).max(0.0)) as u64;
            let first_line_at = f64::max(rate_origin, 0.0) + 1.3;
            let mut counted = replay_operation(&SimulatedOperation {
                rate_origin,
                label_at: 0.0,
                first_line_at,
                end_at: blackout_at + 900.0,
                download_size: 120_000_000,
                bytes_at: &bytes_at,
                delay: &|n| if n % 3 == 0 { 0.4 } else { 0.05 },
            });
            // Only bytes from before the blackout can still be proven, once
            // and soon. Afterwards the watchdog runs out.
            let after: Vec<f64> = counted
                .iter()
                .copied()
                .filter(|&at| at > blackout_at)
                .collect();
            assert!(
                after.len() <= 1 && after.iter().all(|&at| at <= blackout_at + 15.0),
                "origin {rate_origin}, blackout {blackout_at}: progress counted at {after:?}"
            );
            // Flatpak prints no rate before its clock starts.
            counted[0] = first_line_at;
            let healthy_gap = max_gap(&counted, blackout_at);
            assert!(
                healthy_gap <= 15.0,
                "origin {rate_origin}, blackout {blackout_at}: healthy transfer went {healthy_gap:.1}s without progress"
            );
        }
    }
}

#[test]
fn rounding_jitter_around_a_display_step_proves_progress_but_not_after_a_burst() {
    // A steady average alternating between 9.9 and 10.0 kB/s is moving.
    let t0 = std::time::Instant::now();
    let mut steady = StreamProgressTracker::new(t0);
    assert!(steady.observe_at("Installing 1/1…".as_bytes(), "app", t0).1);
    let mut counted = vec![0.0];
    for seconds in 1..=600_u64 {
        let rate = if seconds % 2 == 0 { "10.0" } else { "9.9" };
        let line = format!("Installing 1/1… █▌                     8%  {rate}\u{00a0}kB/s");
        if steady
            .observe_at(line.as_bytes(), "app", t0 + Duration::from_secs(seconds))
            .1
        {
            counted.push(seconds as f64);
        }
    }
    let gap = max_gap(&counted, 600.0);
    assert!(gap <= 5.0, "steady 9.95 kB/s went {gap}s without progress");

    // A true average just under a display step, so rounding flips between
    // two values while the total keeps growing.
    let bytes_at = |t: f64| (9_949.0 * t + 40.0 * (t * 2.3).sin().abs()) as u64;
    let counted = replay_operation(&SimulatedOperation {
        rate_origin: 0.0,
        label_at: 0.0,
        first_line_at: 1.0,
        end_at: 600.0,
        download_size: 120_000_000,
        bytes_at: &bytes_at,
        delay: &|_| 0.0,
    });
    let gap = max_gap(&counted, 600.0);
    assert!(
        gap <= 15.0,
        "jittering average went {gap:.1}s without progress"
    );

    // A 2 s burst then nothing: the decaying average and its rounding steps
    // must never count once the bytes stop.
    let bytes_at = |t: f64| (9_950.0 * t).min(19_900.0) as u64;
    let counted = replay_operation(&SimulatedOperation {
        rate_origin: 0.0,
        label_at: 0.0,
        first_line_at: 1.0,
        end_at: 600.0,
        download_size: 1 << 40,
        bytes_at: &bytes_at,
        delay: &|_| 0.0,
    });
    assert!(
        *counted.last().unwrap() <= 2.0,
        "burst counted at {counted:?}"
    );
}

#[test]
fn progress_tracker_only_counts_real_bytes_across_random_operations() {
    // Deterministic pseudo-random operations with varied rates, clock
    // offsets, delivery delays, blackouts and resumptions.
    let mut state: u64 = 0x5eed_cafe_f00d_d00d;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 11) as f64 / (1_u64 << 53) as f64
    };
    for _ in 0..300 {
        let rate = 10_f64.powf(1.5 + next() * 6.0);
        let rate_origin = -2.0 + next() * 30.0;
        let label_at = rate_origin.max(0.0) * next();
        let blackout_at = rate_origin.max(0.0) + 1.0 + next() * 400.0;
        let resume_at = blackout_at + next() * 200.0;
        let download_size = 1 + (rate * (50.0 + next() * 5_000.0)) as u64;
        let delays: Vec<f64> = (0..1_000).map(|_| next() * 0.45).collect();
        let bytes_at = |t: f64| {
            let active = (t.min(blackout_at) - rate_origin).max(0.0) + (t - resume_at).max(0.0);
            (rate * active) as u64
        };
        let counted = replay_operation(&SimulatedOperation {
            rate_origin,
            label_at,
            first_line_at: rate_origin.max(label_at) + next(),
            end_at: resume_at + 120.0,
            download_size,
            bytes_at: &bytes_at,
            delay: &|n| delays[n as usize % delays.len()],
        });
        assert!(!counted.is_empty());
    }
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
