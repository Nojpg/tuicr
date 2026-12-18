#!/usr/bin/env python3
# GitCode PRs accept comments and approvals only.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.cmd("submit").wait_for(CONFIRM).expect("> Comment")
    tui.expect("Approve").reject(r"\bRequest changes\b|\bDraft\b")
    tui.keys("Escape").wait_gone(CONFIRM)
    add_inline(tui, "draft should survive unsupported events")
    for event in ("request-changes", "draft"):
        tui.cmd("submit " + event).wait_for("GitCode does not support this review event")
        tui.reject(CONFIRM)
    assert tui.mutations("gc") == [], "unsupported GitCode submit event mutated the remote"
    assert s.session_comments() == ["draft should survive unsupported events"]
    tui.quit()
