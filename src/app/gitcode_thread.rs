//! Replies and resolution are immediate discussion actions, separate from review drafts.
use super::*;
use crate::forge::traits::{ForgeKind, PullRequestDetails};
use std::sync::mpsc::{self, TryRecvError};

pub(crate) struct ThreadAction {
    pr: PullRequestDetails,
    discussion: String,
    root: String,
    pub(crate) subject: String,
    pub(crate) reply: Option<String>,
}

pub(super) struct ThreadWrite {
    pr: PullRequestDetails,
    replying: bool,
    result: mpsc::Receiver<Result<()>>,
}

impl App {
    pub fn begin_gitcode_thread(&mut self, reply: Option<&str>) {
        if !self
            .forge_kind()
            .is_some_and(ForgeKind::supports_thread_updates)
        {
            self.set_warning("Thread actions require a GitCode PR");
            return;
        }
        if self.gitcode_thread_write.is_some()
            || self.pr_submit_rx.is_some()
            || self.pr_open_rx.is_some()
            || self.forge_review_threads_loading
        {
            self.set_warning("Wait for the current PR operation to finish");
            return;
        }
        let pr = match self.gitcode_reviewed_details() {
            Ok(details) => details,
            Err(e) => {
                self.set_warning(e.to_string());
                return;
            }
        };
        let thread = self
            .line_annotations
            .get(self.diff_state.cursor_line)
            .and_then(|line| match line {
                AnnotatedLine::RemoteThreadLine { thread_idx, .. }
                    if self.focused_panel == FocusedPanel::Diff =>
                {
                    self.forge_review_threads.get(*thread_idx)
                }
                _ => None,
            });
        let Some((thread, root)) = thread.and_then(|t| t.comments.first().map(|r| (t, r))) else {
            self.set_warning("Place the diff cursor on a GitCode thread or reply");
            return;
        };
        if reply.is_none() && thread.path.is_empty() {
            self.set_warning("GitCode can only resolve inline discussions");
            return;
        }
        if reply.is_none() && thread.is_resolved {
            self.set_warning("GitCode thread is already resolved");
            return;
        }
        let action = ThreadAction {
            pr,
            discussion: thread.id.clone(),
            root: root.id.clone(),
            subject: format!(
                "@{} · {}",
                root.author.as_deref().unwrap_or("unknown"),
                root.body
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(100)
                    .collect::<String>()
            ),
            reply: reply.map(str::to_owned),
        };
        if reply == Some("") {
            self.enter_review_comment_mode();
        } else {
            self.enter_confirm_mode(ConfirmAction::GitCodeThread);
        }
        self.gitcode_thread = Some(action);
    }

    pub(super) fn preview_gitcode_reply(&mut self, body: String) {
        let Some(mut action) = self.gitcode_thread.take() else {
            return;
        };
        self.exit_comment_mode();
        action.reply = Some(body);
        self.gitcode_thread = Some(action);
        self.enter_confirm_mode(ConfirmAction::GitCodeThread);
    }

    pub fn confirm_gitcode_thread(&mut self) {
        let Some(action) = self.gitcode_thread.take() else {
            return;
        };
        if self.gitcode_thread_write.is_some()
            || self.pr_submit_rx.is_some()
            || self.gitcode_reviewed_details().as_ref().ok() != Some(&action.pr)
            || !self.forge_review_threads.iter().any(|t| {
                t.id == action.discussion && t.comments.first().is_some_and(|r| r.id == action.root)
            })
        {
            self.set_warning("GitCode thread changed. Reload the PR before sending");
            return;
        }
        let (tx, result) = mpsc::channel();
        self.gitcode_thread_write = Some(ThreadWrite {
            pr: action.pr.clone(),
            replying: action.reply.is_some(),
            result,
        });
        self.set_message("Updating GitCode thread…");
        let options = self.forge_backend_options;
        std::thread::spawn(move || {
            let backend = crate::forge::create_forge_backend(&action.pr.repository, None, options);
            let _ = tx.send(backend.update_review_thread(
                &action.pr,
                &action.discussion,
                &action.root,
                action.reply.as_deref(),
            ));
        });
    }

    pub fn poll_gitcode_thread(&mut self) {
        let Some(write) = self.gitcode_thread_write.as_ref() else {
            return;
        };
        let result = match write.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(TuicrError::Forge(
                "GitCode outcome unknown. Check the thread before retrying".into(),
            )),
            Ok(result) => result,
        };
        let write = self.gitcode_thread_write.take().unwrap();
        let same_pr = self
            .forge_kind()
            .is_some_and(ForgeKind::supports_thread_updates)
            && self.pr_info.as_ref().is_some_and(|info| {
                let current = &info.details;
                current.repository == write.pr.repository
                    && current.number == write.pr.number
                    && current.head_sha == write.pr.head_sha
            });
        match result {
            Ok(()) => {
                if same_pr {
                    self.refetch_pr_threads();
                    self.rebuild_annotations();
                }
                let message = if write.replying {
                    "GitCode reply posted"
                } else {
                    "GitCode thread resolved"
                };
                self.set_message(format!("{message} · {}", write.pr.url));
            }
            Err(error) => self.set_error(format!("{error} · {}", write.pr.url)),
        }
    }
}
