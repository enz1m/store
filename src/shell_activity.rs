use crate::model::OpKind;
use crate::{Message, STORE_ACTIVITY_PROVIDER, Store};
use enzui_activity::{CenterJobs, Job, Outcome, Publisher, Request, Status, Visibility};
use enzui_core::operation_activity::{ActivityKind, ActivityPhase};
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::{Task, window};
use std::collections::BTreeMap;

/// Failures the bar gets one by one. Of more it gets one entry for all: a
/// publisher has room for 16, running work included.
const MAX_FAILURES: usize = 8;

/// App and attempt of the failures that one entry of the bar stands for.
type Failed = Vec<(String, u64)>;

#[derive(Default)]
pub(crate) struct ShellActivity {
    publisher: Option<Publisher>,
    jobs: CenterJobs,
    /// Failures the bar shows, with their titles there.
    failures: BTreeMap<Failed, (Job, String)>,
    retries: Option<UnboundedSender<Failed>>,
    window: Option<window::Id>,
    pending: Option<String>,
    token: Option<String>,
}

impl ShellActivity {
    #[cfg(not(test))]
    pub(crate) fn production() -> Self {
        Self {
            publisher: Publisher::new("dev.enzim.Store").ok(),
            ..Self::default()
        }
    }

    pub(crate) fn bind_window(&mut self, window: window::Id) -> Task<Message> {
        if self.publisher.is_none() || self.window == Some(window) {
            return Task::none();
        }
        self.window = Some(window);
        self.token = None;
        self.pending = enzui_activity::new_window_token().ok();
        let retries = if self.retries.is_none() {
            let (sender, receiver) = unbounded();
            self.retries = Some(sender);
            Task::run(receiver, Message::FailedOperationsRetried)
        } else {
            Task::none()
        };
        let Some(tag) = self.pending.clone() else {
            return retries;
        };
        Task::batch([
            retries,
            iced::window::set_toplevel_tag(window, tag.clone())
                .map(move |queued| Message::ActivityWindowTagged(window, tag.clone(), queued)),
        ])
    }

    pub(crate) fn confirm_tag(&mut self, window: window::Id, tag: String, queued: bool) {
        if self.window == Some(window) && self.pending.as_deref() == Some(&tag) {
            self.token = queued.then_some(tag);
            self.pending = None;
        }
    }
}

impl Store {
    pub(crate) fn sync_shell_activity(&mut self) {
        let Some(publisher) = &self.shell_activity.publisher else {
            return;
        };
        self.shell_activity.jobs.sync(
            publisher,
            &self.activity_center,
            self.shell_activity.token.as_deref(),
            Visibility::WhenUnfocused,
            |row| {
                if row.key.provider != STORE_ACTIVITY_PROVIDER {
                    return None;
                }
                match row.kind {
                    // A failure is published on its own, with its reason.
                    ActivityKind::Other(verb) if row.phase != ActivityPhase::Failed => {
                        Some(verb.to_owned())
                    }
                    _ => None,
                }
            },
        );
        self.sync_failures();
    }

    /// Tells the bar of each failure whose notice is still open here.
    fn sync_failures(&mut self) {
        let open = self.toasts.ids();
        let mut told: Vec<(Failed, OpKind, String, String, bool)> = Vec::new();
        for notice in self
            .failure_notices
            .iter()
            .filter(|notice| open.contains(&notice.id))
        {
            let failed = self.operations.iter().filter(|op| {
                op.error.is_some() && notice.apps.contains(&(op.app_id.clone(), op.attempt))
            });
            if notice.apps.len() > MAX_FAILURES {
                told.push((
                    notice.apps.clone(),
                    notice.kind,
                    notice.title.clone(),
                    notice.reason.clone(),
                    failed.clone().any(|op| self.can_retry(op)),
                ));
                continue;
            }
            told.extend(failed.map(|op| {
                (
                    vec![(op.app_id.clone(), op.attempt)],
                    op.kind,
                    crate::ui::chrome::operation_failed_title(op.kind, &op.name),
                    crate::i18n::text(op.error.as_deref().unwrap_or_default()),
                    self.can_retry(op),
                )
            }));
        }
        let activity = &mut self.shell_activity;
        let Some(publisher) = &activity.publisher else {
            return;
        };
        let stays = |key: &Failed| told.iter().any(|(told, ..)| told == key);
        activity.failures.retain(|key, (_, title)| {
            // The bar keeps a failure when its publisher goes away. A cancelled
            // job of the same title tells it that this one was taken back.
            stays(key)
                || publisher
                    .start(Status::running(title.clone()))
                    .and_then(|job| job.finish(Outcome::Cancelled))
                    .is_err()
        });
        for (key, kind, title, reason, retry) in told {
            if activity.failures.contains_key(&key) {
                continue;
            }
            let title = fit(&title, 96);
            let status = Status {
                detail: fit(&reason, 160),
                window_token: activity.token.clone(),
                ..Status::running(title.clone())
            };
            let Ok(job) = publisher.start_with_visibility(status, Visibility::WhenUnfocused) else {
                continue;
            };
            // The bar counts failures of one kind together by their symbol.
            let _ = job.set_symbol(Some(match kind {
                OpKind::Install => "download",
                OpKind::Update => "arrow-down-to-line",
                OpKind::Uninstall => "trash-2",
            }));
            if retry && let Some(retries) = activity.retries.clone() {
                let key = key.clone();
                job.on_request(move |request| {
                    if request == Request::Retry {
                        let _ = retries.unbounded_send(key.clone());
                    }
                });
                let _ = job.set_retryable(true);
            }
            let _ = job.finish(Outcome::Failed);
            activity.failures.insert(key, (job, title));
        }
    }
}

/// `text` as the activity service takes it: no direction marks, at most `max` bytes.
fn fit(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() { ' ' } else { c })
    {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}
