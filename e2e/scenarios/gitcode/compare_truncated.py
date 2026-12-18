#!/usr/bin/env python3
# A truncated comparison leaves the cumulative review usable.
from e2e.gitcode import ADDED, FAREWELL, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"E2E_VARIANT": "compare-truncated"})
    tui.wait_for(ADDED).expect(FAREWELL)
    tui.keys(";k").wait_for("Add farewell").keys("Enter")
    tui.wait_forge_log(r"repos/contributor/demo/compare/a{40}\.\.\.2{40}")
    tui.wait_for(r"verify the complete commit range|[Tt]runcated|[Ii]ncomplete")
    tui.expect(ADDED).expect(FAREWELL).reject(r"Commit Message \(")
    assert tui.mutations("gc") == [], "a failed GitCode compare mutated the remote"
    tui.quit()
