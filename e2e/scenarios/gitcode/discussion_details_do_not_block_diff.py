#!/usr/bin/env python3
# Discussions do not gate the diff and each inline root has one read.
from e2e.gitcode import ADDED, TITLE, URL

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    release = s.dir / "release-thread-detail"
    tui = s.start("pr", URL, env={"E2E_VARIANT": "seven-inline-roots", "E2E_GC_HOLD_THREAD_DETAIL": str(release)})
    try:
        tui.wait_forge_log("held GitCode thread detail", notes=True)
        with because("GitCode diff first paint waited for a held discussion detail"):
            tui.wait_for(TITLE, 3).expect(ADDED)
        tui.forge_reject("released GitCode thread detail", notes=True)
    finally:
        release.touch()

    replies = ("GitCode reply to current thread", "GitCode extra reply 505")
    for reply in replies:
        tui.wait_for(reply)
    screen = tui.screen()
    ordered = ["GitCode current thread", replies[0]]
    ordered += [f"GitCode extra root {note_id}" for note_id in range(501, 505)]
    ordered.append(replies[1])
    assert all(screen.count(body) == 1 for body in ordered), f"Missing or duplicated discussion text\n{screen}"
    assert sorted(ordered, key=screen.index) == ordered, f"Discussions or replies appear out of order\n{screen}"

    endpoint = "repos/octo/demo/pulls/comments/"
    calls = tui.forge_calls(where=lambda call: call["tool"] == "gc" and call["argv"][1].startswith(endpoint))
    details = sorted(call["argv"][1].removeprefix(endpoint) for call in calls)
    assert details == ["101", "201", "301", "501", "502", "503", "504"], (
        f"Expected exactly one detail per inline root and none per reply, got {details}"
    )
    tui.quit()
