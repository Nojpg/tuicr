#!/usr/bin/env python3
# A same-head retarget reloads the snapshot and retains drafts.
from e2e.gitcode import ADDED, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    tui = open_review(s, {"E2E_VARIANT_FILE": str(variant)})
    add_inline(tui, "draft across retarget")
    mark = tui.forge_mark()
    variant.write_text("moved-start\n")
    tui.cmd("e")
    tui.wait_forge_log("repos/octo/demo/pulls/1/files.json", count=2, since=mark)
    tui.wait_for(ADDED).wait_for("draft across retarget")
    assert s.session_comments() == ["draft across retarget"]
    tui.quit()
