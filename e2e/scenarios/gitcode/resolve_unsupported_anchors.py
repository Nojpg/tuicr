#!/usr/bin/env python3
# A GitCode file comment requires explicit resolution.
from e2e.gitcode import ADDED, CONFIRM, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.keys("}").cursor_on(ADDED).comment("file note stays local", key="C")
    tui.cmd("submit comment").wait_for("1 comment cannot be posted inline").expect("src/greet.rs")
    tui.keys("Enter").wait_for(r"\[ \] Omit").keys("s")
    tui.wait_for(rf"{CONFIRM}|Nothing to submit")
    if CONFIRM in tui.screen():
        tui.expect("Omitted: 1").expect("Inline: 0").keys("y").wait_gone(CONFIRM)
    assert tui.mutations("gc") == [], "an omitted file-level comment caused a GitCode write"
    assert s.session_comments() == ["file note stays local"]
    tui.quit()
