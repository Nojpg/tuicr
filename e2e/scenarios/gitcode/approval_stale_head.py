#!/usr/bin/env python3
# An advanced revision blocks approval of the previously displayed head.
from e2e.gitcode import CONFIRM, add_inline, open_review

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    tui = open_review(s, {"E2E_VARIANT_FILE": str(variant)})
    with because("A bare GitCode approval should open a confirmation for the reviewed head"):
        tui.cmd("submit approve").wait_for("Event: Approve").expect(CONFIRM).expect("Head: 2222222")
    variant.write_text("moved-head\n")
    mark = tui.forge_mark()
    tui.keys("y").wait_forge_log("repos/octo/demo/pulls/1/files.json", since=mark)
    tui.wait_for(r"Submit failed|GitCode.*(?:changed|stale|reload)", 20)
    assert tui.mutations("gc") == [], "an approval was sent after the reviewed head changed"

    variant.write_text("\n")
    add_inline(tui, "confirmed before the head advances")
    tui.cmd("submit approve").wait_for("Event: Approve").expect("Inline: 1")
    variant.write_text("stale-head-after-first-post\n")
    tui.keys("y").wait_forge_log("repos/octo/demo/pulls/comments/posted-1001")
    tui.wait_for(r"Submit failed|GitCode.*(?:changed|stale|reload)", 20)
    assert [entry["payload"]["body"] for entry in tui.forge_posts("gc")] == ["confirmed before the head advances"]
    assert len(tui.mutations("gc")) == 1, "an approval was sent after the head changed between the comment and vote"
    tui.quit()
