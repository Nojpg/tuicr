#!/usr/bin/env python3
# GitCode PR #113 returned an empty patch for files with changes.
from e2e.gitcode import ADDED, CONFIRM, URL, add_inline

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    with because("GitCode should display an omitted patch reconstructed from both revisions"):
        tui = s.start("pr", URL, env={"E2E_VARIANT": "omitted-patch"}).wait_for(ADDED)
    tui.forge_expect(r"repos/octo/demo/contents/src/greet.rs\?ref=1{40}")
    tui.forge_expect(r"repos/contributor/demo/contents/src/greet.rs\?ref=2{40}")
    tui.wait_for("GitCode current thread")
    add_inline(tui, "draft on a reconstructed hunk")
    tui.cmd("submit comment").wait_for(CONFIRM).keys("y")
    tui.wait_for("could not verify every inline comment")
    assert tui.mutations("gc") == [], "an anchor missing from the structured diff was published"
    assert s.session_comments() == ["draft on a reconstructed hunk"]
    tui.quit()
