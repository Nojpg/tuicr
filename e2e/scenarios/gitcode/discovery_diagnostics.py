#!/usr/bin/env python3
# Missing CLI, authentication, and ambiguous fork branch diagnostics.
from e2e.gitcode import REMOTE, URL

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    outside = s.dir / "outside"
    outside.mkdir(parents=True)
    no_gc = s.minimal_path(s.dir / "minbin", "git")
    missing = s.cli_result("pr", URL, cwd=outside, path=no_gc)
    assert (
        missing.rc != 0
        and "gc" in missing.out
        and any(term in missing.out.lower() for term in ("install", "path", "not found"))
    ), f"missing GitCode CLI lacked an actionable diagnostic: {missing}"

    logged_out = s.cli_result("pr", URL, cwd=outside, env={"E2E_VARIANT": "logged-out"})
    assert logged_out.rc != 0 and "gc auth login" in logged_out.out, logged_out

    repo = repos.pr_repo(s.dir / "repo", origin=REMOTE)
    repos.git(repo, "checkout", "-qb", "feature/greet")
    ambiguous = s.cli_result("pr", cwd=repo, env={"E2E_VARIANT": "ambiguous-branch"})
    assert ambiguous.rc != 0 and any(
        term in ambiguous.out.lower() for term in ("multiple", "ambiguous", "several open pull requests")
    ), f"GitCode selected a PR for an ambiguous head branch: {ambiguous}"
