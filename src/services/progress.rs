// Progress updates, cancellation, and streaming runs.

/// A streamed progress update from a running flatpak operation.
#[derive(Clone, Debug)]
pub(crate) struct ProgressUpdate {
    pub app_id: String,
    pub progress: f32,
    pub message: String,
}

/// Sink for streamed progress updates.
pub(crate) type ProgressSink<'a> = &'a mut dyn FnMut(ProgressUpdate);

/// Cooperative cancellation shared by an owner and its blocking child.
/// The process loop observes both explicit requests and cancellation of the
/// bounded worker submission before performing whole-group teardown.
#[derive(Clone, Default)]
pub(crate) struct OperationCancellation {
    requested: Arc<AtomicBool>,
    blocking_context: Option<enzui_core::blocking_task::BlockingTaskContext>,
}

impl std::fmt::Debug for OperationCancellation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OperationCancellation")
            .field("requested", &self.requested.load(Ordering::Acquire))
            .field("worker_bound", &self.blocking_context.is_some())
            .finish()
    }
}

impl OperationCancellation {
    pub(crate) fn cancel(&self) {
        self.requested.store(true, Ordering::Release);
    }

    pub(crate) fn with_blocking_context(
        &self,
        context: enzui_core::blocking_task::BlockingTaskContext,
    ) -> Self {
        Self {
            requested: Arc::clone(&self.requested),
            blocking_context: Some(context),
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.requested.load(Ordering::Acquire)
            || self
                .blocking_context
                .as_ref()
                .is_some_and(enzui_core::blocking_task::BlockingTaskContext::is_cancelled)
    }

    pub(crate) fn is_cancelled_for_bridge(&self) -> bool {
        self.is_cancelled()
    }
}

pub(crate) const OUTPUT_LINE_MAX_BYTES: usize = 8 * 1024;

/// Parse a Flatpak progress percentage and its leading phase text, excluding rendered bar glyphs.
fn parse_flatpak_progress_sample(line: &str) -> Option<(u32, f32, Option<String>)> {
    // Find the last occurrence of a bare number immediately followed by '%'.
    // This avoids false positives from size strings like "389.0 MB".
    let mut pct_end = None;
    let chars: Vec<char> = line.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '%' && i > 0 && chars[i - 1].is_ascii_digit() {
            pct_end = Some(i);
        }
    }
    let pct_pos = pct_end?;

    // Walk backwards from the digit before '%' to capture the full integer.
    let mut start = pct_pos - 1;
    while start > 0 && chars[start - 1].is_ascii_digit() {
        start -= 1;
    }
    let num_str: String = chars[start..pct_pos].iter().collect();
    let pct: u32 = num_str.parse().ok()?;
    let progress = (pct as f32 / 100.0).clamp(0.0, 1.0);

    let phase = extract_phase(line);

    Some((pct, progress, phase))
}

// Pull the leading "Installing…", "Updating…", "Downloading…" etc. from a
// flatpak progress line. Returns `None` when the line has no recognisable
// phase prefix.
fn extract_phase(line: &str) -> Option<String> {
    // Unicode blocks and multi-space separators end phase text before the progress display.
    let mut last_nonws: usize = 0;
    let mut ws_run: usize = 0;
    let mut found_gap = false;
    for (i, ch) in line.char_indices() {
        if ('\u{2580}'..='\u{259F}').contains(&ch) {
            found_gap = true;
            break;
        }
        if ch.is_whitespace() {
            ws_run += 1;
            if ws_run >= 2 {
                found_gap = true;
                break;
            }
        } else {
            ws_run = 0;
            last_nonws = i + ch.len_utf8();
        }
    }
    let boundary = if found_gap { last_nonws } else { line.len() };
    let phase = line[..boundary].trim().to_owned();
    if phase.is_empty() { None } else { Some(phase) }
}

// Streaming mutations share one operation owner for progress and cancellation.

// Only an authorized MutationScope reaches mutation argument construction.

// Application operands follow --; installation scope remains an authorized option.
pub(crate) fn mutation_args(
    subcommand: &str,
    app_id: Option<&str>,
    scope: MutationScope,
) -> Result<Vec<String>, String> {
    let mut args = crate::flatpak_args::FlatpakArgs::new(subcommand);
    args.options([scope.option(), "-y"]);
    if let Some(id) = app_id {
        args.app_id(id)?;
    }
    Ok(args.finish())
}

/// Streaming install: runs flatpak with piped stdout, parses progress lines,
/// and pushes `ProgressUpdate`s into `sink` as they arrive.
pub(crate) fn install_streaming(
    program: &Path,
    app_id: &str,
    scope: MutationScope,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    install_streaming_from(program, None, app_id, scope, cancellation, sink)
}

/// Streaming install from a named remote, so an app two remotes offer
/// installs from the one Store resolved rather than whichever Flatpak picks.
pub(crate) fn install_streaming_from(
    program: &Path,
    remote: Option<&str>,
    app_id: &str,
    scope: MutationScope,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    let mut args = crate::flatpak_args::FlatpakArgs::new("install");
    args.options([scope.option(), "-y"]);
    if let Some(remote) = remote {
        args.remote(remote)?;
    }
    args.app_id(app_id)?;
    run_flatpak_streaming(program, &args.finish(), app_id, cancellation, sink)
}

/// Streaming update: runs flatpak with piped stdout, parses progress lines,
/// and pushes `ProgressUpdate`s into `sink` as they arrive.
pub(crate) fn update_streaming(
    program: &Path,
    app_id: Option<&str>,
    scope: MutationScope,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    let key = app_id.unwrap_or("*");
    let args = mutation_args("update", app_id, scope)?;
    run_flatpak_streaming(program, &args, key, cancellation, sink)
}

/// Construct arguments for `flatpak uninstall`, optionally passing `--delete-data`.
pub(crate) fn uninstall_args(
    app_id: &str,
    scope: MutationScope,
    delete_data: bool,
) -> Result<Vec<String>, String> {
    let mut args = crate::flatpak_args::FlatpakArgs::new("uninstall");
    if delete_data {
        args.options([scope.option(), "-y", "--delete-data"]);
    } else {
        args.options([scope.option(), "-y"]);
    }
    args.app_id(app_id)?;
    Ok(args.finish())
}

/// Streaming uninstall. Uninstall emits far fewer progress lines than an
/// install, but routing it through the same path means the Activity section
/// shows one uniform row shape for every operation kind.
pub(crate) fn uninstall_streaming(
    program: &Path,
    app_id: &str,
    scope: MutationScope,
    delete_data: bool,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    let args = uninstall_args(app_id, scope, delete_data)?;
    run_flatpak_streaming_with_stall(program, &args, app_id, cancellation, None, sink)
}

const UNUSED_CLEANUP_DEADLINE: Duration = Duration::from_secs(5 * 60);

/// Refs in `after` that were in `before`'s list output and are gone, one ref per line.
pub(crate) fn removed_refs(before: &str, after: &str) -> usize {
    let remaining = after
        .lines()
        .map(str::trim)
        .collect::<std::collections::BTreeSet<_>>();
    before
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !remaining.contains(line))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

fn list_refs(program: &Path, cancellation: &OperationCancellation) -> Option<String> {
    let args = ["list", "--user", "--columns=ref"].map(str::to_owned);
    let output = run_bounded_flatpak(
        program,
        &args,
        ShortReadLimits::for_args(&args),
        cancellation,
    )
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Remove runtimes and extensions in the user installation that no installed
/// app uses any more, like `flatpak uninstall --user --unused`, and return how
/// many refs went. Pinned runtimes stay. A failed cleanup leaves the
/// installation as it was and reports nothing removed.
pub(crate) fn remove_unused_user_refs(
    program: &Path,
    scope: MutationScope,
    cancellation: &OperationCancellation,
) -> usize {
    if scope != MutationScope::USER {
        return 0;
    }
    let Some(before) = list_refs(program, cancellation) else {
        return 0;
    };
    let args = ["uninstall", "--user", "--unused", "-y", "--noninteractive"].map(str::to_owned);
    let limits = ShortReadLimits {
        deadline: UNUSED_CLEANUP_DEADLINE,
        ..ShortReadLimits::for_args(&args)
    };
    if !run_bounded_flatpak(program, &args, limits, cancellation)
        .is_ok_and(|output| output.status.success())
    {
        return 0;
    }
    list_refs(program, cancellation).map_or(0, |after| removed_refs(&before, &after))
}

/// Upper bounds for a streaming mutation. Progress text is line-parsed and
/// discarded, but the transport retains complete output up to these limits; the
/// stderr bound is generous enough that a failing operation's diagnostic
/// reaches translation intact before the per-message cap applies.
const STREAM_STDOUT_MAX_BYTES: usize = 8 * 1024 * 1024;
const STREAM_STDERR_MAX_BYTES: usize = 4 * 1024 * 1024;
const STREAM_DEADLINE: Duration = Duration::from_secs(60 * 60);
/// Maximum time a direct install or update may go without advancing progress
/// before it is treated as stalled and its child process group is cleaned up.
pub(crate) const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Default)]
struct StreamProgressTracker {
    last_sample: Option<(u32, Option<String>)>,
    last_status: Option<String>,
}

impl StreamProgressTracker {
    // Process one complete stdout line. Returns `(update, made_progress)` where
    // `made_progress` is true only when the phase/percentage advanced or a new
    // non-empty status line appeared (not repeated identical lines).
    fn observe(&mut self, line: &[u8], key: &str) -> (Option<ProgressUpdate>, bool) {
        let text = String::from_utf8_lossy(line);
        if let Some((pct, progress, phase)) = parse_flatpak_progress_sample(&text) {
            let sample = (pct, phase.clone());
            let advanced = self.last_sample.as_ref() != Some(&sample);
            if advanced {
                self.last_sample = Some(sample);
            }
            let update = ProgressUpdate {
                app_id: key.to_owned(),
                progress,
                message: phase.unwrap_or_else(|| "Working…".to_owned()),
            };
            (Some(update), advanced)
        } else {
            let trimmed = text.trim();
            let advanced =
                !trimmed.is_empty() && self.last_status.as_deref() != Some(trimmed);
            if advanced {
                self.last_status = Some(trimmed.to_owned());
            }
            (None, advanced)
        }
    }
}

// Run one mutating command over the framework transport, parsing progress
// lines from streamed stdout chunks and publishing each into `sink` on the
// calling thread. Diagnostic and progress retention stay bounded even when a
// pipe or the iced consumer is much slower than the child.
pub(crate) fn run_flatpak_streaming(
    program: &Path,
    args: &[String],
    key: &str,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    run_flatpak_streaming_with_stall(
        program,
        args,
        key,
        cancellation,
        Some(STREAM_STALL_TIMEOUT),
        sink,
    )
}

pub(crate) fn run_flatpak_streaming_with_stall(
    program: &Path,
    args: &[String],
    key: &str,
    cancellation: &OperationCancellation,
    stall_timeout: Option<Duration>,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    let limits = ShortReadLimits {
        stdout: STREAM_STDOUT_MAX_BYTES,
        stderr: STREAM_STDERR_MAX_BYTES,
        deadline: STREAM_DEADLINE,
    };
    let executable = process::resolve_authority(program)
        .map_err(|failure| translated_route_failure(args, &failure, &limits))?;
    let request = process::build_request(
        executable,
        args,
        process_transport::StdinPolicy::Null,
        limits.stdout,
        limits.stderr,
        limits.deadline,
        process::FLATPAK_ENV_ALLOWLIST,
    )
    .map_err(|failure| translated_route_failure(args, &failure, &limits))?;

    let mut line: Vec<u8> = Vec::with_capacity(256);
    let mut oversized = false;
    let mut tracker = StreamProgressTracker::default();
    let output = process::run_owned_streaming_with_stall(
        request,
        cancellation,
        stall_timeout,
        |chunk| {
            if chunk.stream != process_transport::OutputStream::Stdout {
                return false;
            }
            let mut made_progress = false;
            for &byte in &chunk.bytes {
                if byte == b'\n' || byte == b'\r' {
                    if !oversized && !line.is_empty() {
                        let (update, advanced) = tracker.observe(&line, key);
                        if let Some(update) = update {
                            sink(update);
                        }
                        made_progress |= advanced;
                    }
                    line.clear();
                    oversized = false;
                } else if line.len() < OUTPUT_LINE_MAX_BYTES {
                    line.push(byte);
                } else {
                    oversized = true;
                }
            }
            made_progress
        },
    );
    let output = match output {
        Ok(output) => output,
        Err(failure) => return Err(translated_route_failure(args, &failure, &limits)),
    };
    if !line.is_empty() && !oversized {
        let (update, _) = tracker.observe(&line, key);
        if let Some(update) = update {
            sink(update);
        }
    }
    if !output.status.success() {
        return Err(
            FlatpakCommandFailure::from_stderr_bytes(args, output.status, &output.stderr).message(),
        );
    }
    Ok(())
}
