#!/usr/bin/env python3
# Exact branch lookup, remote override and clamped picker pagination.
from e2e.gitcode import REMOTE, TITLE

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    repo = repos.pr_repo(s.dir / "repo")
    repos.git(repo, "remote", "add", "upstream", REMOTE)
    repos.git(repo, "checkout", "-qb", "feature/greet")
    tui = s.start("pr", "--remote", "upstream", cwd=repo)
    tui.wait_for(r"PR Description|no open pull request|not found", 20, allow_dead=True)
    tui.check(TITLE, "current branch did not open through the GitCode --remote override")
    tui.forge_expect(r"repos/octo/demo/pulls\?[^\"]*head=[^\"]*greet")
    tui.quit()

    # With upstream configured as origin, the normal startup selector can page GitCode.
    repos.git(repo, "remote", "set-url", "origin", REMOTE)
    picker = s.start(cwd=repo, env={"E2E_GC_ROWS": "37", "E2E_GC_CAP": "8"})
    picker.wait_for("Pull Requests").settle().keys("Tab").wait_for(TITLE).wait_for("30 loaded")
    picker.keys(*(["j"] * 30)).wait_for("▸ .*load more pull requests").keys("Enter")
    picker.wait_for("37 loaded")
    picker.reject("r requested|r search")
    picker.forge_expect(r"repos/octo/demo/pulls\?[^\"]*page=[2-9]")
    picker.quit()
