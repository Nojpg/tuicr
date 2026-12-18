#!/usr/bin/env python3
# Approved comments stay published when the vote is denied.
from e2e.gitcode import APPROVE_ARGV, APPROVED, CONFIRM, add_inline, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    env = {"E2E_GC_REJECT_APPROVAL": "1"}
    tui = open_review(s, env)
    tui.comment("body before approval", key=";c")
    add_inline(tui, "inline before approval")
    with because("GitCode approval with drafts should show a confirmation before any writes"):
        tui.cmd("submit approve").wait_for("Event: Approve").expect(CONFIRM).expect("Inline: 1")
    tui.keys("y").wait_forge_log("injected approval rejection", 20, notes=True)
    tui.wait_for("Submit failed", 20)
    writes = tui.mutations("gc")
    assert len(writes) == 3 and writes[-1]["argv"] == APPROVE_ARGV, writes
    assert [entry["payload"]["body"] for entry in tui.forge_posts("gc")] == [
        "body before approval",
        "inline before approval",
    ]

    mark = tui.forge_mark()
    tui.cmd("submit approve").wait_for("Event: Approve").expect("Inline: 0").keys("y").wait_for(APPROVED, 20)
    assert [call["argv"] for call in tui.mutations("gc", since=mark)] == [APPROVE_ARGV], "retry replayed comments"
    tui.quit()
