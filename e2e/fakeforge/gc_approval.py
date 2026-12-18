"""Approval state for the synthetic GitCode pull request."""

from __future__ import annotations

import os
from typing import Any, NoReturn

from .core import Fake

ATTEMPTS = "gc_approval_attempts.json"
VOTE = "gc_approval_vote.json"


def reviewers(f: Fake, head: str) -> list[dict[str, Any]]:
    viewer = f.load_json("user.json")
    approved = f.variant() != "hide-approval" and f.state_json(VOTE, None) == {"head": head, "id": viewer["id"]}
    pending_or_approved = {**viewer, "accept": approved, "accept_status": "true" if approved else "optional"}
    if f.variant() == "other-reviewer-approved":
        return [
            {"id": 321, "login": "other-reviewer", "accept": True, "accept_status": "true"},
            pending_or_approved,
        ]
    return [pending_or_approved]


def approve(f: Fake, head: str) -> NoReturn:
    if f.argv != [
        "pr",
        "review",
        "1",
        "-R",
        "octo/demo",
        "--approve",
        "--json",
        "--no-interactive",
        "--no-update-check",
    ]:
        f.unexpected("GitCode approval must target the fixture PR with no comment or force flag")
    attempt = f.state_json(ATTEMPTS, 0) + 1
    f.save_state(ATTEMPTS, attempt)
    if attempt == int(os.environ.get("E2E_GC_REJECT_APPROVAL", "0")):
        f.record("injected approval rejection")
        f.fail("HTTP/2 403 Forbidden\nfixture rejected approval")

    viewer = f.load_json("user.json")
    if f.variant() != "approval-not-recorded":
        f.save_state(VOTE, {"head": head, "id": viewer["id"]})
    if attempt == int(os.environ.get("E2E_GC_LOSE_APPROVAL_ACK", "0")):
        f.record("injected lost approval acknowledgement")
        f.out("{")
    f.out(
        {
            "number": 1,
            "action": "approved",
            "owner": "octo",
            "repo": "demo",
            "url": "https://gitcode.com/octo/demo/merge_requests/1",
        }
    )
