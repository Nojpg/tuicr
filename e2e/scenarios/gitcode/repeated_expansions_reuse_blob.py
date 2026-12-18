#!/usr/bin/env python3
# Repeated gap expansions reuse the fork's cached head blob.
from e2e.gitcode import open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.wait_for(r"↓ expand \(1 lines\)")
    request = r"repos/contributor/demo/contents/src/greet.rs\?ref=2{40}"
    first_line = "GitCode immutable first line"
    tui.keys("g").wait_for(r"▶ +\.\.\. ↑ expand \(4 lines\)")
    tui.keys("Enter").wait_for(first_line)
    tui.cursor_on(first_line).keys("Enter").wait_gone(first_line)
    tui.keys("g").wait_for(r"▶ +\.\.\. ↑ expand \(4 lines\)")
    tui.keys("Enter").wait_for(first_line)
    tui.cursor_on(r"↓ expand \(1 lines\)").keys("Enter").wait_for("Last line is outside the patch")
    assert tui.forge_count(request) == 1, "Repeated context expansion fetched the head blob more than once"
    tui.quit()
