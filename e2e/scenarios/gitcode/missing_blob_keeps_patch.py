#!/usr/bin/env python3
# A missing head blob preserves the patch and expansion reports the error.
from e2e.gitcode import ADDED, FAREWELL, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"E2E_VARIANT": "missing-blob"})
    tui.wait_forge_log("injected missing GitCode contents", notes=True)
    tui.keys("g").wait_for(r"▶ +\.\.\. ↑ expand \(4 lines\)")
    mark = tui.forge_mark()
    tui.keys("Enter").wait_for(r"Failed to expand:.*GitCode API returned HTTP 404")
    tui.forge_expect(r"repos/contributor/demo/contents/src/greet.rs\?ref=2{40}", since=mark)
    tui.expect(ADDED).expect(FAREWELL).expect(r"↑ expand \(4 lines\)")
    tui.reject("GitCode immutable first line")
    tui.quit()
