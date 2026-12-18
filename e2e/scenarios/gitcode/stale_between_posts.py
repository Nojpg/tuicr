#!/usr/bin/env python3
# A retarget between writes stops before the next operation.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    tui = open_review(s, {"E2E_VARIANT_FILE": str(variant)})
    add_inline(tui, "first confirmed before retarget")
    add_inline(tui, "second draft after retarget", first=False)
    tui.cmd("submit comment").wait_for(CONFIRM).expect("Inline: 2")
    variant.write_text("stale-after-first-post\n")
    tui.keys("y").wait_for("Submit failed|GitCode.*(?:changed|stale|reload)", 20)
    assert [p["payload"]["body"] for p in tui.forge_posts("gc")] == ["first confirmed before retarget"]
    assert "second draft after retarget" in s.session_comments()
    tui.quit()
