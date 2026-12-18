#!/usr/bin/env python3
# Original paths, merge-base context and fork head editor snapshots.
from e2e.gitcode import ADDED, editor_snapshot, fake_editor, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    tui = open_review(s, {"EDITOR": fake_editor(s)})
    tui.keys("}").cursor_on(ADDED).cmd("o1").wait_for("GitCode immutable first line")
    tui.cursor_on(ADDED).keys("e")
    path = editor_snapshot(s)
    blob = path.read_bytes()
    assert b'\tprintln!("GitCode added greeting");\n' in blob and blob.endswith(b"\n"), blob
    assert "2" * 40 in str(path), f"fork snapshot is not keyed by the reviewed head: {path}"
    assert path.stat().st_mode & 0o222 == 0, f"fork snapshot can be written: {path}"
    tui.forge_expect(r"repos/contributor/demo/contents/src/greet.rs\?ref=2{40}")
    (s.dir / "editor.argv").unlink()
    tui.wait_for("^ NORMAL ").cursor_on("legacy greeting").keys("e")
    deleted = editor_snapshot(s)
    assert deleted.read_text() == "// legacy greeting\n// legacy farewell\n"
    tui.forge_expect(r"repos/octo/demo/contents/src/legacy.rs\?ref=1{40}")
    tui.wait_for("^ NORMAL ").expect("legacy.rs").expect("renamed.rs")
    tui.quit()
