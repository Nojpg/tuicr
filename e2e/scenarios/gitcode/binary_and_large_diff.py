#!/usr/bin/env python3
# Reordered metadata inventories retain explicit hunkless file flags.
from e2e.gitcode import open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"E2E_VARIANT": "binary-and-large"})
    tui.expect("w-asset.dat").expect("x-large.txt")
    tui.keys("G").wait_for(r"file too large to display").wait_for(r"[Bb]inary file")
    tui.quit()
