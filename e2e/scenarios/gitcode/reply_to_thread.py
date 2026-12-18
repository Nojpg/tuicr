#!/usr/bin/env python3
# Reply to an existing inline thread.
from e2e.gitcode import ADDED, open_review

from e2e import Scenario, because, scenario

CONFIRM = "Reply to GitCode"
ROOT = "GitCode current thread"
REPLY = "GitCode reply to current thread"
BODY = "New GitCode discussion reply"


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s)
    tui.keys("}").cursor_on(ROOT)
    with because("Reply to an existing GitCode thread opens a write confirmation"):
        tui.cmd(f"reply {BODY}").wait_for(CONFIRM)
    tui.keys("n").wait_gone(CONFIRM)
    assert tui.mutations("gc") == [], "cancelling the reply changed GitCode"

    tui.cursor_on(REPLY).cmd(f"reply {BODY}").wait_for(CONFIRM)
    assert tui.mutations("gc") == [], "reply was published before confirmation"
    tui.keys("y").wait_gone(CONFIRM).wait_for(BODY)
    assert tui.forge_count(r"repos/octo/demo/pulls/comments/101") >= 2, "reply did not reload its thread"

    first, second = "Reply from the editor", "Second editor line"
    tui.cmd("reply").wait_for("^ COMMENT ").type("Cancelled editor reply").keys("Escape").wait_for("^ NORMAL ")
    assert len(tui.mutations("gc")) == 1, "cancelling the reply editor changed GitCode"
    tui.cmd("reply").wait_for("^ COMMENT ")
    tui.paste(f"{first}\n{second}").keys("C-s").wait_for(CONFIRM)
    assert len(tui.mutations("gc")) == 1, "the editor reply was published before confirmation"
    tui.keys("y").wait_gone(CONFIRM).wait_for(first).wait_for(second)

    general = "Reply to the GitCode general conversation"
    tui.keys("M").cursor_on("GitCode general thread").cmd(f"reply {general}").wait_for(CONFIRM)
    tui.keys("y").wait_gone(CONFIRM).wait_for(general)

    tui.keys("}").cursor_on(ADDED)
    tui.cmd(f"reply {BODY}").wait_for("Place the diff cursor")
    posts = tui.forge_posts("gc")
    assert [p["argv"][1].lstrip("/") for p in posts] == [
        "repos/octo/demo/pulls/1/discussions/active-discussion/comments",
        "repos/octo/demo/pulls/1/discussions/active-discussion/comments",
        "repos/octo/demo/pulls/1/discussions/general-discussion/comments",
    ], posts
    assert [p["payload"] for p in posts] == [{"body": BODY}, {"body": f"{first}\n{second}"}, {"body": general}], posts
    tui.quit()
