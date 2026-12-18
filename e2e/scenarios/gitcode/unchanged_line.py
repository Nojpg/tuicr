#!/usr/bin/env python3
# Unchanged lines retain both coordinates after insertions.
from e2e.gitcode import CONFIRM, FAREWELL, SUCCESS, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.keys("}").cursor_on(FAREWELL).keys("j").comment("unchanged closing brace")
    with because("GitCode should offer the unchanged line as an inline comment"):
        tui.cmd("submit comment").wait_for(CONFIRM).expect("Inline: 1")
    assert tui.mutations("gc") == []
    tui.keys("y").wait_for(SUCCESS, 20)
    assert [p["payload"] for p in tui.forge_posts("gc")] == [
        {"body": "unchanged closing brace", "path": "src/greet.rs", "position": 8, "position_type": "text"}
    ]
    tui.quit()
