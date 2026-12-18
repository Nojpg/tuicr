#!/usr/bin/env python3
# Incomplete inventories and malformed hunks fail closed.
from e2e.gitcode import REMOTE

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    repo = repos.pr_repo(s.dir / "repo", origin=REMOTE)
    for variant in ("incomplete", "malformed"):
        result = s.cli_result("pr", "1", cwd=repo, env={"E2E_VARIANT": variant}, name=variant)
        assert result.rc != 0
        assert any(
            term in result.out.lower() for term in ("coverage", "incomplete", "malformed", "hunk", "inventory")
        ), f"GitCode did not reject the {variant} diff with a coverage or parse error: {result.out}"
