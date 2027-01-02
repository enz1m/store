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

/// Why a package change failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub message: String,
    /// The next change would fail too: a full disk or no connection at all.
    pub fails_others: bool,
}

pub(crate) const NO_CONNECTION: &str = "There is no internet connection.";
pub(crate) const UNREACHABLE: &str = "The server could not be reached. Try again later.";
pub(crate) const OUT_OF_SPACE: &str = "There is not enough free disk space.";
pub(crate) const NOT_ALLOWED_HERE: &str =
    "This session can’t make that change. Open Store from the desktop and try again.";
pub(crate) const UNKNOWN_REASON: &str =
    "The reason is not known. The system journal has the details.";

/// Why a server gives no answer: without a default route nothing can.
pub(crate) fn unreachable() -> &'static str {
    let route = |path: &str, columns: &[(usize, &str)]| {
        std::fs::read_to_string(path).map_or(true, |table| {
            table.lines().any(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                columns
                    .iter()
                    .all(|(at, value)| fields.get(*at) == Some(value))
                    && fields.last() != Some(&"lo")
            })
        })
    };
    let none = "00000000000000000000000000000000";
    if route("/proc/net/route", &[(1, "00000000"), (7, "00000000")])
        || route("/proc/net/ipv6_route", &[(0, none), (1, "00")])
    {
        UNREACHABLE
    } else {
        NO_CONNECTION
    }
}

impl Failure {
    /// The `flatpak` command only gives its own words. They go to the journal;
    /// a sentence of ours stays.
    pub(crate) fn from_flatpak(message: &str) -> Self {
        if crate::i18n::source_key(message).is_some() {
            return message.into();
        }
        eprintln!("Store: {message}");
        let words = message.to_lowercase();
        let has = |parts: &[&str]| parts.iter().any(|part| words.contains(part));
        if has(&["no space left", "not enough disk space", "min-free-space"]) {
            OUT_OF_SPACE
        } else if has(&[
            "could not resolve",
            "couldn't resolve",
            "could not connect",
            "couldn't connect",
            "network is unreachable",
        ]) {
            unreachable()
        } else if has(&["not allowed for user"]) {
            NOT_ALLOWED_HERE
        } else if has(&["gpg", "signature"]) {
            "The signature was not accepted."
        } else {
            UNKNOWN_REASON
        }
        .into()
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            fails_others: [NO_CONNECTION, OUT_OF_SPACE].contains(&message.as_str()),
            message,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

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

/// Parsed transfer rate with its half-ULP display rounding bound (in bytes/sec).
#[derive(Clone, Copy, Debug, PartialEq)]
struct TransferRate {
    bytes_per_sec: f64,
    half_step_bps: f64,
}

impl TransferRate {
    fn is_positive(self) -> bool {
        self.bytes_per_sec > 0.0
    }

    // Flatpak prints `transferred / elapsed` truncated to whole bytes before
    // rounding it for display, so the true average lies within one byte above
    // the display rounding interval.
    fn min_bps(self) -> f64 {
        (self.bytes_per_sec - self.half_step_bps).max(0.0)
    }

    fn max_bps(self) -> f64 {
        self.bytes_per_sec + self.half_step_bps + 1.0
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ProgressSample {
    /// Percentage scaled by 10_000 (e.g., `8%` -> `80_000`, `8.25%` -> `82_500`).
    percent_ten_thousandths: u32,
    /// Leading phase text before the bar or columns (e.g., `"Installing 1/7…"`).
    phase: Option<String>,
    /// Explicit transferred byte count (e.g., from `"12.4 MB/147.8 MB"`), if present.
    downloaded_bytes: Option<u64>,
    /// Transfer rate in bytes/sec with display rounding bound (e.g., `"9.9 kB/s"`).
    rate: Option<TransferRate>,
}

impl ProgressSample {
    fn progress(&self) -> f32 {
        let fraction = (self.percent_ten_thousandths as f32 / 1_000_000.0).clamp(0.0, 1.0);
        // Flatpak restarts its percentage at each package, including runtimes.
        if let Some((current, total)) = self
            .phase
            .as_deref()
            .and_then(|phase| phase.split_whitespace().nth(1))
            .and_then(|counter| counter.trim_end_matches(['.', '…']).split_once('/'))
            .and_then(|(n, m)| Some((n.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
            && current > 0
            && current <= total
        {
            return ((current - 1) as f32 + fraction) / total as f32;
        }
        fraction
    }
}

fn byte_unit_multiplier(unit: &str) -> Option<f64> {
    match unit.to_ascii_lowercase().as_str() {
        "b" | "byte" | "bytes" => Some(1.0),
        "kb" => Some(1_000.0),
        "kib" => Some(1_024.0),
        "mb" => Some(1_000_000.0),
        "mib" => Some(1_048_576.0),
        "gb" => Some(1_000_000_000.0),
        "gib" => Some(1_073_741_824.0),
        "tb" => Some(1_000_000_000_000.0),
        "tib" => Some(1_099_511_627_776.0),
        _ => None,
    }
}

fn parse_byte_amount(num_str: &str, unit: &str) -> Option<u64> {
    let mult = byte_unit_multiplier(unit)?;
    let value: f64 = num_str.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    if value == 0.0 {
        return Some(0);
    }
    let scaled = value * mult;
    if !scaled.is_finite() || scaled > u64::MAX as f64 {
        return None;
    }
    Some((scaled.round() as u64).max(1))
}

fn parse_transfer_rate_value(num_str: &str, unit: &str) -> Option<TransferRate> {
    let mult = byte_unit_multiplier(unit)?;
    let value: f64 = num_str.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let frac_digits = num_str
        .split_once('.')
        .map_or(0_i32, |(_, frac)| frac.len().min(6) as i32);
    let step = mult / 10_f64.powi(frac_digits);
    Some(TransferRate {
        bytes_per_sec: value * mult,
        half_step_bps: 0.5 * step,
    })
}

/// Split a token like `"9.9\u{00a0}kB"` or `"12.4MB"` into `(number, unit)` if valid.
fn split_number_and_unit(raw: &str) -> Option<(&str, &str)> {
    let s = raw.trim().trim_start_matches('(').trim_end_matches(')');
    let bytes = s.as_bytes();
    let mut num_end = 0;
    let mut seen_digit = false;
    let mut seen_dot = false;
    while num_end < bytes.len() {
        match bytes[num_end] {
            b'0'..=b'9' => {
                seen_digit = true;
                num_end += 1;
            }
            b'.' if !seen_dot => {
                seen_dot = true;
                num_end += 1;
            }
            _ => break,
        }
    }
    if !seen_digit {
        return None;
    }
    let num = &s[..num_end];
    let unit = s[num_end..].trim();
    if unit.is_empty() {
        return None;
    }
    Some((num, unit))
}

/// Parse a transfer rate such as `"9.9\u{00a0}kB/s"`, `"1.4 MB/s"`, or `"0 bytes/s"`.
fn parse_transfer_rate(text: &str) -> Option<TransferRate> {
    // Tokenize on any Unicode whitespace (including NBSP `\u{00a0}` used by GLib `g_format_size`).
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (idx, token) in tokens.iter().enumerate() {
        let cleaned = token.trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ';'));
        let Some(before_slash) = cleaned
            .strip_suffix("/s")
            .or_else(|| cleaned.strip_suffix("/S"))
        else {
            continue;
        };
        if let Some((num, unit)) = split_number_and_unit(before_slash)
            && let Some(rate) = parse_transfer_rate_value(num, unit)
        {
            return Some(rate);
        }
        if idx > 0 {
            let prev = tokens[idx - 1].trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ';'));
            if let Some(rate) = parse_transfer_rate_value(prev, before_slash) {
                return Some(rate);
            }
        }
    }
    None
}

/// Parse an explicit downloaded byte count from `<amount>/<total>` (e.g., `"12.4 MB/147.8 MB"`).
fn parse_downloaded_bytes(text: &str) -> Option<u64> {
    for (slash_pos, _) in text.match_indices('/') {
        let after = text[slash_pos + 1..].trim_start();
        // Exclude transfer rates (`/s`) and require a numeric total or `(estimating)`.
        if after.starts_with('s') || after.starts_with('S') {
            continue;
        }
        let valid_rhs = after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit() || ch == '(');
        if !valid_rhs {
            continue;
        }
        let before = text[..slash_pos].trim_end();
        let tokens: Vec<&str> = before.split_whitespace().collect();
        let Some(&last) = tokens.last() else {
            continue;
        };
        let last_clean = last.trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ':'));
        if let Some((num, unit)) = split_number_and_unit(last_clean)
            && let Some(bytes) = parse_byte_amount(num, unit)
        {
            return Some(bytes);
        }
        if tokens.len() >= 2 {
            let prev = tokens[tokens.len() - 2]
                .trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ':'));
            if let Some(bytes) = parse_byte_amount(prev, last_clean) {
                return Some(bytes);
            }
        }
    }
    None
}

/// Parse a Flatpak progress line, capturing percentage (integer or fractional),
/// phase text, downloaded bytes, and transfer rate.
fn parse_flatpak_progress_sample(line: &str) -> Option<ProgressSample> {
    // Find the last occurrence of a number (integer or decimal) immediately followed by '%'.
    // This avoids false positives from size strings like "389.0 MB".
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut pct_idx = None;
    for (i, &(_, ch)) in chars.iter().enumerate() {
        if ch == '%' && i > 0 && chars[i - 1].1.is_ascii_digit() {
            pct_idx = Some(i);
        }
    }
    let pct_i = pct_idx?;

    let mut start = pct_i - 1;
    while start > 0 && chars[start - 1].1.is_ascii_digit() {
        start -= 1;
    }
    // Include an optional decimal point and integer part (e.g. `8.5%`, `12.75%`).
    let mut dot_pos = None;
    if start >= 2 && chars[start - 1].1 == '.' && chars[start - 2].1.is_ascii_digit() {
        dot_pos = Some(start - 1);
        start -= 2;
        while start > 0 && chars[start - 1].1.is_ascii_digit() {
            start -= 1;
        }
    }

    let percent_ten_thousandths = if let Some(dot) = dot_pos {
        let whole_str: String = chars[start..dot].iter().map(|(_, ch)| ch).collect();
        let frac_str: String = chars[dot + 1..pct_i].iter().map(|(_, ch)| ch).collect();
        let whole: u32 = whole_str.parse().ok()?;
        let mut frac_scaled: u32 = 0;
        let mut place: u32 = 1_000;
        for ch in frac_str.chars().take(4) {
            frac_scaled += ch.to_digit(10)? * place;
            place /= 10;
        }
        whole.checked_mul(10_000)?.checked_add(frac_scaled)?
    } else {
        let num_str: String = chars[start..pct_i].iter().map(|(_, ch)| ch).collect();
        let whole: u32 = num_str.parse().ok()?;
        whole.checked_mul(10_000)?
    };

    let after_pct = &line[chars[pct_i].0 + 1..];
    let phase = extract_phase(line);
    let downloaded_bytes =
        parse_downloaded_bytes(after_pct).or_else(|| parse_downloaded_bytes(line));
    let rate = parse_transfer_rate(after_pct);

    Some(ProgressSample {
        percent_ten_thousandths,
        phase,
        downloaded_bytes,
        rate,
    })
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
    reviewed_ref: &str,
    scope: MutationScope,
    delete_data: bool,
) -> Result<Vec<String>, String> {
    let mut args = crate::flatpak_args::FlatpakArgs::new("uninstall");
    if delete_data {
        args.options([scope.option(), "-y", "--delete-data"]);
    } else {
        args.options([scope.option(), "-y"]);
    }
    crate::flatpak_args::validate_app_id(app_id)?;
    let fields = reviewed_ref.split('/').collect::<Vec<_>>();
    if !matches!(fields.as_slice(), ["app", id, arch, branch] if *id == app_id && !arch.is_empty() && !branch.is_empty())
    {
        return Err("Invalid application ref".into());
    }
    args.literal_operand(reviewed_ref);
    Ok(args.finish())
}

/// Streaming uninstall. Uninstall emits far fewer progress lines than an
/// install, but routing it through the same path means the Activity section
/// shows one uniform row shape for every operation kind.
pub(crate) fn uninstall_streaming(
    program: &Path,
    app_id: &str,
    reviewed_ref: &str,
    scope: MutationScope,
    delete_data: bool,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<(), String> {
    let args = uninstall_args(app_id, reviewed_ref, scope, delete_data)?;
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

// Flatpak truncates its rate clock to whole seconds and a line can arrive late,
// so two samples this far apart may share one elapsed value.
const RATE_CLOCK_SLACK_SECS: f64 = 1.5;
// Flatpak backdates an OCI pull's rate clock by two seconds.
const RATE_ORIGIN_BACKDATE_SECS: f64 = 2.0;
const RATE_HISTORY_MAX: usize = 256;

#[derive(Clone, Copy)]
struct RatePoint {
    // An upper bound: the rate clock cannot start before the process.
    max_elapsed_secs: f64,
    max_bps: f64,
}

// Flatpak shows the cumulative average `transferred / elapsed` from a clock
// that starts at an unknown time, so a later rate proves new bytes only when no
// clock origin and no display rounding lets both samples share one total.
fn rate_proves_new_bytes(earlier: RatePoint, later: TransferRate, gap_secs: f64) -> bool {
    let min_gap = (gap_secs - RATE_CLOCK_SLACK_SECS).max(0.0);
    later.min_bps() * (earlier.max_elapsed_secs + min_gap)
        > earlier.max_bps * earlier.max_elapsed_secs
}

struct StreamProgressTracker {
    started: std::time::Instant,
    last_line: Option<String>,
    last_status: Option<String>,
    active_phase: Option<String>,
    percent_high_water: u32,
    downloaded_high_water: u64,
    // Samples in the active phase since progress was last proven.
    rate_history: Vec<RatePoint>,
}

impl StreamProgressTracker {
    fn new(started: std::time::Instant) -> Self {
        Self {
            started,
            last_line: None,
            last_status: None,
            active_phase: None,
            percent_high_water: 0,
            downloaded_high_water: 0,
            rate_history: Vec::new(),
        }
    }

    fn enter_phase(&mut self, phase: Option<String>) -> bool {
        if phase.is_none() || self.active_phase == phase {
            return false;
        }
        self.active_phase = phase;
        self.percent_high_water = 0;
        self.downloaded_high_water = 0;
        self.rate_history.clear();
        true
    }

    fn max_elapsed_secs(&self, now: std::time::Instant) -> f64 {
        now.saturating_duration_since(self.started).as_secs_f64() + RATE_ORIGIN_BACKDATE_SECS
    }

    fn observe(&mut self, line: &[u8], key: &str) -> (Option<ProgressUpdate>, bool) {
        self.observe_at(line, key, std::time::Instant::now())
    }

    // `made_progress` is true only when the line proves the operation moved
    // since progress was last proven. Flatpak draws the bar from the integer
    // percentage at a width that can change on its own, so it is not evidence.
    fn observe_at(
        &mut self,
        line: &[u8],
        key: &str,
        now: std::time::Instant,
    ) -> (Option<ProgressUpdate>, bool) {
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return (None, false);
        }
        let identical = self.last_line.as_deref() == Some(trimmed);
        if !identical {
            self.last_line = Some(trimmed.to_owned());
        }
        let Some(sample) = parse_flatpak_progress_sample(trimmed) else {
            let zero_rate = parse_transfer_rate(trimmed).is_some_and(|rate| !rate.is_positive());
            let advanced = !identical && !zero_rate && self.last_status.as_deref() != Some(trimmed);
            if advanced {
                self.enter_phase(extract_phase(trimmed));
                self.last_status = Some(trimmed.to_owned());
            }
            return (None, advanced);
        };
        let update = ProgressUpdate {
            app_id: key.to_owned(),
            progress: sample.progress(),
            message: sample
                .phase
                .clone()
                .unwrap_or_else(|| "Working…".to_owned()),
        };
        let zero_rate = sample.rate.is_some_and(|rate| !rate.is_positive());
        let new_phase = self.enter_phase(sample.phase.clone());
        let max_elapsed_secs = self.max_elapsed_secs(now);
        let advanced = !zero_rate
            && (new_phase
                || sample.percent_ten_thousandths > self.percent_high_water
                || sample
                    .downloaded_bytes
                    .is_some_and(|bytes| bytes > self.downloaded_high_water)
                || sample.rate.is_some_and(|rate| {
                    self.rate_history.iter().any(|earlier| {
                        rate_proves_new_bytes(
                            *earlier,
                            rate,
                            max_elapsed_secs - earlier.max_elapsed_secs,
                        )
                    })
                }));
        if advanced {
            self.percent_high_water = self.percent_high_water.max(sample.percent_ten_thousandths);
            self.downloaded_high_water = self
                .downloaded_high_water
                .max(sample.downloaded_bytes.unwrap_or(0));
            self.rate_history.clear();
        }
        if let Some(rate) = sample.rate
            && self.rate_history.len() < RATE_HISTORY_MAX
        {
            self.rate_history.push(RatePoint {
                max_elapsed_secs,
                max_bps: rate.max_bps(),
            });
        }
        (Some(update), advanced)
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
    let mut tracker = StreamProgressTracker::new(std::time::Instant::now());
    let output =
        process::run_owned_streaming_with_stall(request, cancellation, stall_timeout, |chunk| {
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
        });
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
