#!/usr/bin/env python3
# A browser URL opens from a directory with no checkout.
from e2e.gitcode import ADDED, TITLE, URL

from e2e import DeadPane, Failure, Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    outside = s.dir / "outside"
    outside.mkdir(parents=True)
    tui = s.start("pr", URL + "?view=files#diff", cwd=outside)
    try:
        tui.wait_for(TITLE, 20)
    except DeadPane as e:
        tui.wait_exit(status="any")
        raise Failure("GitCode browser URL did not open outside a checkout", e.evidence) from e
    tui.expect(ADDED).forge_expect("repos/octo/demo/pulls/1/files")
    assert not list(outside.iterdir()), "opening a GitCode URL created files in the working directory"
    assert all(c["tool"] == "gc" for c in tui.forge_calls()), "GitCode URL invoked another forge"
    tui.quit()
