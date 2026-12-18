#!/usr/bin/env python3
# A write failure leaves the discussion intact.
from e2e.gitcode import open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, env={"E2E_GC_REJECT_THREAD_WRITE": "1"})
    root = "GitCode current thread"
    rejected = "Rejected GitCode discussion reply"
    tui.keys("}").cursor_on(root)

    for command, confirmation, method in (
        (f"reply {rejected}", "Reply to GitCode", "POST"),
        ("resolve", "Resolve GitCode", "PUT"),
    ):
        tui.cmd("comments unresolved").wait_for("Remote comments:")
        tui.wait_for(root)
        mark = tui.forge_mark()
        tui.cmd(command).wait_for(confirmation).keys("y")
        tui.wait_for(r"GitCode denied access \(HTTP 403\)")
        tui.wait_for(root).reject(rejected)
        calls = tui.mutations("gc", since=mark)
        assert [c["method"] for c in calls] == [method], calls
    tui.quit()
