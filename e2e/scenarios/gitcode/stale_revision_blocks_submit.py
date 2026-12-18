#!/usr/bin/env python3
# Each reviewed SHA is validated before the first POST.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    tui = open_review(s, {"E2E_VARIANT_FILE": str(variant)})
    add_inline(tui, "draft on the reviewed snapshot")
    for changed in ("moved-base", "moved-start", "moved-head"):
        tui.cmd("submit comment").wait_for(CONFIRM).expect("Inline: 1")
        variant.write_text(changed + "\n")
        mark = tui.forge_mark()
        tui.keys("y").wait_forge_log("repos/octo/demo/pulls/1/files.json", since=mark)
        tui.wait_forge_log(r"repos/octo/demo/pulls/1/comments\?page=1", since=mark)
        tui.wait_for("Submit failed", 20)
        assert tui.mutations("gc") == [], f"{changed} allowed a stale write"
        assert s.session_comments() == ["draft on the reviewed snapshot"], f"{changed} lost the draft"
        variant.write_text("\n")
    tui.quit()
