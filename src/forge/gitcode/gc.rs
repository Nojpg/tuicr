use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use serde_json::Value;

use crate::error::{Result, TuicrError};
use crate::forge::local_git::{self, read_blob};
use crate::forge::remote_comments::RemoteReviewThread;
use crate::forge::remote_url::{parse_scp_like_remote, strip_port, strip_scheme, trim_url_suffix};
use crate::forge::traits::{
    CreateReviewRequest, ForgeBackend, ForgeFileLinesRequest, ForgeKind, ForgeRepository,
    GhCreateReviewResponse, PagedPullRequests, PullRequestCommit, PullRequestDetails,
    PullRequestInfo, PullRequestListQuery, PullRequestListScope, PullRequestSummary,
    PullRequestTarget, single_branch_match,
};
use crate::forge::{
    forge_path, join, local_range_diff, percent_encode_component, percent_encode_path,
};
use crate::model::FilePatch;
use crate::slug::normalized_host;
use crate::vcs::git::read_git_objects_without_lazy_fetch;
use crate::vcs::split_commit_message;

use super::api::{GcApi, forge};
use super::diff::{
    compare_patches, cumulative_patches, range_unavailable, valid_path, validate_inventory,
};
use super::models::{
    Actor, CommitRow, Compare, Contents, PrRow, RawFile, Repository, StructuredDiff, Totals,
};

const HOST: &str = "gitcode.com";
const MAX_BLOB_BYTES: usize = 8 * 1024 * 1024;
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 1024;
const READ_WORKERS: usize = 4;

type BlobKey = (String, String, String);

#[derive(Default)]
struct BlobCache {
    contents: HashMap<BlobKey, Arc<str>>,
    bytes: usize,
}

// Context requests can reconstruct the backend. Cache immutable blobs across
// these instances and cap both the byte count and the number of entries.
static BLOBS: LazyLock<Mutex<BlobCache>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
struct Snapshot {
    repository: ForgeRepository,
    source_repository: Option<ForgeRepository>,
    number: u64,
    envelope: StructuredDiff,
    totals: Totals,
    commit_count: Option<u64>,
    approval_reviewers: Option<Value>,
}

pub struct GitCodeGcBackend {
    default_repository: Option<ForgeRepository>,
    local_checkout: Option<PathBuf>,
    snapshot: Mutex<Option<Snapshot>>,
    pub(super) api: GcApi,
}

impl GitCodeGcBackend {
    pub fn new(repository: Option<ForgeRepository>) -> Self {
        Self {
            default_repository: repository,
            local_checkout: None,
            snapshot: Mutex::default(),
            api: GcApi::default(),
        }
    }

    pub fn with_local_checkout(mut self, checkout: Option<PathBuf>) -> Self {
        self.local_checkout = checkout;
        self
    }

    pub(super) fn repository(
        &self,
        repository: Option<ForgeRepository>,
    ) -> Result<ForgeRepository> {
        let repository = repository
            .or_else(|| self.default_repository.clone())
            .ok_or_else(|| {
                forge(
                    "GitCode PR needs a repository. Pass a PR URL, --repo-url, or open a checkout.",
                )
            })?;
        if repository.kind != ForgeKind::GitCode
            || normalized_host(&repository.host) != HOST
            || !valid_coordinate(&repository.owner)
            || !valid_coordinate(&repository.name)
        {
            return Err(forge(
                "GitCode PR requires an owner/repository on gitcode.com.",
            ));
        }
        Ok(repository)
    }

    fn observe(
        &self,
        repository: ForgeRepository,
        number: u64,
    ) -> Result<(PullRequestInfo, Snapshot)> {
        if number == 0 {
            return Err(forge("GitCode pull request number must be positive."));
        }
        let endpoint = pr_endpoint(&repository, number);
        let structured = format!("{endpoint}/files.json");
        let (row, envelope) = join(
            || self.api.get::<PrRow>(&endpoint),
            || self.api.get::<StructuredDiff>(&structured),
        );
        let row = row?;
        let envelope = envelope?;
        if row.number.value() != Some(number) {
            return Err(forge("GitCode returned a different pull request number."));
        }
        if let Some(base_repo) = &row.base.repo
            && repository_coordinates(base_repo)? != repository
        {
            return Err(forge(
                "GitCode returned a different pull request repository.",
            ));
        }
        let refs = &envelope.diff_refs;
        if ![
            &refs.base_sha,
            &refs.start_sha,
            &refs.head_sha,
            &row.head.sha,
            &row.base.sha,
        ]
        .into_iter()
        .all(|sha| full_sha(sha))
        {
            return Err(forge(
                "GitCode pull request is missing complete diff revision IDs.",
            ));
        }
        if row.head.sha != refs.head_sha || row.base.sha != refs.start_sha {
            return Err(TuicrError::GitCodeSnapshotChanged);
        }
        let totals = row.totals;
        validate_inventory(&envelope, totals)?;
        let source_repository = row
            .head
            .repo
            .as_ref()
            .map(repository_coordinates)
            .transpose()?;
        let snapshot = Snapshot {
            repository: repository.clone(),
            source_repository,
            number,
            envelope: envelope.clone(),
            totals,
            commit_count: row.commits.as_ref().and_then(|count| count.value()),
            approval_reviewers: row.approval_reviewers,
        };
        let merged =
            row.merged || row.state.eq_ignore_ascii_case("merged") || row.merged_at.is_some();
        let is_draft = row.draft || row.work_in_progress;
        let mut info = PullRequestInfo::from_details(PullRequestDetails {
            url: pr_url(&repository, number),
            repository,
            number,
            title: row.title,
            closed: merged || !row.state.eq_ignore_ascii_case("open"),
            state: if merged { "merged".into() } else { row.state },
            is_draft,
            author: row.user.or(row.author).and_then(Actor::label),
            head_ref_name: row.head.name,
            base_ref_name: row.base.name,
            head_sha: refs.head_sha.clone(),
            base_sha: refs.base_sha.clone(),
            body: row.body.unwrap_or_default(),
            updated_at: row.updated_at,
            merged_at: row.merged_at,
            diff_start_sha: Some(refs.start_sha.clone()),
        });
        info.mergeable = row
            .mergeable
            .map(|yes| if yes { "MERGEABLE" } else { "CONFLICTING" }.into());
        info.requested_reviewers = row
            .requested_reviewers
            .unwrap_or_default()
            .into_iter()
            .filter_map(Actor::label)
            .collect();
        Ok((info, snapshot))
    }

    pub(super) fn observe_approval(
        &self,
        target: &PullRequestTarget,
    ) -> Result<(PullRequestDetails, Option<Value>)> {
        let repository = self.repository(target.repository.clone())?;
        let (info, snapshot) = self.observe(repository, target.number)?;
        Ok((info.details, snapshot.approval_reviewers))
    }

    fn commit_rows(&self, pr: &PullRequestDetails) -> Result<Vec<CommitRow>> {
        let endpoint = format!("{}/commits", pr_endpoint(&pr.repository, pr.number));
        let rows: Vec<CommitRow> = self.api.paged(&endpoint)?;
        // The API returns newest first. Deduplicate overlapping pages while
        // refusing conflicting ancestry for a repeated ID.
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut commits: Vec<CommitRow> = Vec::new();
        for row in rows {
            if !full_sha(&row.sha) || row.parents.iter().any(|parent| !full_sha(&parent.sha)) {
                return Err(forge("GitCode returned an invalid commit revision ID."));
            }
            if let Some(&previous) = seen.get(&row.sha) {
                if commits[previous].parents != row.parents
                    || commits[previous].commit != row.commit
                {
                    return Err(range_unavailable());
                }
            } else {
                seen.insert(row.sha.clone(), commits.len());
                commits.push(row);
            }
        }
        let matching_count = self
            .snapshot
            .lock()
            .expect("GitCode snapshot")
            .as_ref()
            .filter(|snapshot| {
                snapshot.repository == pr.repository
                    && snapshot.number == pr.number
                    && snapshot.envelope.diff_refs.matches(pr)
            })
            .and_then(|snapshot| snapshot.commit_count);
        if matching_count.is_some_and(|count| count != commits.len() as u64) {
            return Err(TuicrError::ForgeLimit(
                "GitCode commit list is incomplete.".into(),
            ));
        }
        if commits
            .first()
            .is_some_and(|commit| commit.sha != pr.head_sha)
            || commits.iter().enumerate().any(|(index, commit)| {
                commit
                    .parents
                    .iter()
                    .any(|parent| seen.get(&parent.sha).is_some_and(|parent| *parent <= index))
            })
        {
            return Err(range_unavailable());
        }
        Ok(commits)
    }

    fn read_blob(&self, request: &ForgeFileLinesRequest, read_local: bool) -> Result<Arc<str>> {
        self.repository(Some(request.repository.clone()))?;
        let path = forge_path(&request.path);
        let sha = request.sha();
        if !full_sha(sha) || !valid_path(&path) {
            return Err(forge(
                "GitCode file read requires a repository relative path and exact commit revision.",
            ));
        }
        let repository = repository_endpoint(&request.repository);
        let key = (repository.clone(), sha.to_string(), path.clone());
        if let Some(content) = BLOBS.lock().expect("blob cache").contents.get(&key) {
            return Ok(Arc::clone(content));
        }
        if read_local
            && let Some(content) = self
                .local_checkout
                .as_deref()
                .and_then(|checkout| read_blob(checkout, sha, &request.path))
        {
            return Ok(cache_content(key, content));
        }
        let endpoint = format!(
            "{repository}/contents/{}?ref={sha}",
            percent_encode_path(&path)
        );
        let contents: Contents = self.api.get(&endpoint)?;
        if contents.encoding != "base64"
            || contents.kind.as_deref().is_some_and(|kind| kind != "file")
            || contents.path.is_some_and(|returned| returned != path)
        {
            return Err(forge("GitCode did not return the requested base64 file."));
        }
        if contents.size > MAX_BLOB_BYTES {
            return Err(TuicrError::ForgeLimit(
                "GitCode file exceeds the supported size.".into(),
            ));
        }
        let encoded: Vec<_> = contents
            .content
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| forge("GitCode returned invalid base64 file content."))?;
        if bytes.len() != contents.size {
            return Err(forge("GitCode returned an incomplete file."));
        }
        let content =
            String::from_utf8(bytes).map_err(|_| forge("GitCode file is not UTF-8 text."))?;
        Ok(cache_content(key, content))
    }

    fn recover_omitted_patch(
        &self,
        snapshot: &Snapshot,
        old_path: &str,
        new_path: &str,
    ) -> Result<String> {
        use crate::forge::traits::ForgeFileSide;
        use crate::model::FileStatus;

        let source = snapshot.source_repository.as_ref().ok_or_else(|| {
            forge("GitCode omitted a file patch and did not report its source repository.")
        })?;
        let refs = &snapshot.envelope.diff_refs;
        let request = |repository: &ForgeRepository, path: &str, side| ForgeFileLinesRequest {
            repository: repository.clone(),
            base_sha: refs.base_sha.clone(),
            head_sha: refs.head_sha.clone(),
            path: path.into(),
            status: FileStatus::Modified,
            side,
            start_line: 0,
            end_line: 0,
        };
        let (old, new) = join(
            || {
                self.read_blob(
                    &request(&snapshot.repository, old_path, ForgeFileSide::Base),
                    true,
                )
            },
            || self.read_blob(&request(source, new_path, ForgeFileSide::Head), true),
        );
        let (old, new) = (old?, new?);
        let mut options = git2::DiffOptions::new();
        options.indent_heuristic(true);
        let mut patch = git2::Patch::from_buffers(
            old.as_bytes(),
            None,
            new.as_bytes(),
            None,
            Some(&mut options),
        )?;
        let patch = patch.to_buf()?;
        patch
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| forge("GitCode file patch could not be reconstructed as UTF-8."))
    }

    pub(crate) fn commit_range_diff(
        &self,
        pr: &PullRequestDetails,
        start_sha: &str,
        end_sha: &str,
        source_repository: impl FnOnce() -> Result<Option<ForgeRepository>>,
    ) -> Result<Vec<FilePatch>> {
        let rows = self.commit_rows(pr)?;
        let newest = rows
            .iter()
            .position(|row| row.sha == end_sha)
            .ok_or_else(range_unavailable)?;
        let mut parent = end_sha;
        let mut selected = Vec::new();
        for row in &rows[newest..] {
            if row.sha != parent || row.parents.len() != 1 {
                return Err(range_unavailable());
            }
            selected.push(row.sha.clone());
            parent = &row.parents[0].sha;
            if parent == start_sha {
                break;
            }
        }
        if parent != start_sha {
            return Err(range_unavailable());
        }
        if let Some(diff) = self
            .local_checkout
            .as_deref()
            .and_then(|checkout| local_range_diff(checkout, &pr.base_sha, start_sha, end_sha))
        {
            return Ok(diff);
        }

        let source = source_repository()?.ok_or_else(|| {
            forge("GitCode did not report the source repository needed for the commit range.")
        })?;
        let repository = self.repository(Some(source))?;
        let endpoint = format!(
            "{}/compare/{start_sha}...{end_sha}",
            repository_endpoint(&repository)
        );
        let compare: Compare = self.api.get(&endpoint).map_err(|err| match err {
            TuicrError::ForgeLimit(_) => err,
            _ => range_unavailable(),
        })?;
        compare_patches(compare, &selected, start_sha, end_sha)
    }
}

impl ForgeBackend for GitCodeGcBackend {
    fn list_pull_requests(&self, query: PullRequestListQuery) -> Result<PagedPullRequests> {
        let repository = self.repository(Some(query.repository))?;
        if query.scope != PullRequestListScope::Open {
            return Err(TuicrError::UnsupportedOperation(
                "GitCode supports the open PR list.".into(),
            ));
        }
        let end = query.already_loaded.saturating_add(query.page_size);
        let endpoint = format!("{}/pulls?state=open", repository_endpoint(&repository));
        let rows: Vec<PrRow> = self
            .api
            .collection(&endpoint, Some(end.saturating_add(1)))?;
        let has_more = rows.len() > end;
        let pull_requests = rows
            .into_iter()
            .skip(query.already_loaded)
            .take(query.page_size)
            .map(|row| summary(&repository, row))
            .collect::<Result<Vec<_>>>()?;
        Ok(PagedPullRequests {
            total_loaded: query.already_loaded.saturating_add(pull_requests.len()),
            pull_requests,
            has_more,
        })
    }

    fn find_pull_request_for_branch(
        &self,
        repository: &ForgeRepository,
        branch: &str,
    ) -> Result<u64> {
        let repository = self.repository(Some(repository.clone()))?;
        let endpoint = format!(
            "{}/pulls?state=open&head={}",
            repository_endpoint(&repository),
            percent_encode_component(branch)
        );
        let rows: Vec<PrRow> = self.api.paged(&endpoint)?;
        let numbers = rows
            .into_iter()
            .filter(|row| row.head.name == branch && row.state.eq_ignore_ascii_case("open"))
            .map(|row| pr_number(&row))
            .collect::<Result<_>>()?;
        single_branch_match(&repository, branch, numbers)
    }

    fn get_pull_request(&self, target: PullRequestTarget) -> Result<PullRequestDetails> {
        Ok(self.get_pull_request_info(target)?.details)
    }

    fn get_pull_request_info(&self, target: PullRequestTarget) -> Result<PullRequestInfo> {
        Ok(self.get_pull_request_info_with_source(target)?.0)
    }

    fn get_pull_request_info_with_source(
        &self,
        target: PullRequestTarget,
    ) -> Result<(PullRequestInfo, Option<ForgeRepository>)> {
        let repository = self.repository(target.repository)?;
        let (info, observation) = self.observe(repository, target.number)?;
        let source_repository = observation.source_repository.clone();
        *self.snapshot.lock().expect("GitCode snapshot") = Some(observation);
        Ok((info, source_repository))
    }

    fn get_pull_request_diff(&self, pr: &PullRequestDetails) -> Result<Vec<FilePatch>> {
        let repository = self.repository(Some(pr.repository.clone()))?;
        let cached = self.snapshot.lock().expect("GitCode snapshot").clone();
        let observation = match cached {
            Some(snapshot) if snapshot.repository == repository && snapshot.number == pr.number => {
                snapshot
            }
            _ => self.observe(repository.clone(), pr.number)?.1,
        };
        if !observation.envelope.diff_refs.matches(pr) {
            return Err(TuicrError::GitCodeSnapshotChanged);
        }
        let endpoint = format!("{}/files", pr_endpoint(&repository, pr.number));
        let patches = self.api.get::<Vec<RawFile>>(&endpoint).and_then(|raw| {
            cumulative_patches(
                raw,
                &observation.envelope,
                observation.totals,
                |old, new| self.recover_omitted_patch(&observation, old, new),
            )
        });
        if patches.is_err() {
            // The fan-out only performs its final snapshot check after valid
            // patches. Recheck here if a skewed inventory could be transient.
            match self.observe(repository, pr.number) {
                Ok((_, current))
                    if !current.envelope.diff_refs.matches(pr)
                        || current.source_repository != observation.source_repository =>
                {
                    return Err(TuicrError::GitCodeSnapshotChanged);
                }
                Err(TuicrError::GitCodeSnapshotChanged) => {
                    return Err(TuicrError::GitCodeSnapshotChanged);
                }
                _ => (),
            }
        }
        patches
    }

    fn list_review_threads(&self, pr: &PullRequestDetails) -> Result<Vec<RemoteReviewThread>> {
        self.repository(Some(pr.repository.clone()))?;
        self.read_threads(pr)
    }

    fn list_pull_request_commits(&self, pr: &PullRequestDetails) -> Result<Vec<PullRequestCommit>> {
        let commits = self.commit_rows(pr)?;
        Ok(commits
            .into_iter()
            .rev()
            .map(|row| {
                let (summary, body) = split_commit_message(&row.commit.message);
                let timestamp = row
                    .commit
                    .committer
                    .as_ref()
                    .and_then(|person| person.date)
                    .or_else(|| row.commit.author.as_ref().and_then(|person| person.date));
                let author = row
                    .author
                    .and_then(Actor::label)
                    .or_else(|| row.commit.author.and_then(|author| author.name))
                    .unwrap_or_default();
                PullRequestCommit {
                    short_oid: row.sha[..7].into(),
                    oid: row.sha,
                    summary: summary.into(),
                    body,
                    author,
                    timestamp,
                }
            })
            .collect())
    }

    fn get_pull_request_commit_range_diff(
        &self,
        pr: &PullRequestDetails,
        start_sha: &str,
        end_sha: &str,
    ) -> Result<Vec<FilePatch>> {
        self.commit_range_diff(pr, start_sha, end_sha, || {
            // Callers opening a PR and comparing on the same backend already
            // have an observation. A separate library caller can resolve the
            // fork again, provided the displayed revision still matches.
            let cached_source = self
                .snapshot
                .lock()
                .expect("GitCode snapshot")
                .as_ref()
                .filter(|snapshot| {
                    snapshot.repository == pr.repository
                        && snapshot.number == pr.number
                        && snapshot.envelope.diff_refs.matches(pr)
                })
                .map(|snapshot| snapshot.source_repository.clone());
            if let Some(source) = cached_source {
                return Ok(source);
            }
            let repository = self.repository(Some(pr.repository.clone()))?;
            let (_, current) = self.observe(repository, pr.number)?;
            if !current.envelope.diff_refs.matches(pr) {
                return Err(TuicrError::GitCodeSnapshotChanged);
            }
            Ok(current.source_repository)
        })
    }

    fn get_pull_request_commit_range_diff_with_source(
        &self,
        pr: &PullRequestDetails,
        start_sha: &str,
        end_sha: &str,
        source_repository: Option<ForgeRepository>,
    ) -> Result<Vec<FilePatch>> {
        self.commit_range_diff(pr, start_sha, end_sha, || Ok(source_repository))
    }

    fn update_review_thread(
        &self,
        pr: &PullRequestDetails,
        discussion_id: &str,
        root_id: &str,
        reply: Option<&str>,
    ) -> Result<()> {
        self.update_thread(pr, discussion_id, root_id, reply)
    }

    fn local_checkout_path(&self) -> Option<PathBuf> {
        self.local_checkout.clone()
    }

    fn fetch_file_content(&self, request: ForgeFileLinesRequest) -> Result<String> {
        Ok(self.read_blob(&request, true)?.to_string())
    }

    fn file_line_count(&self, request: ForgeFileLinesRequest) -> Result<u32> {
        Ok(self.read_blob(&request, true)?.lines().count() as u32)
    }

    fn file_line_counts(&self, requests: Vec<ForgeFileLinesRequest>) -> Vec<Option<u32>> {
        let mut local = HashMap::new();
        if let Some(checkout) = self.local_checkout.as_ref() {
            let specs = requests
                .iter()
                .enumerate()
                .filter_map(|(idx, request)| {
                    let path = forge_path(&request.path);
                    let sha = request.sha();
                    // cat-file --batch uses a line-oriented input protocol.
                    (full_sha(sha) && valid_path(&path) && !path.contains('\n'))
                        .then(|| (idx, format!("{sha}:{path}")))
                })
                .collect();
            local = read_git_objects_without_lazy_fetch(checkout, specs).unwrap_or_default();
        }
        let mut counts = vec![None; requests.len()];
        let mut missing = Vec::new();
        for (index, request) in requests.into_iter().enumerate() {
            if let Some(contents) = local.remove(&index) {
                counts[index] = Some(contents.lines().count() as u32);
            } else {
                missing.push((index, request));
            }
        }
        for (index, result) in parallel_ordered(&mut missing, |(index, request)| {
            (
                *index,
                self.read_blob(request, false)
                    .ok()
                    .map(|content| content.lines().count() as u32),
            )
        }) {
            counts[index] = result;
        }
        counts
    }

    fn create_review(
        &self,
        _pr: &PullRequestDetails,
        _request: CreateReviewRequest<'_>,
    ) -> Result<GhCreateReviewResponse> {
        Err(TuicrError::UnsupportedOperation(
            "GitCode reviews must use the guarded submission flow.".into(),
        ))
    }
}

fn cache_content(key: BlobKey, value: String) -> Arc<str> {
    let value: Arc<str> = value.into();
    if value.len() > MAX_BLOB_BYTES {
        return value;
    }
    let mut cache = BLOBS.lock().expect("blob cache");
    if let Some(value) = cache.contents.get(&key) {
        return Arc::clone(value);
    }
    let cost = value.len() + key.0.len() + key.1.len() + key.2.len();
    if cache.bytes.saturating_add(cost) > MAX_CACHE_BYTES
        || cache.contents.len() >= MAX_CACHE_ENTRIES
    {
        *cache = BlobCache::default();
    }
    cache.bytes += cost;
    cache.contents.insert(key, Arc::clone(&value));
    value
}

pub(super) fn parallel_ordered<T: Send, R: Send>(
    items: &mut [T],
    op: impl Fn(&mut T) -> R + Sync,
) -> Vec<R> {
    if items.is_empty() {
        return Vec::new();
    }
    let size = items.len().div_ceil(READ_WORKERS);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = items
            .chunks_mut(size)
            .map(|chunk| {
                let op = &op;
                scope.spawn(move || chunk.iter_mut().map(op).collect::<Vec<_>>())
            })
            .collect();
        jobs.into_iter()
            .flat_map(|job| job.join().expect("GitCode read worker"))
            .collect()
    })
}

fn summary(repository: &ForgeRepository, row: PrRow) -> Result<PullRequestSummary> {
    let number = pr_number(&row)?;
    Ok(PullRequestSummary {
        repository: repository.clone(),
        number,
        title: row.title,
        author: row.user.or(row.author).and_then(Actor::label),
        head_ref_name: row.head.name,
        base_ref_name: row.base.name,
        updated_at: row.updated_at,
        last_commit_at: None,
        url: pr_url(repository, number),
        state: row.state,
        is_draft: row.draft || row.work_in_progress,
    })
}

fn pr_number(row: &PrRow) -> Result<u64> {
    row.number
        .value()
        .filter(|number| *number > 0)
        .ok_or_else(|| forge("GitCode returned a malformed PR number."))
}

pub(super) fn repository_endpoint(repository: &ForgeRepository) -> String {
    format!(
        "repos/{}/{}",
        percent_encode_component(&repository.owner),
        percent_encode_component(&repository.name)
    )
}

pub(super) fn pr_endpoint(repository: &ForgeRepository, number: u64) -> String {
    format!("{}/pulls/{number}", repository_endpoint(repository))
}

fn pr_url(repository: &ForgeRepository, number: u64) -> String {
    format!(
        "https://{HOST}/{}/{}/merge_requests/{number}",
        repository.owner, repository.name
    )
}

fn repository_coordinates(repository: &Repository) -> Result<ForgeRepository> {
    let named = repository
        .full_path
        .as_deref()
        .or(repository.full_name.as_deref())
        .or(repository.path_with_namespace.as_deref());
    let owner = repository
        .owner
        .as_ref()
        .and_then(|owner| owner.login.as_deref());
    let name = repository.path.as_deref().or(repository.name.as_deref());
    named
        .and_then(parse_coordinates)
        .or_else(|| coordinates(owner?, name?))
        .or_else(|| parse_gitcode_remote_url(repository.html_url.as_deref()?))
        .ok_or_else(|| forge("GitCode returned an invalid repository coordinate."))
}

fn full_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && local_git::is_hex_object_id(value)
        && value.bytes().any(|byte| byte != b'0')
}

fn valid_coordinate(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn coordinates(owner: &str, name: &str) -> Option<ForgeRepository> {
    (valid_coordinate(owner) && valid_coordinate(name))
        .then(|| ForgeRepository::gitcode(HOST, owner, name))
}

fn parse_coordinates(path: &str) -> Option<ForgeRepository> {
    let (owner, name) = path.split_once('/')?;
    coordinates(owner, name.strip_suffix(".git").unwrap_or(name))
}

fn split_remote(input: &str) -> Option<(&str, &str)> {
    if let Some(rest) = strip_scheme(input) {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = if input.starts_with("ssh://") {
            strip_port(host)
        } else {
            host
        };
        Some((host, path))
    } else {
        parse_scp_like_remote(input)
    }
}

pub fn is_gitcode_remote_host(input: &str) -> bool {
    split_remote(input.trim()).is_some_and(|(host, _)| normalized_host(host) == HOST)
}

pub fn parse_gitcode_remote_url(input: &str) -> Option<ForgeRepository> {
    let (host, path) = split_remote(input.trim())?;
    if normalized_host(host) != HOST {
        return None;
    }
    parse_coordinates(trim_url_suffix(path))
}

pub fn parse_pull_request_target_gitcode(input: &str) -> Option<PullRequestTarget> {
    let value = input.trim();
    let (repository, number) = if value.starts_with("https://") || value.starts_with("http://") {
        let (host, path) = split_remote(value)?;
        if normalized_host(host) != HOST {
            return None;
        }
        let (repository, number) = trim_url_suffix(path).split_once("/merge_requests/")?;
        (parse_coordinates(repository)?, number)
    } else {
        let (host, qualified) = value.split_once('/')?;
        if normalized_host(host) != HOST {
            return None;
        }
        let (repository, number) = qualified.split_once('#')?;
        (parse_coordinates(repository)?, number)
    };
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = number.parse().ok().filter(|number| *number > 0)?;
    Some(PullRequestTarget::with_repository(
        repository, number, value,
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::forge::traits::ForgeFileSide;
    use crate::model::FileStatus;
    use crate::process::CommandStreams;

    const PR_JSON: &str = include_str!("../../../e2e/data/gitcode/pr.json");
    const STRUCTURED: &str = include_str!("../../../e2e/data/gitcode/structured.json");
    const FILES: &str = include_str!("../../../e2e/data/gitcode/files.json");
    const COMMITS: &str = include_str!("../../../e2e/data/gitcode/commits.json");
    const COMPARE: &str = include_str!("../../../e2e/data/gitcode/compare.json");

    struct SnapshotRunner {
        row: String,
        structured: String,
        raw: String,
    }

    impl super::super::api::GcCommandRunner for SnapshotRunner {
        fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CommandStreams> {
            assert_eq!(args[0], "api");
            assert!(args.contains(&"--no-interactive") && args.contains(&"--no-update-check"));
            assert!(stdin.is_none());
            let response = match args[1] {
                "repos/octo/demo/pulls/1" => &self.row,
                "repos/octo/demo/pulls/1/files.json" => &self.structured,
                "repos/octo/demo/pulls/1/files" => &self.raw,
                "repos/octo/demo/pulls/1/commits?page=1&per_page=50" => COMMITS,
                "repos/octo/demo/pulls/1/commits?page=2&per_page=50" => "[]",
                endpoint if endpoint.starts_with("repos/contributor/demo/compare/") => COMPARE,
                endpoint
                    if endpoint
                        .starts_with("repos/contributor/demo/contents/src/tab%20test.rs?ref=") =>
                {
                    r#"{"type":"file","encoding":"base64","size":9,"path":"src/tab test.rs","content":"CWdyZWV0IQoK"}"#
                }
                _ => panic!("unexpected test request: {}", args[1]),
            };
            Ok(CommandStreams {
                stdout: response.into(),
                stderr: String::new(),
                status: Some(0),
            })
        }
    }

    fn repository() -> ForgeRepository {
        ForgeRepository::gitcode(HOST, "octo", "demo")
    }

    fn backend(row: Value, structured: Value, raw: Value) -> GitCodeGcBackend {
        let mut backend = GitCodeGcBackend::new(Some(repository()));
        backend.api = GcApi::with_runner(SnapshotRunner {
            row: row.to_string(),
            structured: structured.to_string(),
            raw: raw.to_string(),
        });
        backend
    }

    fn target() -> PullRequestTarget {
        PullRequestTarget::number(1, "1")
    }

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn recognizes_public_gitcode_remotes_and_pr_targets_only() {
        for remote in [
            "https://GITCODE.com./octo/demo.git",
            "git@GitCode.com:octo/demo.git",
            "ssh://git@gitcode.com:2222/octo/demo",
        ] {
            assert_eq!(
                parse_gitcode_remote_url(remote),
                Some(repository()),
                "{remote}"
            );
        }
        for remote in [
            "https://gitcode.com.example/octo/demo",
            "https://atomgit.com/octo/demo",
            "https://gitcode.com/octo/demo/extra",
            "https://gitcode.com/octo//demo",
            "https://gitcode.com/%2e%2e/demo",
        ] {
            assert!(parse_gitcode_remote_url(remote).is_none(), "{remote}");
        }
        assert!(is_gitcode_remote_host("https://gitcode.com/octo//demo"));
        for value in [
            "https://GitCode.com./octo/demo/merge_requests/42?tab=files#diff",
            "gitcode.com/octo/demo#42",
        ] {
            let target = parse_pull_request_target_gitcode(value).unwrap();
            assert_eq!(target.number, 42);
            assert_eq!(target.repository.as_ref(), Some(&repository()));
        }
        for value in [
            "octo/demo#42",
            "https://gitcode.com/octo/demo/merge_requests/0",
            "https://gitcode.com/octo/demo/merge_requests/42/extra",
            "https://gitcode.com/octo/demo/merge_requests/+42",
        ] {
            assert!(
                parse_pull_request_target_gitcode(value).is_none(),
                "{value}"
            );
        }
    }

    #[test]
    fn opens_using_merge_base_and_reordered_inventories() {
        let mut row = fixture(PR_JSON);
        row["merged_at"] = "".into();
        let mut structured = fixture(STRUCTURED);
        structured["diffs"].as_array_mut().unwrap().reverse();
        let backend = backend(row, structured, fixture(FILES));
        let (info, source) = backend.get_pull_request_info_with_source(target()).unwrap();
        let pr = info.details;
        assert_eq!(pr.base_sha, "1".repeat(40));
        assert_eq!(pr.diff_start_sha.as_deref(), Some("9".repeat(40).as_str()));
        assert_eq!(pr.head_sha, "2".repeat(40));
        assert_eq!(source.unwrap().owner, "contributor");
        assert!(!pr.is_read_only());
        let files = backend.get_pull_request_diff(&pr).unwrap();
        assert_eq!(files[1].status, FileStatus::Deleted);
        assert!(files[1].new_path.is_none());
        assert_eq!(files[2].status, FileStatus::Renamed);
        assert_eq!(
            files[2].old_path.as_deref().unwrap().to_str(),
            Some("src/previous.rs")
        );
    }

    #[test]
    fn refuses_snapshot_drift_and_missing_inventory_rows() {
        let mut row = fixture(PR_JSON);
        row["base"]["sha"] = "6".repeat(40).into();
        let drifted = backend(row, fixture(STRUCTURED), fixture(FILES));
        assert!(matches!(
            drifted.get_pull_request(target()),
            Err(TuicrError::GitCodeSnapshotChanged)
        ));
        let mut raw = fixture(FILES);
        raw.as_array_mut().unwrap().remove(1);
        let incomplete = backend(fixture(PR_JSON), fixture(STRUCTURED), raw);
        let pr = incomplete.get_pull_request(target()).unwrap();
        assert!(
            incomplete
                .get_pull_request_diff(&pr)
                .unwrap_err()
                .to_string()
                .contains("incomplete")
        );
    }

    #[test]
    fn verifies_compare_against_the_fork_and_reads_exact_blob_bytes() {
        let backend = backend(fixture(PR_JSON), fixture(STRUCTURED), fixture(FILES));
        let (info, source) = backend.get_pull_request_info_with_source(target()).unwrap();
        let pr = info.details;
        let start = "a".repeat(40);
        let commits = backend.list_pull_request_commits(&pr).unwrap();
        assert_eq!(commits[0].oid, start);
        assert_eq!(commits[1].body.as_deref(), Some("Synthetic second commit."));
        let files = backend
            .get_pull_request_commit_range_diff(&pr, &start, &pr.head_sha)
            .unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].status, FileStatus::Deleted);
        assert_eq!(
            files[1].old_path.as_deref(),
            Some(std::path::Path::new("src/subset-only.rs"))
        );
        assert!(
            backend
                .get_pull_request_commit_range_diff(&pr, &pr.head_sha, &start)
                .is_err()
        );
        let request = ForgeFileLinesRequest {
            repository: source.unwrap(),
            base_sha: pr.base_sha,
            head_sha: pr.head_sha,
            status: FileStatus::Modified,
            path: "src/tab test.rs".into(),
            side: ForgeFileSide::Head,
            start_line: 0,
            end_line: 0,
        };
        assert_eq!(backend.fetch_file_content(request).unwrap(), "\tgreet!\n\n");
    }
}
