#!/usr/bin/env python3
# Marks and drafts resume under the GitCode slug.
import json

from e2e.gitcode import ADDED, REMOTE, TITLE, add_inline, open_review

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    add_inline(tui, "saved GitCode draft")
    tui.keys("r").save()
    assert s.session_reviewed("src/greet.rs"), "GitCode file-level review mark did not save"
    entries = json.loads(s.cli("review", "list", "--repo", "forge:gitcode.com/octo/demo"))
    slug = "gc:octo/demo/pr/1"
    assert [entry["slug"] for entry in entries] == [slug], entries
    assert "saved GitCode draft" in s.cli("review", "comments", "--session", slug)
    github = s.cli_result("review", "comments", "--session", "gh:octo/demo/pr/1")
    assert github.rc != 0 and "saved GitCode draft" not in github.out, (
        f"GitHub session slug matched a same-name GitCode session: {github}"
    )
    tui.quit()

    repo = repos.pr_repo(s.dir / "repo")
    reopened = s.start("pr", "1", "--repo-url", REMOTE, cwd=repo, keep=True)
    reopened.wait_for(TITLE).wait_for("✓ src/greet.rs").wait_for("GitCode general thread").settle()
    assert s.session_reviewed("src/greet.rs"), "GitCode review mark did not resume"
    reopened.cursor_on(r"═══ ✓ src/greet.rs").keys("Space").wait_for(ADDED).wait_for("saved GitCode draft")
    reopened.quit()
