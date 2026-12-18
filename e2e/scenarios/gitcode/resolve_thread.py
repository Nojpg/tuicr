#!/usr/bin/env python3
# Resolve an existing inline thread.
import json

from e2e.gitcode import open_review

from e2e import Scenario, because, scenario

CONFIRM = "Resolve GitCode"
ROOT = "GitCode current thread"
REPLY = "GitCode reply to current thread"


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.keys("}").cursor_on(ROOT)
    with because("Resolve an existing GitCode thread opens a write confirmation"):
        tui.cmd("resolve").wait_for(CONFIRM)
    assert tui.mutations("gc") == [], "thread was resolved before confirmation"
    tui.keys("y").wait_gone(ROOT).wait_gone(REPLY)
    tui.cmd("comments all").wait_for(ROOT).wait_for(r"@alice resolved\]")
    tui.cmd("comments unresolved").wait_gone(ROOT).wait_gone(REPLY)
    calls = tui.mutations("gc")
    assert [(c["method"], c["argv"][1].lstrip("/"), json.loads(c["stdin"] or "null")) for c in calls] == [
        ("PUT", "repos/octo/demo/pulls/1/comments/active-discussion", {"resolved": True})
    ], calls
    tui.quit()
