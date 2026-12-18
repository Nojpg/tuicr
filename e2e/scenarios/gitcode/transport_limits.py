#!/usr/bin/env python3
# Bounded retry of rate limits and refusal of repeated pages and huge bodies.
from e2e.gitcode import REMOTE, open_review

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"E2E_VARIANT": "rate-limited-once"})
    tui.forge_expect("injected 429 rate limit", notes=True)
    assert tui.forge_count(r'"repos/octo/demo/pulls/1"') >= 2, "GitCode never retried the rate-limited metadata read"
    tui.quit()

    repo = repos.pr_repo(s.dir / "repo", origin=REMOTE)
    repos.git(repo, "checkout", "-qb", "feature/greet")
    repeat = s.cli_result("pr", cwd=repo, name="repeat", env={"E2E_VARIANT": "repeated-pages"})
    assert repeat.rc != 0 and "repeated page" in repeat.out, f"GitCode accepted a repeated list page: {repeat}"
    large = s.cli_result("pr", 1, cwd=repo, name="large", env={"E2E_VARIANT": "oversized-response"})
    assert large.rc != 0 and "size limit" in large.out, f"GitCode accepted an oversized diff response: {large}"
