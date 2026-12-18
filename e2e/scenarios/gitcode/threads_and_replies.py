#!/usr/bin/env python3
# Nested discussions, detail read cardinality, visibility and export.
import shlex

from e2e.gitcode import TITLE, URL

from e2e import TUICR_BIN, Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    out = s.dir / "gitcode-review.md"
    command = shlex.join([TUICR_BIN, "--no-update-check", "--stdout", "pr", URL])
    tui = s.start_cmd(["sh", "-c", f"exec {command} > {shlex.quote(str(out))}"])
    tui.wait_for(TITLE, 20).wait_for("GitCode current thread").wait_for("GitCode reply to current thread")
    tui.reject("GitCode resolved deleted thread|GitCode outdated thread")
    tui.cmd("comments all").wait_for("GitCode resolved deleted thread").wait_for("GitCode outdated thread")
    tui.cmd("comments hide").wait_gone("GitCode current thread")
    tui.cmd("comments unresolved").wait_for("GitCode current thread").wait_for("GitCode reply to current thread")
    assert tui.forge_count(r"repos/octo/demo/pulls/comments/101") == 1, "current root read repeatedly"
    tui.forge_reject(r"repos/octo/demo/pulls/comments/102")
    tui.cmd("wq").wait_exit()
    review = out.read_text()
    assert review.count("GitCode current thread") == review.count("GitCode reply to current thread") == 1, review
    assert "GitCode resolved deleted thread" not in review and "GitCode outdated thread" not in review, review
