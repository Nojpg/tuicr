#!/usr/bin/env python3
# GitCode PR review commands are available by default and can be cancelled.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    add_inline(tui, "keep this draft")
    for event in ("comment", "approve"):
        with because(f":submit {event} should open a confirmation without GitCode configuration"):
            tui.cmd(f"submit {event}").wait_for(CONFIRM).expect("Inline: 1")
        tui.keys("n").wait_gone(CONFIRM)
        assert tui.mutations("gc") == [], f"cancelled {event} changed the PR"
        assert s.session_comments() == ["keep this draft"]
        assert not s.session().get("gitcode_pending_operation")
    tui.quit()
