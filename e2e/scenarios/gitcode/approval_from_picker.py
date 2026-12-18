#!/usr/bin/env python3
# GitCode PR review offers approval by default and reuses an existing vote.
from e2e.gitcode import APPROVE_ARGV, APPROVED, CONFIRM, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.cmd("submit").wait_for(CONFIRM).wait_for("> Comment")
    with because("The GitCode submit picker should offer Approve without configuration"):
        tui.keys("j").wait_for("> Approve")
    tui.keys("Enter").wait_for("Event: Approve").expect(CONFIRM).expect("Inline: 0")
    assert tui.mutations("gc") == [], "selecting Approve published before confirmation"
    tui.keys("y").wait_for(APPROVED, 20)
    assert [call["argv"] for call in tui.mutations("gc")] == [APPROVE_ARGV]
    tui.quit()

    restarted = open_review(s)
    restarted.cmd("submit approve").wait_for("Event: Approve").keys("y").wait_for(APPROVED, 20)
    assert restarted.mutations("gc") == [], "a confirmed existing vote was sent again"
    restarted.quit()
