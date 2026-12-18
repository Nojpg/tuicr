use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Number {
    Int(u64),
    Text(String),
}

impl Number {
    pub(super) fn value(&self) -> Option<u64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Text(value) => value.parse().ok(),
        }
    }

    pub(super) fn id(&self) -> String {
        match self {
            Self::Int(value) => value.to_string(),
            Self::Text(value) => value.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Actor {
    pub login: Option<String>,
    pub name: Option<String>,
}

impl Actor {
    pub(super) fn label(self) -> Option<String> {
        self.login.or(self.name)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Repository {
    pub full_path: Option<String>,
    pub full_name: Option<String>,
    pub path_with_namespace: Option<String>,
    pub path: Option<String>,
    pub name: Option<String>,
    pub owner: Option<Actor>,
    pub html_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Branch {
    #[serde(rename = "ref", default)]
    pub name: String,
    #[serde(default)]
    pub sha: String,
    pub repo: Option<Repository>,
}

#[derive(Debug, Deserialize)]
pub(super) struct PrRow {
    pub number: Number,
    pub title: String,
    pub state: String,
    #[serde(default)]
    pub head: Branch,
    #[serde(default)]
    pub base: Branch,
    pub user: Option<Actor>,
    pub author: Option<Actor>,
    pub body: Option<String>,
    #[serde(default, deserialize_with = "optional_date")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "optional_date")]
    pub merged_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub work_in_progress: bool,
    pub mergeable: Option<bool>,
    pub commits: Option<Number>,
    pub requested_reviewers: Option<Vec<Actor>>,
    pub approval_reviewers: Option<Value>,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub(super) struct Totals {
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
    #[serde(alias = "files_count")]
    pub changed_files: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct DiffRefs {
    pub base_sha: String,
    pub start_sha: String,
    pub head_sha: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct StructuredDiff {
    pub count: Option<Number>,
    pub diff_refs: DiffRefs,
    pub diffs: Vec<StructuredFile>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub files_truncated: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct StructuredFile {
    pub statistic: PatchMetadata,
    pub added_lines: Option<usize>,
    pub remove_lines: Option<usize>,
    #[serde(flatten)]
    pub identities: BlobIds,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(super) struct BlobIds {
    pub old_blob_id: Option<String>,
    pub new_blob_id: Option<String>,
    pub sha: Option<String>,
    pub blob_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(super) struct PatchMetadata {
    #[serde(rename = "type")]
    pub change_type: Option<String>,
    pub truncated: Option<bool>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub a_mode: Option<String>,
    pub b_mode: Option<String>,
    pub new_file: Option<bool>,
    pub deleted_file: Option<bool>,
    pub renamed_file: Option<bool>,
    pub copied_file: Option<bool>,
    pub binary: Option<bool>,
    pub too_large: Option<bool>,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
    pub diff: Option<String>,
    #[serde(flatten)]
    pub identities: BlobIds,
}

#[derive(Debug, Deserialize)]
pub(super) struct RawFile {
    pub status: Option<String>,
    pub binary: Option<bool>,
    pub too_large: Option<bool>,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
    pub patch: PatchMetadata,
    #[serde(flatten)]
    pub identities: BlobIds,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct ObjectId {
    #[serde(alias = "id")]
    pub sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct CommitAuthor {
    pub name: Option<String>,
    pub date: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct CommitData {
    pub message: String,
    pub author: Option<CommitAuthor>,
    pub committer: Option<CommitAuthor>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CommitRow {
    pub sha: String,
    pub commit: CommitData,
    pub author: Option<Actor>,
    pub parents: Vec<ObjectId>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ComparedCommit {
    pub sha: String,
    pub parents: Option<Vec<ObjectId>>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Compare {
    pub base_commit: Option<ObjectId>,
    pub head_commit: Option<ObjectId>,
    pub merge_base_commit: ObjectId,
    pub commits: Vec<ComparedCommit>,
    pub total_commits: Option<usize>,
    pub total_files: Option<usize>,
    pub truncated: Option<bool>,
    pub files_truncated: Option<bool>,
    #[serde(default)]
    pub commits_truncated: bool,
    #[serde(default)]
    pub overflow: bool,
    #[serde(default)]
    pub compare_timeout: bool,
    #[serde(alias = "diffs")]
    pub files: Vec<CompareFile>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum ComparePatch {
    Text(String),
    Detailed(Box<PatchMetadata>),
}

#[derive(Debug, Deserialize)]
pub(super) struct CompareFile {
    pub filename: Option<String>,
    pub status: Option<String>,
    pub previous_filename: Option<String>,
    pub patch: Option<ComparePatch>,
    #[serde(flatten)]
    pub metadata: PatchMetadata,
}

#[derive(Debug, Deserialize)]
pub(super) struct Contents {
    pub encoding: String,
    pub size: usize,
    pub content: String,
    pub path: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

pub(super) fn optional_date<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<DateTime<Utc>>, D::Error> {
    let date = Option::<String>::deserialize(deserializer)?;
    date.as_deref()
        .filter(|date| !date.is_empty())
        .map(|date| date.parse().map_err(D::Error::custom))
        .transpose()
}
