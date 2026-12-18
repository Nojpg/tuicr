use std::sync::mpsc::{self, Sender};

use super::*;
use crate::forge::GitCodeSubmitProgress;
use crate::forge::submit::{SubmitEvent, reconcile_guarded_operation, submit_guarded_review};
use crate::forge::traits::{PrSessionKey, PullRequestDetails, PullRequestTarget};
use crate::model::review::{
    GitCodeCommentOperation, GitCodeDraftRevision, GitCodePendingOperation, GitCodeRevision,
};
use crate::persistence::storage;
use crate::slug::same_pr_identity;

impl App {
    fn gitcode_key_is_current(&self, key: &PrSessionKey) -> bool {
        matches!(&self.diff_source, DiffSource::PullRequest(pr)
            if same_pr_identity(&pr.key, key) && pr.key.head_sha == key.head_sha)
    }

    pub(super) fn gitcode_reviewed_details(&self) -> Result<PullRequestDetails> {
        if self.pr_range_reload_rx.is_some()
            || self.pr_reload_rx.is_some()
            || self.displayed_gitcode_range.is_some()
            || Self::is_strict_commit_selection(self.commit_selection_range, self.pr_commits.len())
        {
            return Err(TuicrError::UnsupportedOperation(
                "GitCode comment submission requires the loaded cumulative PR diff".into(),
            ));
        }
        let details = self.gitcode_displayed_details().ok_or_else(|| {
            TuicrError::Forge(
                "GitCode displayed revision could not be verified. Reload the PR".into(),
            )
        })?;
        if details.is_read_only() || !details.state.eq_ignore_ascii_case("open") {
            return Err(TuicrError::Forge("GitCode PR is no longer open".into()));
        }
        Ok(details.clone())
    }

    fn gitcode_displayed_details(&self) -> Option<&PullRequestDetails> {
        let DiffSource::PullRequest(pr) = &self.diff_source else {
            return None;
        };
        let details = &self.pr_info.as_ref()?.details;
        let key = PrSessionKey::from_details(details);
        (key.repository.kind.requires_guarded_submission()
            && same_pr_identity(&key, &pr.key)
            && key.head_sha == pr.key.head_sha
            && GitCodeRevision::from_details(details).is_some())
        .then_some(details)
    }

    pub(super) fn gitcode_draft_revision(&self) -> Option<GitCodeDraftRevision> {
        let mut revision = GitCodeRevision::from_details(self.gitcode_displayed_details()?)?;
        if self.pr_range_reload_rx.is_some() {
            return None;
        }
        if let Some((base, head)) = &self.displayed_gitcode_range {
            revision.base_sha.clone_from(base);
            revision.head_sha.clone_from(head);
            return Some(GitCodeDraftRevision {
                revision,
                subset: true,
            });
        }
        if Self::is_strict_commit_selection(self.commit_selection_range, self.pr_commits.len()) {
            return None;
        }
        Some(GitCodeDraftRevision {
            revision,
            subset: false,
        })
    }

    pub(super) fn spawn_gitcode_submit(
        &mut self,
        snapshot: GitCodeSubmitSnapshot,
        in_flight: SubmitInFlightState,
        body: String,
    ) -> Result<()> {
        self.input_mode = InputMode::Normal;
        let approve = in_flight.event == SubmitEvent::Approve;
        if !approve && body.trim().is_empty() && in_flight.mappable.is_empty() {
            self.set_warning("Nothing to submit — no comments selected");
            return Ok(());
        }
        let current = self.gitcode_reviewed_details()?;
        let key = PrSessionKey::from_details(&snapshot.reviewed);
        if !same_pr_identity(&PrSessionKey::from_details(&current), &key)
            || GitCodeRevision::from_details(&current)
                != GitCodeRevision::from_details(&snapshot.reviewed)
        {
            return Err(TuicrError::Forge(
                "GitCode displayed revision changed. Review the current diff first".into(),
            ));
        }

        let body_ids: Vec<_> = in_flight
            .review_comment_ids
            .iter()
            .chain(&in_flight.summary_comment_ids)
            .cloned()
            .collect();
        if in_flight.review_comment_ids != snapshot.review_ids {
            return Err(drafts_changed());
        }
        let mut expected = HashMap::new();
        for local_id in body_ids
            .iter()
            .chain(in_flight.mappable.iter().map(|comment| &comment.comment_id))
        {
            let stored = snapshot.comments.get(local_id).ok_or_else(drafts_changed)?;
            expected.insert(local_id.clone(), stored.clone());
        }
        let path = self.save_current_session_merging_external()?;
        verify_drafts(&self.session, &expected, expected.keys())?;
        if storage::find_pending_gitcode_session(&key)?.is_some() {
            self.maybe_recover_gitcode_submit();
            return Ok(());
        }

        let origin = Arc::new(GitCodeSubmitOrigin {
            session: self.session.clone(),
            path,
            expected,
        });
        let (tx, rx) = mpsc::channel();
        self.pr_submit_rx = Some(rx);
        self.pr_submit_state = Some(in_flight.clone());
        self.message = None;
        std::thread::spawn(move || {
            let result = submit_guarded_review(
                &snapshot.reviewed,
                &body,
                &body_ids,
                &in_flight.mappable,
                approve,
                &mut |progress| request_progress(&tx, &origin, progress),
            );
            let _ = tx.send(PrSubmitEvent::GitCodeDone {
                result: result.map_err(|error| error.to_string()),
                recovery: false,
                pr_url: snapshot.reviewed.url,
            });
        });
        Ok(())
    }

    pub(super) fn persist_gitcode_submit_progress(
        &mut self,
        origin: &GitCodeSubmitOrigin,
        progress: GitCodeSubmitProgress,
    ) -> Result<()> {
        if let GitCodeSubmitProgress::Begin { operation, .. } = &progress {
            let details = self.gitcode_reviewed_details()?;
            if !same_pr_identity(&PrSessionKey::from_details(&details), &operation.target)
                || GitCodeRevision::from_details(&details).as_ref() != Some(&operation.revision)
            {
                return Err(TuicrError::Forge(
                    "GitCode displayed revision changed before submission".into(),
                ));
            }
        }
        let key = origin
            .session
            .pr_session_key
            .as_ref()
            .ok_or_else(journal_changed)?;
        let (_, _, ()) =
            storage::save_session_by_identity(&origin.session, Some(&origin.path), |persisted| {
                let mut session = verified_origin(persisted, origin)?;
                apply_progress(&mut session, &origin.expected, progress)?;
                session.updated_at = Utc::now();
                Ok((session, ()))
            })?;
        if self.gitcode_key_is_current(key) {
            self.reload_persisted_session_if_changed(true)?;
        }
        Ok(())
    }

    pub(super) fn maybe_recover_gitcode_submit(&mut self) -> bool {
        let DiffSource::PullRequest(pr) = &self.diff_source else {
            return false;
        };
        if !pr.key.repository.kind.requires_guarded_submission() {
            return false;
        }
        if self.pr_submit_rx.is_some() || self.pr_submit_state.is_some() {
            return true;
        }
        let pending = match storage::find_pending_gitcode_session(&pr.key) {
            Ok(Some(pending)) => pending,
            Ok(None) => return false,
            Err(error) => {
                self.set_error(format!(
                    "GitCode recovery could not read the local journal: {error}"
                ));
                return true;
            }
        };
        let (path, session) = pending;
        let Some(operation) = session.gitcode_pending_operation.clone() else {
            return false;
        };
        let pr_url = pr.url.clone();
        let approval = operation.operation == GitCodeCommentOperation::Approval;
        // A vote has no note ID. Its proof is the viewer’s vote on the same revision.
        if (!approval && operation.remote_id.is_none()) || operation_is_running(&operation) {
            self.set_error(recovery_prompt(&operation, &pr_url));
            return true;
        }

        let origin = Arc::new(GitCodeSubmitOrigin {
            session,
            path,
            expected: HashMap::new(),
        });
        let key = pr.key.clone();
        let target =
            PullRequestTarget::with_repository(key.repository.clone(), key.number, &pr_url);
        let (tx, rx) = mpsc::channel();
        self.pr_submit_rx = Some(rx);
        self.pr_submit_state = Some(SubmitInFlightState {
            event: if approval {
                SubmitEvent::Approve
            } else {
                SubmitEvent::Comment
            },
            mappable: Vec::new(),
            summary_comment_ids: Vec::new(),
            review_comment_ids: Vec::new(),
            moved_to_summary_count: 0,
            head_sha_snapshot: key.head_sha.clone(),
            pr_head_sha: key.head_sha,
            repository: key.repository.clone(),
            pr_number: key.number,
            started_at: Instant::now(),
        });
        std::thread::spawn(move || {
            let result = match reconcile_guarded_operation(&target, &operation) {
                Ok(true) => request_progress(
                    &tx,
                    &origin,
                    GitCodeSubmitProgress::Confirm {
                        operation_id: operation.id.clone(),
                    },
                ),
                Ok(false) => Err(TuicrError::Forge(recovery_prompt(&operation, &pr_url))),
                Err(error) => Err(TuicrError::Forge(format!(
                    "{} ({error})",
                    recovery_prompt(&operation, &pr_url)
                ))),
            };
            let _ = tx.send(PrSubmitEvent::GitCodeDone {
                result: result.map_err(|error| error.to_string()),
                recovery: true,
                pr_url,
            });
        });
        true
    }

    pub(super) fn finish_gitcode_submit(
        &mut self,
        result: std::result::Result<(), String>,
        recovery: bool,
        pr_url: &str,
    ) {
        let Some(in_flight) = self.pr_submit_state.clone() else {
            return;
        };
        let current = self.gitcode_key_is_current(&PrSessionKey::new(
            in_flight.repository.clone(),
            in_flight.pr_number,
            &in_flight.pr_head_sha,
        ));
        if current {
            // Keep the in-flight flag until refetch starts so it does not
            // schedule another automatic recovery of the same failed note.
            self.refetch_pr_threads();
        }
        self.pr_submit_state = None;
        if !current {
            return;
        }
        match result {
            Ok(()) if recovery && in_flight.event == SubmitEvent::Approve => {
                self.set_message(format!("Recovered GitCode approval — {pr_url}"))
            }
            Ok(()) if recovery => self.set_message(format!("Recovered GitCode comment — {pr_url}")),
            Ok(()) => {
                self.mark_pr_commits_reviewed_through(&in_flight.head_sha_snapshot);
                let outcome = if in_flight.event == SubmitEvent::Approve {
                    "Approved GitCode PR"
                } else {
                    "Submitted GitCode comments"
                };
                self.set_message(format!(
                    "{outcome} — {} inline, {} moved to summary, {} review-level — {pr_url}",
                    in_flight.mappable.len(),
                    in_flight.moved_to_summary_count,
                    in_flight.review_comment_ids.len(),
                ));
            }
            Err(error) => self.set_error(format!("Submit failed: {error}")),
        }
    }

    /// The reviewer inspected the PR and explicitly decided whether this
    /// unknown outcome should retire its drafts or allow a later submission.
    pub fn resolve_gitcode_submit(&mut self, assume_posted: bool) {
        let result = self.apply_gitcode_resolution(assume_posted);
        match result {
            Ok((_, true)) => {
                self.set_message("Cleared the pending GitCode approval. No vote was sent.")
            }
            Ok((_, false)) if assume_posted => {
                self.set_message("Recorded GitCode drafts as posted")
            }
            Ok((None, false)) => self
                .set_message("Cleared the pending GitCode attempt. Drafts can be submitted again"),
            Ok((Some(path), false)) => self.set_message(format!(
                "Cleared the pending GitCode attempt. Drafts are in the original review at {}",
                path.display(),
            )),
            Err(error) => self.set_error(format!("GitCode recovery failed: {error}")),
        }
    }

    fn apply_gitcode_resolution(&mut self, assume_posted: bool) -> Result<(Option<PathBuf>, bool)> {
        let DiffSource::PullRequest(pr) = &self.diff_source else {
            return Err(no_pending_operation());
        };
        if !pr.key.repository.kind.requires_guarded_submission() {
            return Err(no_pending_operation());
        }
        if self.pr_submit_rx.is_some() {
            return Err(TuicrError::Forge(
                "Wait for GitCode submission or recovery to finish".into(),
            ));
        }
        let (path, session) =
            storage::find_pending_gitcode_session(&pr.key)?.ok_or_else(no_pending_operation)?;
        let operation = session
            .gitcode_pending_operation
            .as_ref()
            .ok_or_else(no_pending_operation)?;
        let current = self.gitcode_key_is_current(&operation.target);
        let origin = GitCodeSubmitOrigin {
            session: session.clone(),
            path,
            expected: HashMap::new(),
        };
        storage::save_session_by_identity(&session, Some(&origin.path), |persisted| {
            let mut session = verified_origin(persisted, &origin)?;
            if session.gitcode_pending_operation.as_ref() != Some(operation) {
                return Err(journal_changed());
            }
            if operation_is_running(operation) {
                return Err(TuicrError::Forge(
                    "This GitCode operation is still being submitted by another session".into(),
                ));
            }
            if assume_posted && operation.operation != GitCodeCommentOperation::Approval {
                lock_confirmed_drafts(&mut session, &operation.local_ids, None);
            }
            session.gitcode_pending_operation = None;
            session.updated_at = Utc::now();
            Ok((session, ()))
        })?;
        if current {
            self.reload_persisted_session_if_changed(true)?;
        }
        Ok((
            (!current).then_some(origin.path),
            operation.operation == GitCodeCommentOperation::Approval,
        ))
    }
}

fn request_progress(
    tx: &Sender<PrSubmitEvent>,
    origin: &Arc<GitCodeSubmitOrigin>,
    progress: GitCodeSubmitProgress,
) -> Result<()> {
    let (ack, result) = mpsc::sync_channel(0);
    tx.send(PrSubmitEvent::GitCodeProgress {
        origin: Arc::clone(origin),
        progress,
        ack,
    })
    .map_err(|_| journal_changed())?;
    result.recv().map_err(|_| journal_changed())?
}

fn verified_origin(
    persisted: Option<ReviewSession>,
    origin: &GitCodeSubmitOrigin,
) -> Result<ReviewSession> {
    let session = persisted.ok_or_else(journal_changed)?;
    let Some((saved, expected)) = session
        .pr_session_key
        .as_ref()
        .zip(origin.session.pr_session_key.as_ref())
    else {
        return Err(journal_changed());
    };
    if session.id != origin.session.id
        || !same_pr_identity(saved, expected)
        || saved.head_sha != expected.head_sha
    {
        return Err(journal_changed());
    }
    Ok(session)
}

fn apply_progress(
    session: &mut ReviewSession,
    expected: &HashMap<String, StoredComment>,
    progress: GitCodeSubmitProgress,
) -> Result<()> {
    let operation_id = match progress {
        GitCodeSubmitProgress::Begin { operation, first } => {
            if session.gitcode_pending_operation.is_some() {
                return Err(TuicrError::Forge(
                    "GitCode has a pending operation that needs reconciliation".into(),
                ));
            }
            let key = session
                .pr_session_key
                .as_ref()
                .ok_or_else(journal_changed)?;
            if key.head_sha != operation.target.head_sha
                || !same_pr_identity(key, &operation.target)
            {
                return Err(journal_changed());
            }
            if operation.operation == GitCodeCommentOperation::Approval
                && (!operation.local_ids.is_empty()
                    || operation.remote_id.is_some()
                    || operation.viewer_id.as_deref().is_none_or(str::is_empty))
            {
                return Err(journal_changed());
            }
            if first {
                verify_drafts(session, expected, expected.keys())?;
            } else {
                verify_drafts(session, expected, operation.local_ids.iter())?;
            }
            session.gitcode_pending_operation = Some(*operation);
            return Ok(());
        }
        GitCodeSubmitProgress::Acknowledge {
            operation_id,
            ref note_id,
        } => {
            let pending = pending_operation(session, &operation_id)?;
            if pending.operation == GitCodeCommentOperation::Approval {
                return Err(journal_changed());
            }
            if pending.remote_id.as_ref().is_some_and(|id| id != note_id) {
                return Err(journal_changed());
            }
            pending.remote_id = Some(note_id.clone());
            return Ok(());
        }
        GitCodeSubmitProgress::Confirm { operation_id } => {
            let pending = pending_operation(session, &operation_id)?;
            if pending.operation != GitCodeCommentOperation::Approval {
                let note_id = pending.remote_id.clone().ok_or_else(journal_changed)?;
                let local_ids = pending.local_ids.clone();
                lock_confirmed_drafts(session, &local_ids, Some(&note_id));
            }
            operation_id
        }
        GitCodeSubmitProgress::Reject { operation_id } => operation_id,
        GitCodeSubmitProgress::Release { operation_id } => {
            // A rejected operation was already cleared and a competing
            // writer may have reserved another before this cleanup arrives.
            if let Some(pending) = session.gitcode_pending_operation.as_mut()
                && pending.id == operation_id
            {
                pending.owner_pid = None;
            }
            return Ok(());
        }
    };
    pending_operation(session, &operation_id)?;
    session.gitcode_pending_operation = None;
    Ok(())
}

fn pending_operation<'a>(
    session: &'a mut ReviewSession,
    operation_id: &str,
) -> Result<&'a mut GitCodePendingOperation> {
    session
        .gitcode_pending_operation
        .as_mut()
        .filter(|operation| operation.id == operation_id)
        .ok_or_else(journal_changed)
}

fn verify_drafts<'a>(
    session: &ReviewSession,
    expected: &HashMap<String, StoredComment>,
    ids: impl Iterator<Item = &'a String>,
) -> Result<()> {
    let stored = App::collect_stored_comments(session);
    for id in ids {
        let current = stored.get(id).filter(|item| !item.comment.is_locked());
        if current.is_none() || current != expected.get(id) {
            return Err(drafts_changed());
        }
    }
    Ok(())
}

fn lock_confirmed_drafts(session: &mut ReviewSession, ids: &[String], note_id: Option<&str>) {
    use crate::model::comment::CommentLifecycleState;
    for comment in session
        .review_comments
        .iter_mut()
        .chain(session.files.values_mut().flat_map(|file| {
            file.file_comments
                .iter_mut()
                .chain(file.line_comments.values_mut().flatten())
        }))
    {
        if ids.contains(&comment.id) && !comment.is_locked() {
            comment.lifecycle_state = CommentLifecycleState::Submitted;
            comment.remote_comment_id = note_id.map(str::to_string);
        }
    }
}

fn operation_is_running(operation: &GitCodePendingOperation) -> bool {
    operation.owner_pid.is_some_and(storage::process_is_running)
}

fn recovery_prompt(operation: &GitCodePendingOperation, pr_url: &str) -> String {
    if operation.operation == GitCodeCommentOperation::Approval {
        return format!(
            "GitCode approval needs reconciliation for @{} — inspect {pr_url}, then use :submit assume-posted or :submit retry-pending",
            operation.viewer
        );
    }
    format!(
        "GitCode comment needs reconciliation ({}) — inspect {pr_url}, then use :submit assume-posted or :submit retry-pending",
        operation.operation,
    )
}

fn journal_changed() -> TuicrError {
    TuicrError::Forge(
        "GitCode submit journal changed. Reload the PR and check the pending operation".into(),
    )
}

fn drafts_changed() -> TuicrError {
    TuicrError::Forge("GitCode drafts changed since preflight. Review them and submit again".into())
}

fn no_pending_operation() -> TuicrError {
    TuicrError::Forge("No pending GitCode submission for this PR".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (ReviewSession, GitCodePendingOperation) {
        let target = PrSessionKey::new(
            ForgeRepository {
                kind: crate::forge::traits::ForgeKind::GitCode,
                host: "gitcode.com".into(),
                owner: "owner".into(),
                name: "repo".into(),
            },
            7,
            "head",
        );
        let mut session = ReviewSession::new(
            PathBuf::from("forge:gitcode.com/owner/repo"),
            "base".into(),
            None,
            SessionDiffSource::PullRequest,
        );
        session.pr_session_key = Some(target.clone());
        session
            .review_comments
            .push(Comment::new("review body".into(), CommentType::None, None));
        let pending = GitCodePendingOperation {
            id: "attempt".into(),
            target,
            revision: GitCodeRevision {
                base_sha: "base".into(),
                start_sha: "start".into(),
                head_sha: "head".into(),
            },
            operation: GitCodeCommentOperation::Summary,
            local_ids: vec![session.review_comments[0].id.clone()],
            payload_sha256: "payload".into(),
            viewer: "reviewer".into(),
            viewer_id: None,
            remote_id: None,
            owner_pid: Some(std::process::id()),
        };
        (session, pending)
    }

    #[test]
    fn journal_keeps_an_acknowledged_operation_until_confirmation_after_restart() {
        let (mut session, pending) = fixture();
        let expected = App::collect_stored_comments(&session);
        apply_progress(
            &mut session,
            &expected,
            GitCodeSubmitProgress::Begin {
                operation: Box::new(pending.clone()),
                first: true,
            },
        )
        .unwrap();
        assert!(
            apply_progress(
                &mut session,
                &expected,
                GitCodeSubmitProgress::Begin {
                    operation: Box::new(pending.clone()),
                    first: true,
                },
            )
            .is_err()
        );
        assert!(
            apply_progress(
                &mut session,
                &expected,
                GitCodeSubmitProgress::Confirm {
                    operation_id: pending.id.clone()
                },
            )
            .is_err()
        );

        apply_progress(
            &mut session,
            &expected,
            GitCodeSubmitProgress::Acknowledge {
                operation_id: pending.id.clone(),
                note_id: "opaque-note-99".into(),
            },
        )
        .unwrap();
        apply_progress(
            &mut session,
            &expected,
            GitCodeSubmitProgress::Release {
                operation_id: pending.id.clone(),
            },
        )
        .unwrap();
        let mut restarted: ReviewSession =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        assert!(!restarted.review_comments[0].is_locked());
        assert_eq!(
            restarted
                .gitcode_pending_operation
                .as_ref()
                .unwrap()
                .remote_id
                .as_deref(),
            Some("opaque-note-99"),
        );
        assert!(
            restarted
                .gitcode_pending_operation
                .as_ref()
                .unwrap()
                .owner_pid
                .is_none()
        );
        assert_eq!(restarted.clear_comments(ClearScope::CommentsOnly), (0, 0));
        apply_progress(
            &mut restarted,
            &HashMap::new(),
            GitCodeSubmitProgress::Confirm {
                operation_id: pending.id,
            },
        )
        .unwrap();
        assert!(restarted.gitcode_pending_operation.is_none());
        assert!(restarted.review_comments[0].is_locked());
        assert_eq!(
            restarted.review_comments[0].remote_comment_id.as_deref(),
            Some("opaque-note-99")
        );
        assert_eq!(restarted.review_comments[0].remote_review_id, None);
    }

    #[test]
    fn bare_approval_survives_restart_without_a_note_or_local_drafts() {
        let (mut session, mut pending) = fixture();
        session.review_comments.clear();
        pending.operation = GitCodeCommentOperation::Approval;
        pending.local_ids.clear();
        pending.viewer_id = Some("123".into());
        let progress = |operation| GitCodeSubmitProgress::Begin {
            operation: Box::new(operation),
            first: true,
        };
        apply_progress(&mut session, &HashMap::new(), progress(pending.clone())).unwrap();
        let mut restarted: ReviewSession =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        assert_eq!(restarted.gitcode_pending_operation.as_ref(), Some(&pending));
        assert!(
            apply_progress(&mut restarted, &HashMap::new(), progress(pending.clone())).is_err()
        );
        assert!(
            apply_progress(
                &mut restarted,
                &HashMap::new(),
                GitCodeSubmitProgress::Acknowledge {
                    operation_id: pending.id.clone(),
                    note_id: "unrelated-note".into()
                }
            )
            .is_err()
        );
        apply_progress(
            &mut restarted,
            &HashMap::new(),
            GitCodeSubmitProgress::Confirm {
                operation_id: pending.id,
            },
        )
        .unwrap();
        assert!(restarted.gitcode_pending_operation.is_none());
        assert!(restarted.review_comments.is_empty());
    }

    #[test]
    fn journal_refuses_changed_drafts_and_explicit_rejection_releases_them() {
        let (mut session, pending) = fixture();
        let expected = App::collect_stored_comments(&session);
        session.review_comments[0].content.push('!');
        assert_eq!(
            apply_progress(
                &mut session,
                &expected,
                GitCodeSubmitProgress::Begin {
                    operation: Box::new(pending.clone()),
                    first: true,
                },
            )
            .unwrap_err()
            .to_string(),
            drafts_changed().to_string(),
        );
        assert!(session.gitcode_pending_operation.is_none());

        session.review_comments[0].content.pop();
        apply_progress(
            &mut session,
            &expected,
            GitCodeSubmitProgress::Begin {
                operation: Box::new(pending.clone()),
                first: true,
            },
        )
        .unwrap();
        apply_progress(
            &mut session,
            &expected,
            GitCodeSubmitProgress::Reject {
                operation_id: pending.id,
            },
        )
        .unwrap();
        assert!(session.gitcode_pending_operation.is_none());
        assert!(!session.review_comments[0].is_locked());
    }
}
