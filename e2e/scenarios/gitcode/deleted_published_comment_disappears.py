#!/usr/bin/env python3
# GitCode PR #104 kept a saved copy of a deleted comment.
from e2e.gitcode import CONFIRM, SUCCESS, TITLE, URL, add_inline

from e2e import Scenario, because, repos, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    repos.write(variant, "failed-thread-detail\n")
    tui = s.start("pr", URL, keep=True, env={"E2E_VARIANT_FILE": str(variant)})
    tui.wait_for(TITLE).wait_for("Failed to load remote comments")

    text = "Published note later deleted on GitCode"
    add_inline(tui, text)
    tui.cmd("submit comment").wait_for(CONFIRM).keys("y").wait_for(SUCCESS, 20)
    tui.wait_for("Failed to load remote comments", 20)
    assert s.session_comments() == [text], "failed refresh discarded the saved copy"

    variant.write_text("delete-confirmed-note\n")
    mark = tui.forge_mark()
    tui.cmd("e").wait_for("GitCode current thread")
    with because("A successful refresh removes the saved copy of a deleted GitCode note"):
        tui.wait_gone(text)
    assert s.session_comments() == []
    assert tui.forge_posts("gc", since=mark) == []
    tui.quit()
