#!/usr/bin/env python3
# Checks transport selection for a GitCode checkout.
from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = s.forge_open("https://gitcode.com/octo/demo.git")
    calls = tui.forge_calls()
    gitcode_pr = [c for c in calls if c["tool"] == "gc" and c["argv"][:1] == ["api"] and "/pulls/1" in c["argv"][1]]
    assert gitcode_pr, f"gitcode.com PR did not route to gc; calls: {calls}"
    assert not any(c["tool"] == "gh" for c in calls), f"GitHub CLI was called for a GitCode PR: {calls}"
    tui.quit()
