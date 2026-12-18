use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::error::{Result, TuicrError};
use crate::forge::traits::PullRequestDetails;
use crate::model::{FilePatch, FileStatus, LineOrigin};
use crate::vcs::diff_parser::parse_file_patches;

use super::api::forge;
use super::models::{
    BlobIds, Compare, ComparePatch, DiffRefs, PatchMetadata, RawFile, StructuredDiff, Totals,
};

const MAX_FILES: usize = 2_000;
type PathPair = (String, String);

pub(super) fn validate_inventory(envelope: &StructuredDiff, totals: Totals) -> Result<()> {
    let count = envelope.diffs.len();
    limit_files(count)?;
    if envelope.truncated
        || envelope.files_truncated
        || envelope
            .count
            .as_ref()
            .is_some_and(|reported| reported.value() != Some(count as u64))
        || totals
            .changed_files
            .is_some_and(|reported| reported != count)
    {
        return Err(incomplete());
    }
    Ok(())
}

pub(super) fn cumulative_patches(
    raw: Vec<RawFile>,
    envelope: &StructuredDiff,
    totals: Totals,
    mut recover_omitted_patch: impl FnMut(&str, &str) -> Result<String>,
) -> Result<Vec<FilePatch>> {
    limit_files(raw.len())?;
    validate_inventory(envelope, totals)?;
    let mut structured = HashMap::new();
    for file in &envelope.diffs {
        let key = path_pair(&file.statistic)?;
        if structured.insert(key, file).is_some() {
            return Err(incomplete());
        }
    }

    let mut patches = Vec::with_capacity(raw.len());
    let mut counts = Vec::with_capacity(raw.len());
    let mut display_paths = HashSet::new();
    for mut file in raw {
        let key = path_pair(&file.patch)?;
        let other = structured.remove(&key).ok_or_else(incomplete)?;
        let combined = FileProperties {
            binary: combine_flags(file.binary, file.patch.binary, other.statistic.binary)?,
            large: combine_flags(
                file.too_large,
                file.patch.too_large,
                other.statistic.too_large,
            )?,
            additions: combine_counts(
                file.additions,
                file.patch.additions,
                other.statistic.additions,
            )?,
            deletions: combine_counts(
                file.deletions,
                file.patch.deletions,
                other.statistic.deletions,
            )?,
        };
        let status = file_status(file.status.as_deref(), &file.patch, &key)?;
        if !display_paths.insert(display_path(&key, status).to_owned()) {
            return Err(incomplete());
        }
        file.patch.a_mode = combine_modes(file.patch.a_mode, &other.statistic.a_mode)?;
        file.patch.b_mode = combine_modes(file.patch.b_mode, &other.statistic.b_mode)?;
        if [
            other.statistic.new_file,
            other.statistic.deleted_file,
            other.statistic.renamed_file,
            other.statistic.copied_file,
        ]
        .contains(&Some(true))
            && file_status(None, &other.statistic, &key)? != status
        {
            return Err(incomplete());
        }
        let identities = [
            file.identities,
            file.patch.identities.clone(),
            other.identities.clone(),
            other.statistic.identities.clone(),
        ];
        // GitCode sometimes omits a modified text file's patch even though
        // it reports changes and both immutable revisions are available.
        // The reconstructed hunks still have to pass verify_counts.
        if status == FileStatus::Modified
            && !combined.binary
            && !combined.large
            && ![file.patch.truncated, other.statistic.truncated].contains(&Some(true))
            && matches!((combined.additions, combined.deletions), (Some(a), Some(d)) if a > 0 || d > 0)
            && file.patch.diff.as_deref() == Some("The file is empty")
        {
            if other
                .added_lines
                .is_some_and(|count| combined.additions != Some(count))
                || other
                    .remove_lines
                    .is_some_and(|count| combined.deletions != Some(count))
            {
                return Err(incomplete());
            }
            file.patch.diff = Some(recover_omitted_patch(&key.0, &key.1)?);
        }
        let patch = into_patch(
            file.patch,
            key,
            status,
            combined,
            &identities,
            &envelope.diff_refs,
        )?;
        patches.push(patch);
        counts.push(combined);
    }
    if !structured.is_empty() {
        return Err(incomplete());
    }
    verify_counts(&patches, &counts, totals)?;
    Ok(patches)
}

#[derive(Clone, Copy)]
struct FileProperties {
    binary: bool,
    large: bool,
    additions: Option<usize>,
    deletions: Option<usize>,
}

pub(super) fn compare_patches(
    compare: Compare,
    expected: &[String],
    start: &str,
    end: &str,
) -> Result<Vec<FilePatch>> {
    limit_files(compare.files.len())?;
    if compare.merge_base_commit.sha != start
        || compare
            .base_commit
            .is_some_and(|commit| commit.sha != start)
        || compare.head_commit.is_some_and(|commit| commit.sha != end)
        || compare.truncated == Some(true)
        || compare.files_truncated == Some(true)
        || compare.truncated.is_none() && compare.files_truncated.is_none()
        || compare.commits_truncated
        || compare.overflow
        || compare.compare_timeout
        || compare
            .total_commits
            .is_some_and(|total| total != expected.len())
        || compare
            .total_files
            .is_some_and(|total| total != compare.files.len())
        || compare.commits.len() != expected.len()
    {
        return Err(range_unavailable());
    }
    let parents: HashMap<_, _> = compare
        .commits
        .into_iter()
        .map(|commit| (commit.sha, commit.parents))
        .collect();
    let mut parent = start;
    for sha in expected.iter().rev() {
        if parents.get(sha).is_none_or(|parents| {
            parents
                .as_ref()
                .is_some_and(|parents| parents.len() != 1 || parents[0].sha != parent)
        }) {
            return Err(range_unavailable());
        }
        parent = sha;
    }
    if parent != end {
        return Err(range_unavailable());
    }

    let refs = DiffRefs {
        base_sha: start.into(),
        start_sha: start.into(),
        head_sha: end.into(),
    };
    let mut seen = HashSet::new();
    let mut patches = Vec::new();
    let mut counts = Vec::new();
    for file in compare.files {
        let mut metadata = file.metadata;
        if metadata.truncated == Some(true) {
            return Err(range_unavailable());
        }
        match file.patch {
            Some(ComparePatch::Text(diff)) => metadata.diff = Some(diff),
            Some(ComparePatch::Detailed(mut patch)) => {
                patch.additions = combine_counts(patch.additions, metadata.additions, None)?;
                patch.deletions = combine_counts(patch.deletions, metadata.deletions, None)?;
                patch.binary = patch.binary.or(metadata.binary);
                patch.too_large = patch.too_large.or(metadata.too_large);
                metadata = *patch;
            }
            None => (),
        }
        let needs_both = matches!(file.status.as_deref(), Some("renamed" | "copied"));
        metadata.new_path = metadata.new_path.or(file.filename.clone());
        metadata.old_path = metadata.old_path.or(file.previous_filename);
        if needs_both && metadata.old_path.is_none() {
            return Err(range_unavailable());
        }
        let key = path_pair(&metadata)?;
        let status = file_status(file.status.as_deref(), &metadata, &key)?;
        if !seen.insert(display_path(&key, status).to_owned())
            || metadata.too_large == Some(true)
            || metadata.truncated == Some(true)
        {
            return Err(range_unavailable());
        }
        let combined = FileProperties {
            binary: metadata.binary.unwrap_or_default(),
            large: false,
            additions: metadata.additions,
            deletions: metadata.deletions,
        };
        let identities = [metadata.identities.clone()];
        patches.push(into_patch(
            metadata,
            key,
            status,
            combined,
            &identities,
            &refs,
        )?);
        counts.push(combined);
    }
    verify_counts(&patches, &counts, Totals::default())?;
    Ok(patches)
}

pub(super) fn range_unavailable() -> TuicrError {
    forge(
        "GitCode could not verify the complete commit range. Use the cumulative PR diff or a checkout with the reviewed commits.",
    )
}

impl DiffRefs {
    pub(super) fn matches(&self, pr: &PullRequestDetails) -> bool {
        self.base_sha == pr.base_sha
            && self.head_sha == pr.head_sha
            && Some(&self.start_sha) == pr.diff_start_sha.as_ref()
    }
}

fn combine_flags(first: Option<bool>, second: Option<bool>, third: Option<bool>) -> Result<bool> {
    let flags = [first, second, third];
    if flags.contains(&Some(true)) && flags.contains(&Some(false)) {
        return Err(incomplete());
    }
    Ok(flags.contains(&Some(true)))
}

fn combine_counts(
    first: Option<usize>,
    second: Option<usize>,
    third: Option<usize>,
) -> Result<Option<usize>> {
    let value = first.or(second).or(third);
    if [first, second, third]
        .into_iter()
        .flatten()
        .any(|other| Some(other) != value)
    {
        return Err(incomplete());
    }
    Ok(value)
}

fn combine_modes(raw: Option<String>, structured: &Option<String>) -> Result<Option<String>> {
    if matches!((&raw, structured), (Some(raw), Some(structured)) if raw != structured) {
        return Err(incomplete());
    }
    Ok(raw.or_else(|| structured.clone()))
}

fn display_path(paths: &PathPair, status: FileStatus) -> &str {
    if status == FileStatus::Deleted {
        &paths.0
    } else {
        &paths.1
    }
}

fn path_pair(metadata: &PatchMetadata) -> Result<PathPair> {
    fn present(path: Option<&str>) -> Option<&str> {
        path.filter(|path| !path.is_empty() && *path != "/dev/null")
    }
    let old = present(metadata.old_path.as_deref());
    let new = present(metadata.new_path.as_deref());
    let old = old
        .or(new)
        .filter(|path| valid_path(path))
        .ok_or_else(incomplete)?;
    let new = new.unwrap_or(old);
    if !valid_path(new) {
        return Err(incomplete());
    }
    Ok((old.into(), new.into()))
}

pub(super) fn valid_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        !matches!(segment, "" | "." | "..")
            && !segment.contains('\0')
            && !(cfg!(windows) && (segment.contains('\\') || segment.contains(':')))
    })
}

fn file_status(
    value: Option<&str>,
    metadata: &PatchMetadata,
    paths: &PathPair,
) -> Result<FileStatus> {
    let flags = [
        (metadata.new_file, FileStatus::Added),
        (metadata.deleted_file, FileStatus::Deleted),
        (metadata.renamed_file, FileStatus::Renamed),
        (metadata.copied_file, FileStatus::Copied),
    ];
    let mut indicated = flags
        .into_iter()
        .filter_map(|(flag, status)| (flag == Some(true)).then_some(status));
    let flag = indicated.next();
    if indicated.next().is_some() {
        return Err(incomplete());
    }
    let status = match value.or(metadata.change_type.as_deref()) {
        Some("added" | "new") => Some(FileStatus::Added),
        Some("removed" | "deleted") => Some(FileStatus::Deleted),
        Some("renamed") => Some(FileStatus::Renamed),
        Some("copied") => Some(FileStatus::Copied),
        Some("modified" | "changed" | "unchanged" | "type_changed") => Some(FileStatus::Modified),
        _ => None,
    };
    if matches!((flag, status), (Some(a), Some(b)) if a != b) {
        return Err(incomplete());
    }
    let status = flag.or(status).unwrap_or_else(|| {
        if paths.0 == paths.1 {
            FileStatus::Modified
        } else {
            FileStatus::Renamed
        }
    });
    let moving = matches!(status, FileStatus::Renamed | FileStatus::Copied);
    if moving != (paths.0 != paths.1) {
        return Err(incomplete());
    }
    Ok(status)
}

fn into_patch(
    metadata: PatchMetadata,
    paths: PathPair,
    status: FileStatus,
    properties: FileProperties,
    identities: &[BlobIds],
    refs: &DiffRefs,
) -> Result<FilePatch> {
    let text = metadata.diff.unwrap_or_default();
    let has_hunk = text.lines().any(|line| line.starts_with("@@"));
    let mode_changed = matches!((&metadata.a_mode, &metadata.b_mode), (Some(a), Some(b)) if a != b);
    let known_empty = properties.additions == Some(0) && properties.deletions == Some(0);
    if !(has_hunk
        || properties.binary
        || properties.large
        || mode_changed
        || matches!(status, FileStatus::Renamed | FileStatus::Copied)
        || known_empty && matches!(status, FileStatus::Added | FileStatus::Deleted))
    {
        return Err(incomplete());
    }
    let mut patch = FilePatch::new(
        (status != FileStatus::Added).then(|| PathBuf::from(&paths.0)),
        (status != FileStatus::Deleted).then(|| PathBuf::from(&paths.1)),
        status,
        text,
    );
    patch.is_binary = properties.binary;
    patch.is_too_large = properties.large;
    if !has_hunk || properties.binary || properties.large {
        let old = identities.iter().find_map(|ids| ids.old_blob_id.as_deref());
        let new = identities.iter().find_map(|ids| {
            ids.new_blob_id
                .as_deref()
                .or(ids.blob_id.as_deref())
                .or(ids.sha.as_deref())
        });
        let identity = serde_json::json!({
            "old_path": paths.0, "new_path": paths.1, "status": status.as_char(),
            "old": old, "new": new, "a_mode": metadata.a_mode, "b_mode": metadata.b_mode,
            "base": (old.is_none() && status != FileStatus::Added).then_some(&refs.base_sha),
            "head": (new.is_none() && status != FileStatus::Deleted).then_some(&refs.head_sha),
        });
        patch.patch = format!("gitcode file identity {identity}");
    }
    Ok(patch)
}

fn verify_counts(patches: &[FilePatch], counts: &[FileProperties], totals: Totals) -> Result<()> {
    if patches.is_empty() {
        if totals.additions.unwrap_or_default() > 0 || totals.deletions.unwrap_or_default() > 0 {
            return Err(incomplete());
        }
        return Ok(());
    }
    let materialized = parse_file_patches(patches.to_vec())
        .map_err(|_| forge("GitCode returned a malformed diff hunk. Reload the PR."))?;
    let mut additions = Some(0usize);
    let mut deletions = Some(0usize);
    for (file, expected) in materialized.iter().zip(counts) {
        let count = |origin| {
            file.hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .filter(|line| line.origin == origin)
                .count()
        };
        let (added, removed) = if expected.large {
            (expected.additions, expected.deletions)
        } else {
            let added = count(LineOrigin::Addition);
            let removed = count(LineOrigin::Deletion);
            if expected.additions.is_some_and(|value| value != added)
                || expected.deletions.is_some_and(|value| value != removed)
            {
                return Err(incomplete());
            }
            (Some(added), Some(removed))
        };
        additions = additions
            .zip(added)
            .and_then(|(total, value)| total.checked_add(value));
        deletions = deletions
            .zip(removed)
            .and_then(|(total, value)| total.checked_add(value));
    }
    if totals
        .additions
        .is_some_and(|count| additions != Some(count))
        || totals
            .deletions
            .is_some_and(|count| deletions != Some(count))
    {
        return Err(incomplete());
    }
    Ok(())
}

fn limit_files(count: usize) -> Result<()> {
    if count > MAX_FILES {
        return Err(TuicrError::ForgeLimit(
            "GitCode diff exceeds the supported file count.".into(),
        ));
    }
    Ok(())
}

fn incomplete() -> TuicrError {
    forge("GitCode returned an incomplete or inconsistent file diff. Reload the PR.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn omitted_patch_must_match_the_forge_line_counts() {
        let paths = json!({"old_path": "one.rs", "new_path": "one.rs"});
        let raw = || {
            serde_json::from_value(json!([{
                "additions": 1,
                "deletions": 1,
                "patch": {"old_path": "one.rs", "new_path": "one.rs", "diff": "The file is empty"}
            }]))
            .unwrap()
        };
        let envelope = |added| {
            serde_json::from_value(json!({
                "count": 1,
                "diff_refs": {"base_sha": "base", "start_sha": "tip", "head_sha": "head"},
                "diffs": [{"statistic": paths, "added_lines": added, "remove_lines": 1}]
            }))
            .unwrap()
        };
        let recover = |old: &str, new: &str| {
            assert_eq!((old, new), ("one.rs", "one.rs"));
            Ok("@@ -1 +1 @@\n-old\n+new\n".into())
        };
        assert!(cumulative_patches(raw(), &envelope(1), Totals::default(), recover).is_ok());
        assert!(
            cumulative_patches(raw(), &envelope(2), Totals::default(), |_, _| {
                panic!("contradictory counts must be rejected before reading file contents")
            })
            .is_err()
        );
        assert!(
            cumulative_patches(raw(), &envelope(1), Totals::default(), |_, _| {
                Ok("@@ -1 +1,2 @@\n-old\n+new\n+extra\n".into())
            })
            .is_err()
        );
    }
}
