#!/usr/bin/env python3
# Overall and moved old-side notes share one POST; an inline uses its new file line.
from e2e.gitcode import CONFIRM, SUCCESS, add_inline, open_review

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    repos.write(
        s.dir / "config/tuicr/config.toml",
        """comment_types = [{ id = "nit", label = "nitpick (non-blocking)" }]

[forge]
comment_type_format = "**{label}:** "
""",
    )
    tui = open_review(s)
    add_inline(tui, "native inline note")
    tui.keys("}").cursor_on("legacy greeting").comment("deleted line sent to summary")
    tui.comment("native overall note", key=";c")
    tui.cmd("submit comment").wait_for("1 comment cannot be posted inline").expect("src/legacy.rs:~1").keys("s")
    tui.wait_for(CONFIRM).expect("Inline: 1").expect("Moved to summary: 1").keys("y")
    tui.wait_for(SUCCESS, 20)
    posts = tui.forge_posts("gc")
    tag = "**nitpick (non-blocking):** "
    expected_summary = (
        f"{tag}native overall note\n\n## Unplaced comments\n- {tag}src/legacy.rs:~1: deleted line sent to summary"
        f" ([original line](https://gitcode.com/octo/demo/blob/{'1' * 40}/src/legacy.rs#L1))"
    )
    assert [p["payload"] for p in posts] == [
        {"body": expected_summary},
        {"body": f"{tag}native inline note", "path": "src/greet.rs", "position": 6, "position_type": "text"},
    ], posts
    assert all(p["argv"][1].lstrip("/") == "repos/octo/demo/pulls/1/comments" for p in posts), posts
    tui.forge_expect(r"repos/octo/demo/pulls/comments/posted-1001")
    tui.forge_expect(r"repos/octo/demo/pulls/comments/posted-1002")
    tui.quit()
