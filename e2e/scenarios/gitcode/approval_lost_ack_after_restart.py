#!/usr/bin/env python3
# Read back a pending vote after restart without repeating the mutation.
from e2e.gitcode import APPROVE_ARGV, open_review
from e2e.repos import write

from e2e import Scenario, because, scenario


@scenario
def main(s: Scenario) -> None:
    variant = s.dir / "variant"
    write(variant, "hide-approval\n")
    env = {"E2E_VARIANT_FILE": str(variant), "E2E_GC_LOSE_APPROVAL_ACK": "1"}
    tui = open_review(s, env)
    with because("A vote without comments must be available to test recovery after lost acknowledgement"):
        tui.cmd("submit approve").wait_for("Event: Approve")
    tui.keys("y").wait_forge_log("injected lost approval acknowledgement", 20, notes=True)
    tui.wait_for(r"GitCode.*(?:reconcil|pending|unconfirmed)", 20)
    assert [call["argv"] for call in tui.mutations("gc")] == [APPROVE_ARGV]
    tui.quit()

    variant.write_text("\n")
    restarted = open_review(s, env)
    restarted.wait_for("Recovered GitCode approval", 20)
    assert restarted.mutations("gc") == [], "restart replayed an approval with a lost acknowledgement"
    restarted.quit()
