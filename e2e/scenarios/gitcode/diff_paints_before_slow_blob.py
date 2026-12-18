#!/usr/bin/env python3
# A slow line-count blob does not delay review first paint.
from e2e.gitcode import ADDED, TITLE, URL

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    release = s.dir / "release-contents"
    tui = s.start("pr", URL, env={"E2E_GC_HOLD_CONTENT": str(release)})
    try:
        tui.wait_forge_log("held GitCode contents", notes=True)
        with because("GitCode diff first paint waited for a held contents response"):
            tui.wait_for(TITLE, 3).expect(ADDED)
    finally:
        release.touch()
    tui.wait_forge_log("released GitCode contents", notes=True)
    tui.wait_for(r"↓ expand \(1 lines\)")
    tui.quit()
