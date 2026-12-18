"""Shared fixture names for GitCode scenarios."""

from __future__ import annotations

import shutil
from pathlib import Path
from typing import TYPE_CHECKING

from .core import E2E_DIR
from .waits import wait_file

if TYPE_CHECKING:
    from .core import Scenario
    from .tui import Tui

REMOTE = "https://gitcode.com/octo/demo.git"
URL = "https://gitcode.com/octo/demo/merge_requests/1"
TITLE = "Review synthetic GitCode greeting"
ADDED = "GitCode added greeting"
FAREWELL = "GitCode added farewell"
CONFIRM = "Submit review to GitCode"
SUCCESS = "Submitted GitCode comments"
APPROVED = "Approved GitCode PR"
APPROVE_ARGV = ["pr", "review", "1", "-R", "octo/demo", "--approve", "--json", "--no-interactive", "--no-update-check"]


def open_review(s: Scenario, env: dict[str, str] | None = None) -> Tui:
    tui = s.start("pr", URL, keep=True, env=env).wait_for(TITLE, 20)
    # Once the async fixture threads are rendered, adding them cannot shift a cursor-sensitive action.
    return tui.wait_for("GitCode current thread")


def add_inline(tui: Tui, body: str, *, first: bool = True) -> Tui:
    if first:
        tui.keys("}")
    return tui.cursor_on(ADDED if first else FAREWELL).comment(body)


def fake_editor(s: Scenario) -> str:
    editor = s.dir / "gitcode-editor"
    editor.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(E2E_DIR / "data/fake_editor.py", editor)
    editor.chmod(0o755)
    return str(editor)


def editor_snapshot(s: Scenario) -> Path:
    log = wait_file(s.dir / "editor.argv")
    return Path(next(line.removeprefix("FILE ") for line in log.read_text().splitlines() if line.startswith("FILE ")))
