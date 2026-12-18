#!/usr/bin/env python3
# Read back a known note ID after delayed visibility and restart.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    variant.parent.mkdir(parents=True, exist_ok=True)
    variant.write_text("delay-confirm\n")
    env = {"E2E_GC_DELAY_CONFIRM": "1", "E2E_VARIANT_FILE": str(variant)}
    tui = open_review(s, env)
    add_inline(tui, "readable after restart")
    tui.cmd("submit comment").wait_for(CONFIRM).keys("y").wait_for("GitCode comment needs reconciliation", 20)
    assert len(tui.forge_posts("gc")) == 1
    tui.quit()

    variant.write_text("\n")
    restarted = open_review(s, env)
    restarted.cmd("submit comment").wait_for(r"Recovered GitCode comment|Nothing to submit", 20)
    assert restarted.forge_posts("gc") == [], "known GitCode note was posted twice"
    restarted.forge_expect(r"repos/octo/demo/pulls/comments/posted-1001")
    restarted.quit()
