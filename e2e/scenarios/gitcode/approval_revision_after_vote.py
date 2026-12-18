#!/usr/bin/env python3
# A successful CLI response and a carried vote cannot confirm a new revision.
from e2e.gitcode import APPROVE_ARGV, APPROVED, open_review

from e2e import Scenario, scenario


@scenario
def main(s: Scenario) -> None:
    env = {"E2E_VARIANT": "advanced-after-vote"}
    tui = open_review(s, env)
    tui.cmd("submit approve").wait_for("Event: Approve").keys("y")
    tui.wait_forge_log("carried approval on new head", notes=True)
    tui.wait_for("GitCode approval needs reconciliation", 20).reject(APPROVED)
    assert [call["argv"] for call in tui.mutations("gc")] == [APPROVE_ARGV]
    pending = s.session()["gitcode_pending_operation"]
    assert pending["revision"]["head_sha"] == "2" * 40 and pending["operation"]["kind"] == "approval", pending
    assert pending["local_ids"] == [], "a bare approval locked local comments"
    tui.quit()
