#!/usr/bin/env python3
# A different reviewer's approval cannot confirm the viewer's pending vote.
from e2e.gitcode import APPROVE_ARGV, APPROVED, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"E2E_VARIANT": "other-reviewer-approved"})
    with because("GitCode should offer approval to the signed-in reviewer"):
        tui.cmd("submit approve").wait_for("Event: Approve")
    tui.keys("y").wait_for(APPROVED, 20)
    assert [call["argv"] for call in tui.mutations("gc")] == [APPROVE_ARGV], "another reviewer satisfied the vote"
    tui.quit()
