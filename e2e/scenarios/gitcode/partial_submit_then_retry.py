#!/usr/bin/env python3
# Uncertain or rejected later writes never replay confirmed comments.
from e2e.gitcode import CONFIRM, SUCCESS, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    env = {"E2E_GC_REJECT_POST": "2"}
    tui = open_review(s, env)
    add_inline(tui, "first confirmed inline")
    add_inline(tui, "second rejected inline", first=False)
    tui.cmd("submit comment").wait_for(CONFIRM).expect("Inline: 2").keys("y")
    tui.wait_forge_log("injected rejection", 20, notes=True).wait_for("Submit failed", 20)
    posts = tui.forge_posts("gc")
    assert [entry["payload"]["body"] for entry in posts] == [
        "first confirmed inline",
        "second rejected inline",
    ], posts
    tui.quit()

    restarted = open_review(s, env)
    restarted.cmd("submit comment").wait_for(CONFIRM).expect("Inline: 1").keys("y").wait_for(SUCCESS, 20)
    assert [p["payload"]["body"] for p in restarted.forge_posts("gc")] == [
        "second rejected inline",
    ], restarted.forge_posts("gc")
    restarted.quit()
