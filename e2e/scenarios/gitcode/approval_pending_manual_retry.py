#!/usr/bin/env python3
# A vote with no confirmation can only be retried after explicit reconciliation.
from e2e.gitcode import APPROVE_ARGV, APPROVED, open_review
from e2e.repos import write

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    write(variant, "approval-not-recorded\n")
    env = {"E2E_VARIANT_FILE": str(variant), "E2E_GC_LOSE_APPROVAL_ACK": "1"}
    tui = open_review(s, env)
    with because("GitCode should offer a bare approval before checking how uncertain votes can be retried"):
        tui.cmd("submit approve").wait_for("Event: Approve")
    tui.keys("y").wait_forge_log("injected lost approval acknowledgement", 20, notes=True)
    tui.wait_for(r"GitCode.*(?:reconcil|pending|unconfirmed)", 20)
    assert [call["argv"] for call in tui.mutations("gc")] == [APPROVE_ARGV]
    tui.quit()

    restarted = open_review(s, env)
    restarted.wait_for("GitCode approval needs reconciliation", 20)
    # Replace the reopen warning so the next wait observes the result of the retry.
    restarted.save().cmd("submit approve").wait_for("GitCode approval needs reconciliation", 20)
    assert restarted.mutations("gc") == [], "an unconfirmed vote was automatically repeated"
    restarted.cmd("submit retry-pending").wait_for(r"Cleared the pending GitCode (?:approval|attempt)")

    variant.write_text("\n")
    restarted.cmd("submit approve").wait_for("Event: Approve").keys("y").wait_for(APPROVED, 20)
    assert [call["argv"] for call in restarted.mutations("gc")] == [APPROVE_ARGV]
    restarted.quit()
