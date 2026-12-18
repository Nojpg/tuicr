#!/usr/bin/env python3
# Strict ranges use the source fork and exact endpoint; widening restores PR refs.
from e2e.gitcode import ADDED, FAREWELL, editor_snapshot, fake_editor, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"EDITOR": fake_editor(s)})
    tui.wait_for(ADDED).expect(FAREWELL)
    tui.keys(";k").wait_for("Add farewell").keys("Enter")
    tui.wait_for(r"Commit Message \(2222222\)").wait_for(FAREWELL)
    tui.wait_forge_log(r"repos/contributor/demo/compare/a{40}\.\.\.2{40}")
    tui.keys("Escape").cursor_on("GitCode subset-only deleted line").keys("e")
    snapshot = editor_snapshot(s)
    assert snapshot.read_bytes() == b"// GitCode subset-only deleted line\n", snapshot
    tui.wait_for("^ NORMAL ")
    tui.forge_expect(r"repos/contributor/demo/contents/src/subset-only.rs\?ref=a{40}")
    tui.keys("g").cursor_on(FAREWELL).comment("draft on strict GitCode range")
    tui.cmd("submit comment").wait_for(r"subset|whole pull request|cumulative", 15)
    assert tui.mutations("gc") == [], "GitCode submitted against a strict subset"
    tui.keys(";k").keys("j").wait_for("▸.*Add greeting").keys("Space").wait_gone(r"Commit Message \(").wait_for(
        ADDED
    ).wait_for(FAREWELL)
    tui.quit()
