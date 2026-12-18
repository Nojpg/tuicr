#!/usr/bin/env python3
# An accepted POST with lost acknowledgement survives restart without replay.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    env = {"E2E_GC_LOSE_ACK": "1"}
    tui = open_review(s, env)
    add_inline(tui, "uncertain inline acknowledgement")
    tui.cmd("submit comment").wait_for(CONFIRM).keys("y")
    tui.wait_forge_log("injected lost acknowledgement", 20, notes=True)
    tui.wait_for("GitCode comment needs reconciliation", 20)
    assert len(tui.forge_posts("gc")) == 1
    tui.quit()

    restarted = open_review(s, env)
    restarted.cmd("submit comment").wait_for("GitCode.*reconcil|pending.*attempt|unconfirmed", 20)
    assert restarted.forge_posts("gc") == [], "restart replayed a GitCode comment with a lost acknowledgement"
    assert "uncertain inline acknowledgement" in s.session_comments(), "pending draft did not survive restart"
    restarted.cmd("submit assume-posted").wait_for("Recorded GitCode drafts as posted")
    restarted.cmd("submit comment").wait_for("Nothing to submit")
    assert restarted.forge_posts("gc") == [], "explicitly reconciled GitCode comment was posted again"
    restarted.quit()
