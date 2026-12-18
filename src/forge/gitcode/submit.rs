use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::api::GcApiError;
use super::gc::{GitCodeGcBackend, repository_endpoint};
use crate::error::{Result, TuicrError};
use crate::forge::submit::{GhSide, InlineComment};
use crate::forge::traits::{ForgeBackend, PrSessionKey, PullRequestDetails, PullRequestTarget};
use crate::forge::{forge_path, percent_encode_component};
use crate::model::review::{GitCodeCommentOperation, GitCodePendingOperation, GitCodeRevision};

/// Each event requires a durable acknowledgement before GitCode can post
/// or proceed to the next operation.
#[derive(Debug)]
pub enum GitCodeSubmitProgress {
    Begin {
        operation: Box<GitCodePendingOperation>,
        first: bool,
    },
    Acknowledge {
        operation_id: String,
        note_id: String,
    },
    Confirm {
        operation_id: String,
    },
    Reject {
        operation_id: String,
    },
    Release {
        operation_id: String,
    },
}

#[derive(Serialize)]
struct NotePayload<'a> {
    body: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position_type: Option<&'static str>,
}

impl<'a> NotePayload<'a> {
    fn new(body: &'a str, operation: &'a GitCodeCommentOperation) -> Result<Self> {
        Ok(match operation {
            GitCodeCommentOperation::Summary => Self {
                body,
                path: None,
                position: None,
                position_type: None,
            },
            GitCodeCommentOperation::Inline { path, line, .. } => Self {
                body,
                path: Some(path),
                position: Some(*line),
                position_type: Some("text"),
            },
            GitCodeCommentOperation::Approval => {
                return Err(TuicrError::InvalidInput(
                    "GitCode approval has no comment payload".into(),
                ));
            }
        })
    }

    fn digest(&self) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
}

#[derive(Deserialize)]
struct StructuredDiff {
    code: u64,
    count: usize,
    diff_refs: GitCodeRevision,
    diffs: Vec<StructuredFile>,
}

#[derive(Deserialize)]
struct StructuredFile {
    statistic: FileStatistics,
    added_lines: Option<usize>,
    remove_lines: Option<usize>,
    content: Option<StructuredContent>,
}

#[derive(Deserialize)]
struct FileStatistics {
    new_path: String,
    additions: Option<usize>,
    deletions: Option<usize>,
    #[serde(default)]
    binary: bool,
    #[serde(default)]
    too_large: bool,
    #[serde(default)]
    deleted_file: bool,
}

#[derive(Deserialize)]
struct StructuredContent {
    #[serde(default)]
    text: Vec<StructuredRow>,
}

#[derive(Deserialize)]
struct StructuredRow {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    old_line: Value,
    #[serde(default)]
    new_line: Value,
}

impl StructuredDiff {
    fn validates(&self, revision: &GitCodeRevision, comments: &[InlineComment]) -> bool {
        if !matches!(self.code, 0 | 200)
            || self.count != self.diffs.len()
            || &self.diff_refs != revision
        {
            return false;
        }
        let mut verified_paths = HashMap::new();
        for comment in comments {
            let path = forge_path(&comment.path);
            if !verified_paths.contains_key(&path) {
                let mut matching = self
                    .diffs
                    .iter()
                    .filter(|file| file.statistic.new_path == path);
                let Some(file) = matching.next().filter(|_| matching.next().is_none()) else {
                    return false;
                };
                let Some(inline_lines) = file.inline_lines() else {
                    return false;
                };
                verified_paths.insert(path.clone(), inline_lines);
            }
            if verified_paths[&path].get(&comment.line) != Some(&comment.counterpart_line) {
                return false;
            }
        }
        true
    }
}

impl StructuredFile {
    fn inline_lines(&self) -> Option<HashMap<u32, Option<u32>>> {
        let stat = &self.statistic;
        if stat.binary || stat.too_large || stat.deleted_file {
            return None;
        }
        let mut seen_old = HashSet::new();
        let mut inline_lines = HashMap::new();
        let mut added = 0;
        let mut deleted = 0;
        for row in &self.content.as_ref()?.text {
            if row.kind.as_deref() == Some("match") {
                continue;
            }
            let old = structured_line(&row.old_line)?;
            let new = structured_line(&row.new_line)?;
            if new.is_some_and(|line| inline_lines.insert(line, old).is_some())
                || old.is_some_and(|line| !seen_old.insert(line))
            {
                return None;
            }
            match (row.kind.as_deref(), old, new) {
                (Some("new" | "added"), None, Some(_)) => added += 1,
                (Some("old" | "deleted"), Some(_), None) => {
                    deleted += 1;
                }
                (None | Some("context"), Some(_), Some(_)) => {}
                _ => return None,
            }
        }
        let matches_counts = |actual, primary, fallback| match (primary, fallback) {
            (Some(primary), Some(fallback)) => actual == primary && primary == fallback,
            (Some(expected), None) | (None, Some(expected)) => actual == expected,
            (None, None) => false,
        };
        (matches_counts(added, self.added_lines, stat.additions)
            && matches_counts(deleted, self.remove_lines, stat.deletions))
        .then_some(inline_lines)
    }
}

fn structured_line(line: &Value) -> Option<Option<u32>> {
    if line.is_null() {
        return Some(None);
    }
    match line.get("line_num")? {
        Value::Null => Some(None),
        Value::String(value) if value.is_empty() => Some(None),
        value => positive_line(value).map(Some),
    }
}

fn positive_line(value: &Value) -> Option<u32> {
    match value {
        Value::Number(number) => u32::try_from(number.as_u64()?).ok(),
        Value::String(number) if number.bytes().all(|byte| byte.is_ascii_digit()) => {
            number.parse().ok()
        }
        _ => None,
    }
    .filter(|&line| line > 0)
}

fn note_id(value: &Value) -> Option<String> {
    ["note_id", "noteId", "id"]
        .into_iter()
        .find_map(|field| opaque_id(&value[field]))
}

fn opaque_id(value: &Value) -> Option<String> {
    match value {
        Value::String(id)
            if !id.trim().is_empty()
                && id.len() <= 256
                && !id.chars().any(char::is_control)
                && !matches!(id.as_str(), "." | "..") =>
        {
            Some(id.clone())
        }
        Value::Number(id) if id.as_u64().is_some_and(|number| number > 0) => Some(id.to_string()),
        _ => None,
    }
}

fn note_matches(note: &Value, operation: &GitCodePendingOperation) -> Result<bool> {
    let identity = note_id(note);
    if identity.is_none() || identity != operation.remote_id {
        return Ok(false);
    }
    let note_author = note["author"]["login"]
        .as_str()
        .or_else(|| note["user"]["login"].as_str());
    let Some(body) = note["body"]
        .as_str()
        .filter(|_| note_author == Some(&operation.viewer))
    else {
        return Ok(false);
    };
    let position = note
        .get("diff_position")
        .filter(|value| value.is_object())
        .or_else(|| note.get("position").filter(|value| value.is_object()));
    let anchor_matches = match &operation.operation {
        GitCodeCommentOperation::Summary => {
            position.is_none()
                && note["path"].is_null()
                && note["position"].is_null()
                && note["diff_position"].is_null()
        }
        GitCodeCommentOperation::Inline {
            path,
            line,
            old_line,
        } => position.is_some_and(|position| {
            let actual_path = position["new_path"]
                .as_str()
                .or_else(|| position["path"].as_str())
                .or_else(|| note["path"].as_str());
            actual_path == Some(path)
                && positive_line(&position["new_line"]) == Some(*line)
                && positive_line(&position["old_line"]) == *old_line
                && position["position_type"].as_str() == Some("text")
                && position["base_sha"].as_str() == Some(&operation.revision.base_sha)
                && position["start_sha"].as_str() == Some(&operation.revision.start_sha)
                && position["head_sha"].as_str() == Some(&operation.revision.head_sha)
        }),
        GitCodeCommentOperation::Approval => return Ok(false),
    };
    Ok(anchor_matches
        && NotePayload::new(body, &operation.operation)?.digest()? == operation.payload_sha256)
}

#[derive(PartialEq, Eq)]
struct Viewer {
    login: String,
    id: Option<String>,
}

fn account_id(value: &Value) -> Option<String> {
    let id = opaque_id(value)?;
    if id.bytes().all(|byte| byte.is_ascii_digit()) {
        let digits = id.trim_start_matches('0');
        return (!digits.is_empty()).then(|| digits.to_owned());
    }
    (id.trim() == id).then_some(id)
}

fn approval_status(reviewers: Option<&Value>, viewer: &Viewer) -> Result<bool> {
    let invalid = || {
        TuicrError::Forge("GitCode could not verify the signed-in user's approval status".into())
    };
    let viewer_id = viewer.id.as_deref().ok_or_else(invalid)?;
    let rows = reviewers.and_then(Value::as_array).ok_or_else(invalid)?;
    let mut matched = None;
    for row in rows {
        let id = account_id(&row["id"]);
        let login = row["login"].as_str();
        let same_id = id.as_deref() == Some(viewer_id);
        let same_login = login == Some(&viewer.login);
        // A matching ID with another login, or vice versa, is ambiguous.
        if same_id != same_login || id.is_none() || login.is_none_or(str::is_empty) {
            return Err(invalid());
        }
        if same_id {
            let status = match row["accept_status"].as_str() {
                Some(status @ ("true" | "false" | "reject" | "optional")) => status,
                _ => return Err(invalid()),
            };
            if row["accept"]
                .as_bool()
                .is_some_and(|accept| accept != (status == "true"))
                || matched
                    .replace(status)
                    .is_some_and(|previous| previous != status)
            {
                return Err(invalid());
            }
        }
    }
    Ok(matched == Some("true"))
}

impl GitCodeGcBackend {
    pub(crate) fn submit_review(
        &self,
        reviewed: &PullRequestDetails,
        body: &str,
        body_ids: &[String],
        comments: &[InlineComment],
        approve: bool,
        progress: &mut dyn FnMut(GitCodeSubmitProgress) -> Result<()>,
    ) -> Result<()> {
        if reviewed.is_read_only() || !reviewed.state.eq_ignore_ascii_case("open") {
            return Err(TuicrError::Forge(
                "GitCode PR is no longer open".to_string(),
            ));
        }
        let no_comments = body.trim().is_empty() && comments.is_empty();
        if (no_comments && !approve)
            || body.trim().is_empty() != body_ids.is_empty()
            || comments.iter().any(|comment| {
                comment.side != GhSide::Right
                    || comment.line == 0
                    || comment.start_line.is_some()
                    || comment.counterpart_line == Some(0)
                    || comment.range_anchors.is_some()
                    || comment.body.trim().is_empty()
                    || comment.path.to_str().is_none()
            })
        {
            return Err(TuicrError::InvalidInput(
                "GitCode requires a nonempty body or single added or unchanged line comments"
                    .to_string(),
            ));
        }

        let revision = GitCodeRevision::from_details(reviewed).ok_or_else(stale_revision)?;
        let key = PrSessionKey::from_details(reviewed);
        let target = PullRequestTarget::with_repository(
            key.repository.clone(),
            key.number,
            reviewed.url.clone(),
        );
        let viewer = self.signed_in_viewer(approve)?;
        let repo = repository_endpoint(&key.repository);
        let endpoint = format!("{repo}/pulls/{}/comments", key.number);

        self.check_submit_revision(&target, &key, &revision)?;
        if !comments.is_empty() {
            let structured: StructuredDiff = self
                .api
                .get(&format!("{repo}/pulls/{}/files.json", key.number))?;
            if !structured.validates(&revision, comments) {
                return Err(TuicrError::Forge(
                    "GitCode could not verify every inline comment against the reviewed diff. Reload the PR".into(),
                ));
            }
        }

        let posts = (!body.trim().is_empty())
            .then_some((body, body_ids, GitCodeCommentOperation::Summary))
            .into_iter()
            .chain(comments.iter().map(|comment| {
                (
                    comment.body.as_str(),
                    std::slice::from_ref(&comment.comment_id),
                    GitCodeCommentOperation::Inline {
                        path: forge_path(&comment.path),
                        line: comment.line,
                        old_line: comment.counterpart_line,
                    },
                )
            }));
        for (index, (body, ids, kind)) in posts.enumerate() {
            if index != 0 {
                self.check_submit_revision(&target, &key, &revision)?;
            }
            let payload = NotePayload::new(body, &kind)?;
            let mut pending = GitCodePendingOperation {
                id: uuid::Uuid::new_v4().to_string(),
                target: key.clone(),
                revision: revision.clone(),
                operation: kind.clone(),
                local_ids: ids.to_vec(),
                payload_sha256: payload.digest()?,
                viewer: viewer.login.clone(),
                viewer_id: None,
                remote_id: None,
                owner_pid: Some(std::process::id()),
            };
            progress(GitCodeSubmitProgress::Begin {
                operation: Box::new(pending.clone()),
                first: index == 0,
            })?;
            if let Err(error) = self.post_and_confirm(&endpoint, &payload, &mut pending, progress) {
                if pending.owner_pid.is_some() {
                    let _ = progress(GitCodeSubmitProgress::Release {
                        operation_id: pending.id,
                    });
                }
                return Err(error);
            }
        }
        if approve {
            self.submit_approval(&target, key, revision, viewer, no_comments, progress)?;
        }
        Ok(())
    }

    fn signed_in_viewer(&self, require_id: bool) -> Result<Viewer> {
        let user: Value = self.api.get("user")?;
        let id = account_id(&user["id"]);
        let login = user["login"]
            .as_str()
            .filter(|login| !login.trim().is_empty())
            .filter(|_| !require_id || id.is_some())
            .ok_or_else(|| {
                TuicrError::Forge("GitCode did not identify the signed-in user".into())
            })?;
        Ok(Viewer {
            login: login.into(),
            id,
        })
    }

    fn submit_approval(
        &self,
        target: &PullRequestTarget,
        key: PrSessionKey,
        revision: GitCodeRevision,
        viewer: Viewer,
        first: bool,
        progress: &mut dyn FnMut(GitCodeSubmitProgress) -> Result<()>,
    ) -> Result<()> {
        if self.read_approval(target, &key, &revision, &viewer)? {
            return Ok(());
        }
        let pending = GitCodePendingOperation {
            id: uuid::Uuid::new_v4().to_string(),
            target: key,
            revision,
            operation: GitCodeCommentOperation::Approval,
            local_ids: Vec::new(),
            payload_sha256: format!("{:x}", Sha256::digest(b"approve")),
            viewer: viewer.login.clone(),
            viewer_id: viewer.id.clone(),
            remote_id: None,
            owner_pid: Some(std::process::id()),
        };
        progress(GitCodeSubmitProgress::Begin {
            operation: Box::new(pending.clone()),
            first,
        })?;

        let outcome = self
            .api
            .approve(&pending.target.repository.slug(), pending.target.number);
        let refused = matches!(outcome, Err(GcApiError::Rejected(403)));
        for delay in [0, 200, 500] {
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            let observed = self.read_approval(target, &pending.target, &pending.revision, &viewer);
            let terminal_event = match observed {
                Ok(true) => GitCodeSubmitProgress::Confirm {
                    operation_id: pending.id.clone(),
                },
                _ if refused => GitCodeSubmitProgress::Reject {
                    operation_id: pending.id.clone(),
                },
                Ok(false) => continue,
                Err(_) => break,
            };
            if progress(terminal_event).is_ok() {
                return if refused && !matches!(observed, Ok(true)) {
                    Err(TuicrError::Forge(
                        "GitCode rejected the approval (HTTP 403)".into(),
                    ))
                } else {
                    Ok(())
                };
            }
            break;
        }
        let _ = progress(GitCodeSubmitProgress::Release {
            operation_id: pending.id.clone(),
        });
        Err(unresolved(&pending))
    }

    fn read_approval(
        &self,
        target: &PullRequestTarget,
        key: &PrSessionKey,
        revision: &GitCodeRevision,
        expected: &Viewer,
    ) -> Result<bool> {
        let check_viewer = || {
            if self.signed_in_viewer(true)? == *expected {
                Ok(())
            } else {
                Err(TuicrError::Forge(
                    "GitCode signed-in user changed during approval".into(),
                ))
            }
        };
        check_viewer()?;
        let (latest, reviewers) = self.observe_approval(target)?;
        check_observed_revision(&latest, key, revision)?;
        check_viewer()?;
        approval_status(reviewers.as_ref(), expected)
    }

    fn check_submit_revision(
        &self,
        target: &PullRequestTarget,
        key: &PrSessionKey,
        revision: &GitCodeRevision,
    ) -> Result<()> {
        let latest = self
            .get_pull_request(target.clone())
            .map_err(|error| match error {
                TuicrError::ForgeLimit(_) => error,
                error => TuicrError::Forge(format!(
                    "GitCode could not verify PR state and revision. Reload the PR ({error})"
                )),
            })?;
        check_observed_revision(&latest, key, revision)
    }

    fn post_and_confirm(
        &self,
        endpoint: &str,
        payload: &NotePayload<'_>,
        operation: &mut GitCodePendingOperation,
        progress: &mut dyn FnMut(GitCodeSubmitProgress) -> Result<()>,
    ) -> Result<()> {
        let response: Value = match self.api.post(endpoint, payload) {
            Ok(response) => response,
            Err(GcApiError::Rejected(
                code @ (400 | 401 | 403 | 404 | 405 | 410 | 413 | 415 | 422),
            )) => {
                progress(GitCodeSubmitProgress::Reject {
                    operation_id: operation.id.clone(),
                })
                .map_err(|_| unresolved(operation))?;
                operation.owner_pid = None;
                return Err(TuicrError::Forge(format!(
                    "GitCode rejected the comment (HTTP {code})"
                )));
            }
            Err(_) => return Err(unresolved(operation)),
        };
        let id = note_id(&response).ok_or_else(|| unresolved(operation))?;
        operation.remote_id = Some(id.clone());
        progress(GitCodeSubmitProgress::Acknowledge {
            operation_id: operation.id.clone(),
            note_id: id,
        })
        .map_err(|_| unresolved(operation))?;

        for delay in [0, 200, 500] {
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            match self.read_matching_note(operation) {
                Ok(true) => {
                    return progress(GitCodeSubmitProgress::Confirm {
                        operation_id: operation.id.clone(),
                    })
                    .map_err(|_| unresolved(operation));
                }
                Err(error @ TuicrError::ForgeLimit(_)) => {
                    return Err(TuicrError::Forge(format!(
                        "{} ({error})",
                        unresolved(operation)
                    )));
                }
                Ok(false) | Err(_) => {}
            }
        }
        Err(unresolved(operation))
    }

    pub(crate) fn reconcile_operation(
        &self,
        pr: &PullRequestTarget,
        operation: &GitCodePendingOperation,
    ) -> Result<bool> {
        let Some(repository) = &pr.repository else {
            return Ok(false);
        };
        let target = PrSessionKey::new(repository.clone(), pr.number, &operation.revision.head_sha);
        if !crate::slug::same_pr_identity(&target, &operation.target) {
            return Ok(false);
        }
        if operation.operation == GitCodeCommentOperation::Approval {
            if operation.viewer_id.is_none() {
                return Ok(false);
            }
            let viewer = Viewer {
                login: operation.viewer.clone(),
                id: operation.viewer_id.clone(),
            };
            return self.read_approval(pr, &operation.target, &operation.revision, &viewer);
        }
        self.read_matching_note(operation)
    }

    fn read_matching_note(&self, operation: &GitCodePendingOperation) -> Result<bool> {
        let Some(id) = &operation.remote_id else {
            return Ok(false);
        };
        let repo = repository_endpoint(&operation.target.repository);
        let members: Vec<Value> = self.api.paged(&format!(
            "{repo}/pulls/{}/comments",
            operation.target.number
        ))?;
        if !members
            .iter()
            .any(|comment| note_id(comment).as_ref() == Some(id))
        {
            return Ok(false);
        }
        let note: Value = self.api.get(&format!(
            "{repo}/pulls/comments/{}",
            percent_encode_component(id)
        ))?;
        note_matches(&note, operation)
    }
}

fn check_observed_revision(
    latest: &PullRequestDetails,
    key: &PrSessionKey,
    revision: &GitCodeRevision,
) -> Result<()> {
    let latest_key = PrSessionKey::from_details(latest);
    if latest.is_read_only()
        || !latest.state.eq_ignore_ascii_case("open")
        || !crate::slug::same_pr_identity(key, &latest_key)
        || GitCodeRevision::from_details(latest).as_ref() != Some(revision)
    {
        return Err(stale_revision());
    }
    Ok(())
}

fn stale_revision() -> TuicrError {
    TuicrError::Forge(
        "GitCode PR state or revision changed. Reload the PR before submitting".into(),
    )
}

fn unresolved(operation: &GitCodePendingOperation) -> TuicrError {
    let action = if operation.operation == GitCodeCommentOperation::Approval {
        "approval"
    } else {
        "comment"
    };
    TuicrError::Forge(format!(
        "GitCode {action} needs reconciliation ({}) — https://gitcode.com/{}/merge_requests/{}",
        operation.operation,
        operation.target.repository.slug(),
        operation.target.number,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn line_evidence_requires_exact_pairs_and_complete_change_counts() {
        let revision = GitCodeRevision {
            base_sha: "base".into(),
            start_sha: "target".into(),
            head_sha: "head".into(),
        };
        let file = json!({
            "statistic": {"new_path": "one.rs", "additions": 1, "deletions": 2},
            "added_lines": 1,
            "remove_lines": 2,
            "content": {"text": [
                {"line_content": "@@ -1,4 +1,3 @@", "type": "match",
                 "old_line": "...", "new_line": "..."},
                {"line_content": "let x = 1;",
                 "old_line": {"line_num": 1}, "new_line": {"line_num": 1}},
                {"type": "old", "old_line": {"line_num": 2}},
                {"type": "old", "old_line": {"line_num": 3}},
                {"line_content": "let y = 2;", "type": "new",
                 "old_line": {"line_num": ""}, "new_line": {"line_num": "2"}},
                {"type": "context", "old_line": {"line_num": 4}, "new_line": {"line_num": 3}}
            ]}
        });
        let parse_diff = |file| {
            serde_json::from_value::<StructuredDiff>(json!({
                "code": 200,
                "count": 1,
                "diff_refs": revision,
                "diffs": [file],
            }))
            .unwrap()
        };
        let comment = |line, counterpart_line| InlineComment {
            path: "one.rs".into(),
            line,
            side: GhSide::Right,
            counterpart_line,
            start_line: None,
            start_side: None,
            range_anchors: None,
            old_path: None,
            body: "one body".into(),
            comment_id: "local-comment".into(),
        };
        let diff = parse_diff(file.clone());
        assert!(diff.validates(&revision, &[comment(2, None), comment(3, Some(4))]));
        for invalid in [comment(2, Some(2)), comment(3, None), comment(3, Some(3))] {
            assert!(!diff.validates(&revision, &[invalid]));
        }
        for omitted_row in [2, 4] {
            let mut truncated = file.clone();
            truncated["content"]["text"]
                .as_array_mut()
                .unwrap()
                .remove(omitted_row);
            assert!(!parse_diff(truncated).validates(&revision, &[comment(3, Some(4))]));
        }
    }

    #[test]
    fn note_id_can_be_opaque_and_line_numbers_are_strict() {
        assert_eq!(
            note_id(&json!({"noteId":"note-007"})).as_deref(),
            Some("note-007")
        );
        assert_eq!(note_id(&json!({"id":7})).as_deref(), Some("7"));
        assert_eq!(positive_line(&json!("17")), Some(17));
        for value in [
            json!("+17"),
            json!("-17"),
            json!(0),
            json!(1.5),
            json!(null),
        ] {
            assert_eq!(positive_line(&value), None);
        }
    }

    #[test]
    fn readback_requires_the_same_author_body_line_and_three_revisions() {
        let legacy_operation = json!({"kind": "inline", "path": "one.rs", "line": 7});
        let operation = serde_json::from_value(legacy_operation.clone()).unwrap();
        assert_eq!(serde_json::to_value(&operation).unwrap(), legacy_operation);
        let mut pending = GitCodePendingOperation {
            id: "local-attempt".into(),
            target: PrSessionKey::new(
                crate::forge::traits::ForgeRepository {
                    kind: crate::forge::traits::ForgeKind::GitCode,
                    host: "gitcode.com".into(),
                    owner: "owner".into(),
                    name: "repo".into(),
                },
                7,
                "head",
            ),
            revision: GitCodeRevision {
                base_sha: "base".into(),
                start_sha: "target".into(),
                head_sha: "head".into(),
            },
            payload_sha256: NotePayload::new("one body", &operation)
                .unwrap()
                .digest()
                .unwrap(),
            operation,
            local_ids: vec!["local-comment".into()],
            remote_id: Some("opaque-99".into()),
            viewer: "reviewer".into(),
            viewer_id: None,
            owner_pid: None,
        };
        let mut note = json!({
            "note_id": "opaque-99", "body": "one body", "user": {"login": "reviewer"},
            "diff_position": { "new_path": "one.rs", "new_line": "7", "position_type": "text",
                               "base_sha": "base", "start_sha": "target", "head_sha": "head" },
        });
        assert!(note_matches(&note, &pending).unwrap());
        let added_note = note.clone();
        note["diff_position"]["old_line"] = json!(9);
        assert!(!note_matches(&note, &pending).unwrap());
        pending.operation = GitCodeCommentOperation::Inline {
            path: "one.rs".into(),
            line: 7,
            old_line: Some(9),
        };
        assert!(note_matches(&note, &pending).unwrap());
        assert!(!note_matches(&added_note, &pending).unwrap());
        let mut wrong_old_line = note.clone();
        wrong_old_line["diff_position"]["old_line"] = json!(8);
        assert!(!note_matches(&wrong_old_line, &pending).unwrap());
        for field in ["base_sha", "start_sha", "head_sha", "new_path", "new_line"] {
            let mut different = note.clone();
            different["diff_position"][field] = json!("wrong");
            assert!(!note_matches(&different, &pending).unwrap(), "{field}");
        }
        let mut different = note.clone();
        different["user"]["login"] = json!("another-user");
        assert!(!note_matches(&different, &pending).unwrap());
        different = note;
        different["body"] = json!("different body");
        assert!(!note_matches(&different, &pending).unwrap());
    }

    #[test]
    fn approval_status_requires_an_effective_vote_by_the_same_account() {
        let viewer = Viewer {
            login: "reviewer".into(),
            id: Some("12".into()),
        };
        let other = json!({"id": 13, "login": "another", "accept_status": "true"});
        let pending = json!({"id": 12, "login": "reviewer", "accept_status": "optional"});
        for rows in [json!([]), json!([other]), json!([pending, other])] {
            assert!(!approval_status(Some(&rows), &viewer).unwrap());
        }

        let approved = json!({"id": "12", "login": "reviewer", "accept_status": "true"});
        assert!(approval_status(Some(&json!([approved, other])), &viewer).unwrap());
        assert!(approval_status(None, &viewer).is_err());
        for rows in [
            json!([approved, pending]),
            json!([{"id": 12, "login": "another", "accept_status": "true"}]),
            json!([{"id": 13, "login": "reviewer", "accept_status": "true"}]),
            json!([{"id": 12, "login": "reviewer", "accept_status": "true", "accept": false}]),
            json!([{"id": 12, "login": "reviewer", "accept": true}]),
        ] {
            assert!(approval_status(Some(&rows), &viewer).is_err(), "{rows}");
        }
    }
}
