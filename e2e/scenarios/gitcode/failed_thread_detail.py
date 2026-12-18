#!/usr/bin/env python3
# A thread detail failure is visible and local drafts remain.
from e2e.gitcode import ADDED, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    tui = open_review(s, {"E2E_VARIANT_FILE": str(variant)})
    add_inline(tui, "local draft with unavailable thread")
    variant.write_text("failed-thread-detail\n")
    tui.cmd("e").wait_for("Failed to load remote comments")
    tui.expect(ADDED).expect("local draft with unavailable thread")
    assert s.session_comments() == ["local draft with unavailable thread"]
    tui.quit()
