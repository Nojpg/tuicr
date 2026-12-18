use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{Result, TuicrError};
use crate::forge::percent_encode_component;
use crate::forge::remote_comments::{RemoteCommentSide, RemoteReviewComment, RemoteReviewThread};
use crate::forge::traits::{ForgeBackend, PullRequestDetails, PullRequestTarget};
use crate::model::review::GitCodeRevision;

use super::api::{GcApiError, forge};
use super::gc::{GitCodeGcBackend, parallel_ordered, pr_endpoint, repository_endpoint};
use super::models::{Actor, Number, optional_date};

#[derive(Debug, Default, Deserialize)]
struct Note {
    id: Option<Number>,
    #[serde(alias = "noteId")]
    note_id: Option<Number>,
    discussion_id: Option<Number>,
    body: String,
    user: Option<Actor>,
    author: Option<Actor>,
    #[serde(default, deserialize_with = "optional_date")]
    created_at: Option<DateTime<Utc>>,
    html_url: Option<String>,
    comment_type: Option<String>,
    resolved: Option<bool>,
    is_outdated: Option<bool>,
    diff_position: Option<Position>,
    position: Option<Value>,
    reply: Option<Vec<Note>>,
}

#[derive(Debug, Deserialize)]
struct Position {
    path: Option<String>,
    new_path: Option<String>,
    old_path: Option<String>,
    old_line: Option<Number>,
    new_line: Option<Number>,
    start_new_line: Option<Number>,
    head_sha: Option<String>,
    base_sha: Option<String>,
    start_sha: Option<String>,
}

#[derive(Deserialize)]
struct ReplyAcknowledgement {
    // The response's plain "id" identifies the discussion, not the new note.
    #[serde(alias = "noteId")]
    note_id: Number,
}

impl Note {
    fn id(&self) -> Result<String> {
        self.note_id
            .as_ref()
            .or(self.id.as_ref())
            .map(Number::id)
            .filter(|id| !id.is_empty() && id != "." && id != "..")
            .ok_or_else(|| forge("GitCode returned a discussion comment without a usable ID."))
    }

    fn is_inline(&self) -> bool {
        self.diff_position.is_some()
            || self
                .position
                .as_ref()
                .is_some_and(|position| position.is_object())
            || matches!(
                self.comment_type.as_deref(),
                Some("diff_comment" | "DiffNote")
            )
    }

    fn position(&mut self) -> Result<Option<Position>> {
        if self.diff_position.is_some() {
            return Ok(self.diff_position.take());
        }
        self.position
            .take()
            .filter(Value::is_object)
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| forge("GitCode returned a malformed discussion position."))
            })
            .transpose()
    }

    fn into_comment(
        self,
        pr: &PullRequestDetails,
        id: String,
        parent: Option<String>,
    ) -> RemoteReviewComment {
        let url = self
            .html_url
            .unwrap_or_else(|| format!("{}#note_{}", pr.url, percent_encode_component(&id)));
        RemoteReviewComment {
            id,
            body: self.body,
            author: self.user.or(self.author).and_then(Actor::label),
            created_at: self.created_at,
            in_reply_to: parent,
            url,
            is_draft: false,
        }
    }
}

impl Position {
    fn outdated(&self, pr: &PullRequestDetails) -> bool {
        self.head_sha.as_deref() != Some(pr.head_sha.as_str())
            || self
                .base_sha
                .as_ref()
                .is_some_and(|sha| sha != &pr.base_sha)
            || self
                .start_sha
                .as_ref()
                .is_some_and(|sha| Some(sha) != pr.diff_start_sha.as_ref())
    }

    fn location(self) -> (String, Option<u32>, RemoteCommentSide) {
        let new_line = positive_line(self.new_line.or(self.start_new_line));
        let old_line = positive_line(self.old_line);
        let (line, side) = match (new_line, old_line) {
            (None, Some(line)) => (Some(line), RemoteCommentSide::Left),
            (line, _) => (line, RemoteCommentSide::Right),
        };
        // A renamed file is keyed by its new path even for old-side rows.
        let path = [self.new_path, self.path, self.old_path]
            .into_iter()
            .flatten()
            .find(|path| !path.is_empty() && path != "/dev/null")
            .unwrap_or_default();
        (path, line, side)
    }
}

fn positive_line(line: Option<Number>) -> Option<u32> {
    u32::try_from(line?.value()?).ok().filter(|line| *line > 0)
}

impl GitCodeGcBackend {
    pub(crate) fn update_thread(
        &self,
        pr: &PullRequestDetails,
        discussion_id: &str,
        root_id: &str,
        reply: Option<&str>,
    ) -> Result<()> {
        if !valid_thread_id(discussion_id) || !valid_thread_id(root_id) {
            return Err(forge(
                "GitCode discussion identity is unavailable. Reload the PR.",
            ));
        }
        if reply.is_some_and(|body| body.trim().is_empty()) {
            return Err(TuicrError::InvalidInput(
                "GitCode requires a nonempty reply.".into(),
            ));
        }
        let revision = GitCodeRevision::from_details(pr).ok_or_else(stale_thread_revision)?;
        if pr.is_read_only() || pr.number == 0 || !pr.state.eq_ignore_ascii_case("open") {
            return Err(stale_thread_revision());
        }
        let repository = self.repository(Some(pr.repository.clone()))?;
        let endpoint = pr_endpoint(&repository, pr.number);
        let comments = format!("{endpoint}/comments");
        let root = self.thread_root(&comments, discussion_id, root_id)?;
        let target = PullRequestTarget::with_repository(repository, pr.number, pr.url.clone());
        let latest = self.get_pull_request(target)?;
        if latest.is_read_only()
            || !latest.state.eq_ignore_ascii_case("open")
            || GitCodeRevision::from_details(&latest).as_ref() != Some(&revision)
        {
            return Err(stale_thread_revision());
        }

        let observe_update = || {
            self.thread_root(&comments, discussion_id, root_id)
                .map_err(|error| match error {
                    TuicrError::ForgeLimit(detail) => {
                        TuicrError::ForgeLimit(format!("{UNCONFIRMED_THREAD_UPDATE} {detail}"))
                    }
                    _ => unconfirmed_thread_update(),
                })
        };
        let discussion = percent_encode_component(discussion_id);
        let verified = if let Some(body) = reply {
            let mut existing_ids = HashSet::from([root_id.to_string()]);
            collect_reply_ids(&root, &mut existing_ids)?;
            let ack: ReplyAcknowledgement = self
                .api
                .post(
                    &format!("{endpoint}/discussions/{discussion}/comments"),
                    &json!({"body": body}),
                )
                .map_err(thread_write_error)?;
            let id = ack.note_id.id();
            if !valid_thread_id(&id) || id == discussion_id || existing_ids.contains(&id) {
                return Err(unconfirmed_thread_update());
            }
            observe_update()?
                .reply
                .as_deref()
                .unwrap_or_default()
                .iter()
                .any(|note| {
                    note.id().is_ok_and(|note_id| note_id == id)
                        && note.body == body
                        && note
                            .discussion_id
                            .as_ref()
                            .is_none_or(|value| value.id() == discussion_id)
                })
        } else {
            if !root.is_inline() || root.resolved.is_none() {
                return Err(forge(
                    "GitCode can only resolve an inline discussion with a known state.",
                ));
            }
            if root.resolved == Some(true) {
                return Ok(());
            }
            self.api
                .put(
                    &format!("{comments}/{discussion}"),
                    &json!({"resolved": true}),
                )
                .map_err(thread_write_error)?;
            observe_update()?.resolved == Some(true)
        };
        if !verified {
            return Err(unconfirmed_thread_update());
        }
        Ok(())
    }

    fn thread_root(&self, endpoint: &str, discussion_id: &str, root_id: &str) -> Result<Note> {
        let notes: Vec<Note> = self.api.paged(endpoint)?;
        let mut reply_ids = HashSet::new();
        for note in &notes {
            collect_reply_ids(note, &mut reply_ids)?;
        }
        let mut roots = notes.into_iter().filter(|note| {
            note.id()
                .is_ok_and(|id| id == root_id && !reply_ids.contains(&id))
        });
        let root = roots.next().filter(|root| {
            roots.next().is_none()
                && root
                    .discussion_id
                    .as_ref()
                    .is_some_and(|value| value.id() == discussion_id)
        });
        root.ok_or_else(|| {
            forge("GitCode could not verify the discussion belongs to this PR. Reload the PR.")
        })
    }

    pub(super) fn read_threads(&self, pr: &PullRequestDetails) -> Result<Vec<RemoteReviewThread>> {
        let repository = repository_endpoint(&pr.repository);
        let endpoint = format!("{repository}/pulls/{}/comments", pr.number);
        let roots: Vec<Note> = self.api.paged(&endpoint)?;
        let mut seen = HashSet::new();
        for root in &roots {
            collect_reply_ids(root, &mut seen)?;
        }
        let mut roots_with_ids = Vec::new();
        for note in roots {
            let id = note.id()?;
            if seen.insert(id.clone()) {
                roots_with_ids.push((id, note));
            }
        }

        let threads = parallel_ordered(&mut roots_with_ids, |(id, root)| {
            self.read_thread(pr, &repository, id, root)
        });
        threads.into_iter().collect()
    }

    fn read_thread(
        &self,
        pr: &PullRequestDetails,
        repository: &str,
        id: &str,
        root: &mut Note,
    ) -> Result<RemoteReviewThread> {
        let replies = root.reply.take().unwrap_or_default();
        let inline = root.is_inline();
        let mut detail = if inline {
            let endpoint = format!(
                "{repository}/pulls/comments/{}",
                percent_encode_component(id)
            );
            self.api.get::<Note>(&endpoint)?
        } else {
            // General conversations already contain the complete root and replies.
            return assemble_thread(pr, id, std::mem::take(root), replies, None, false);
        };
        let observed_id = detail.id()?;
        if observed_id != id {
            return Err(forge(
                "GitCode discussion detail did not match its listed comment.",
            ));
        }
        let listing_discussion = root.discussion_id.as_ref().map(Number::id);
        let detail_discussion = detail.discussion_id.as_ref().map(Number::id);
        if matches!((&listing_discussion, &detail_discussion), (Some(a), Some(b)) if a != b) {
            return Err(forge(
                "GitCode discussion identity changed while loading comments. Reload the PR.",
            ));
        }
        detail.discussion_id = detail.discussion_id.or_else(|| root.discussion_id.take());
        detail.resolved = detail.resolved.or(root.resolved);
        let position = detail.position()?;
        if position.is_none() && detail.is_outdated != Some(true) {
            return Err(forge(
                "GitCode inline discussion detail omitted its position.",
            ));
        }
        let outdated = detail.is_outdated.unwrap_or_default()
            || position
                .as_ref()
                .is_none_or(|position| position.outdated(pr));
        let position = match position {
            Some(position) => Some(position),
            None => root.position()?,
        };
        assemble_thread(pr, id, detail, replies, position, outdated)
    }
}

const UNCONFIRMED_THREAD_UPDATE: &str = "GitCode could not confirm the thread update. Inspect the discussion on GitCode before retrying.";

fn unconfirmed_thread_update() -> TuicrError {
    forge(UNCONFIRMED_THREAD_UPDATE)
}

fn stale_thread_revision() -> TuicrError {
    forge("GitCode PR state or revision changed. Reload the PR before updating the discussion.")
}

fn thread_write_error(error: GcApiError) -> TuicrError {
    match error {
        GcApiError::Rejected(400 | 401 | 403 | 404 | 405 | 410 | 413 | 415 | 422) => {
            error.into_error()
        }
        _ => unconfirmed_thread_update(),
    }
}

fn valid_thread_id(id: &str) -> bool {
    !id.trim().is_empty()
        && id.len() <= 256
        && !id.chars().any(char::is_control)
        && !matches!(id, "." | "..")
}

fn collect_reply_ids(note: &Note, seen: &mut HashSet<String>) -> Result<()> {
    for reply in note.reply.as_deref().unwrap_or_default() {
        seen.insert(reply.id()?);
        collect_reply_ids(reply, seen)?;
    }
    Ok(())
}

fn assemble_thread(
    pr: &PullRequestDetails,
    id: &str,
    root: Note,
    replies: Vec<Note>,
    position: Option<Position>,
    is_outdated: bool,
) -> Result<RemoteReviewThread> {
    let (path, line, side) = position
        .map(Position::location)
        .unwrap_or_else(|| (String::new(), None, RemoteCommentSide::Right));
    let discussion_id = root
        .discussion_id
        .as_ref()
        .map(Number::id)
        .unwrap_or_else(|| id.into());
    let is_resolved = root.resolved.unwrap_or_default();
    let mut comments = vec![root.into_comment(pr, id.into(), None)];
    let mut seen = HashSet::from([id.to_string()]);
    append_replies(pr, replies, id, &mut comments, &mut seen)?;
    Ok(RemoteReviewThread {
        id: discussion_id,
        path,
        line: if is_outdated { None } else { line },
        is_resolved,
        is_outdated,
        side,
        comments,
    })
}

fn append_replies(
    pr: &PullRequestDetails,
    replies: Vec<Note>,
    parent: &str,
    comments: &mut Vec<RemoteReviewComment>,
    seen: &mut HashSet<String>,
) -> Result<()> {
    for mut note in replies {
        let id = note.id()?;
        let nested = note.reply.take().unwrap_or_default();
        if seen.insert(id.clone()) {
            comments.push(note.into_comment(pr, id.clone(), Some(parent.into())));
            append_replies(pr, nested, &id, comments, seen)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use crate::forge::traits::ForgeRepository;
    use crate::process::CommandStreams;

    use super::super::api::{GcApi, GcCommandRunner};

    const PR: &str = "repos/octo/demo/pulls/1";
    const PR_ROW: &str = include_str!("../../../e2e/data/gitcode/pr.json");
    const STRUCTURED: &str = include_str!("../../../e2e/data/gitcode/structured.json");
    const DISCUSSION: &str = "discussion/test";
    const ROOT_ID: &str = "101";

    struct Write {
        suffix: &'static str,
        method: &'static str,
        payload: Value,
        status: u16,
        response: &'static str,
    }

    struct ThreadRunner {
        pages: Mutex<VecDeque<(usize, usize, Value)>>,
        write: Mutex<Option<Write>>,
    }

    impl GcCommandRunner for ThreadRunner {
        fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams> {
            assert_eq!(args[0], "api");
            let path = args[1].strip_prefix(PR).expect("wrong PR");
            let response = match path {
                "" => http(200, PR_ROW, ""),
                "/files.json" => http(200, STRUCTURED, ""),
                path if path.starts_with("/comments?page=") => {
                    let (page, total, body) = self
                        .pages
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("unexpected comments read");
                    assert_eq!(path, format!("/comments?page={page}&per_page=50"));
                    http(
                        200,
                        &body.to_string(),
                        &format!("X-Total-Count: {total}\r\n"),
                    )
                }
                _ => {
                    let write = self.write.lock().unwrap().take().expect("unexpected write");
                    assert_eq!(path, write.suffix);
                    assert!(args.ends_with(&["--method", write.method, "--input", "-"]));
                    assert_eq!(
                        serde_json::from_str::<Value>(stdin.expect("payload via stdin")).unwrap(),
                        write.payload
                    );
                    http(write.status, write.response, "")
                }
            };
            Ok(response)
        }
    }

    fn http(status: u16, body: &str, headers: &str) -> CommandStreams {
        CommandStreams {
            stdout: format!("HTTP/2 {status}\r\n{headers}\r\n{body}"),
            stderr: "provider-diagnostic-token".into(),
            status: Some(i32::from(status >= 400)),
        }
    }

    fn backend(
        pages: impl IntoIterator<Item = (usize, usize, Value)>,
        write: Option<Write>,
    ) -> (GitCodeGcBackend, PullRequestDetails) {
        let repository = ForgeRepository::gitcode("gitcode.com", "octo", "demo");
        let mut backend = GitCodeGcBackend::new(Some(repository));
        backend.api = GcApi::with_runner(ThreadRunner {
            pages: Mutex::new(pages.into_iter().collect()),
            write: Mutex::new(write),
        });
        let pr = backend
            .get_pull_request(PullRequestTarget::number(1, "1"))
            .unwrap();
        (backend, pr)
    }

    fn root(resolved: bool, replies: Value) -> Value {
        json!({
            "note_id": 101,
            "discussion_id": DISCUSSION,
            "body": "root",
            "comment_type": "diff_comment",
            "resolved": resolved,
            "reply": replies
        })
    }

    fn post_reply(response: &'static str) -> Write {
        Write {
            suffix: "/discussions/discussion%2Ftest/comments",
            method: "POST",
            payload: json!({"body": "reply\ntext"}),
            status: 201,
            response,
        }
    }

    #[test]
    fn confirms_reply_using_a_new_note_id_nested_on_the_root_on_a_later_page() {
        let existing = root(false, json!([]));
        let observed = root(false, json!([{"id": 102, "body": "reply\ntext"}]));
        let other = json!({"id": 100, "body": "different thread"});
        let (backend, pr) = backend(
            [
                (1, 1, json!([existing])),
                (1, 2, json!([other])),
                (2, 2, json!([observed])),
            ],
            Some(post_reply(r#"{"id":"discussion/test","noteId":102}"#)),
        );
        backend
            .update_thread(&pr, DISCUSSION, ROOT_ID, Some("reply\ntext"))
            .unwrap();
    }

    #[test]
    fn reply_acknowledgement_without_a_new_nested_note_is_uncertain() {
        let existing = root(false, json!([{"id": 103, "body": "reply\ntext"}]));
        for ack in [
            r#"{"id":"discussion/test","secret":"provider-response-token"}"#,
            r#"{"id":"discussion/test","note_id":103}"#,
            r#"{"id":"discussion/test","note_id":102}"#,
        ] {
            let (backend, pr) = backend(
                [
                    (1, 1, json!([existing])),
                    (1, 2, json!([existing, {"id": 102, "body": "reply\ntext"}])),
                ],
                Some(post_reply(ack)),
            );
            let error = backend
                .update_thread(&pr, DISCUSSION, ROOT_ID, Some("reply\ntext"))
                .unwrap_err()
                .to_string();
            assert!(error.contains(UNCONFIRMED_THREAD_UPDATE));
            assert!(!error.contains("token"));
        }
    }

    #[test]
    fn ambiguous_write_failure_is_redacted_and_never_replayed() {
        let mut write = post_reply(r#"{"message":"provider-response-token"}"#);
        write.status = 500;
        let (backend, pr) = backend([(1, 1, json!([root(false, json!([]))]))], Some(write));
        let error = backend
            .update_thread(&pr, DISCUSSION, ROOT_ID, Some("reply\ntext"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(UNCONFIRMED_THREAD_UPDATE));
        assert!(!error.contains("token"));
    }

    #[test]
    fn resolves_only_when_the_same_inline_root_is_observed_resolved() {
        for observed in [false, true] {
            let (backend, pr) = backend(
                [
                    (1, 1, json!([root(false, json!([]))])),
                    (1, 1, json!([root(observed, json!([]))])),
                ],
                Some(Write {
                    suffix: "/comments/discussion%2Ftest",
                    method: "PUT",
                    payload: json!({"resolved": true}),
                    status: 204,
                    response: "",
                }),
            );
            let result = backend.update_thread(&pr, DISCUSSION, ROOT_ID, None);
            if observed {
                result.unwrap();
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains(UNCONFIRMED_THREAD_UPDATE)
                );
            }
        }
    }

    #[test]
    fn refuses_writes_without_membership_or_exact_revision() {
        let (backend, pr) = backend(
            [(1, 1, json!([{"id": 101, "body": "no discussion ID"}]))],
            None,
        );
        let error = backend
            .update_thread(&pr, ROOT_ID, ROOT_ID, None)
            .unwrap_err();
        assert!(error.to_string().contains("belongs to this PR"));

        let (backend, mut pr) = self::backend([(1, 1, json!([root(false, json!([]))]))], None);
        pr.diff_start_sha = Some("f".repeat(40));
        let error = backend
            .update_thread(&pr, DISCUSSION, ROOT_ID, None)
            .unwrap_err();
        assert!(error.to_string().contains("state or revision changed"));
    }
}
