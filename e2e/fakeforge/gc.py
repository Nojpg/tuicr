"""Fake gc transport for GitCode PR #1. See fixtures in data/gitcode/."""

from __future__ import annotations

import json
import os
import re
import sys
import time
from pathlib import Path
from typing import Any, NoReturn
from urllib.parse import parse_qs, unquote

from .core import Fake
from .gc_approval import VOTE, approve, reviewers

PULLS = "repos/octo/demo/pulls"
PULL = PULLS + "/1"
NOTES = "gc_notes.json"
POSTS = "gc_post_count.json"
THREADS = "gc_threads.json"


def reply(f: Fake, body: Any, status: str = "200 OK") -> NoReturn:
    if "--include" in f.argv:
        sys.stdout.write(f"HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\r\n")
    f.out(body)


def fail(f: Fake, status: str, message: str, retry_after: int | None = None) -> NoReturn:
    if "--include" in f.argv:
        retry = "" if retry_after is None else f"Retry-After: {retry_after}\r\n"
        sys.stdout.write(f"HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{retry}\r\n")
        sys.stdout.write(json.dumps({"message": message}))
    f.fail(f"HTTP {status}: {message}")


def paged(rows: list[Any], query: dict[str, list[str]], cap: int = 100) -> list[Any]:
    page = int(query.get("page", ["1"])[0])
    size = min(int(query.get("per_page", ["30"])[0]), cap)
    return rows[(page - 1) * size : page * size]


def diff_refs(f: Fake, structured: dict[str, Any]) -> dict[str, str]:
    refs = dict(structured["diff_refs"])
    variant = f.variant() or ""
    if variant == "advanced-after-vote" and f.state_json(VOTE, None):
        refs["head_sha"] = "e" * 40
    if variant in ("moved-base", "moved-start", "moved-head"):
        refs[variant.removeprefix("moved-") + "_sha"] = "e" * 40
    if variant in ("stale-after-first-post", "stale-head-after-first-post") and f.state_json(
        "gc_confirmed_first.json", False
    ):
        refs["head_sha" if variant == "stale-head-after-first-post" else "start_sha"] = "e" * 40
    return refs


def pull_list(f: Fake, query: dict[str, list[str]], pr: dict[str, Any]) -> NoReturn:
    total = int(os.environ.get("E2E_GC_ROWS", "1"))
    cap = int(os.environ.get("E2E_GC_CAP", "100"))
    rows: list[dict[str, Any]] = [pr]
    for number in range(2, total + 1):
        row: dict[str, Any] = dict(pr)
        row.update(number=number, title=f"GitCode picker row {number}", head={**pr["head"], "ref": f"feature/{number}"})
        rows.append(row)
    if f.variant() == "ambiguous-branch":
        rows.append(
            {
                **pr,
                "number": 2,
                "head": {
                    **pr["head"],
                    "repo": {**pr["head"]["repo"], "full_name": "other/demo"},
                },
            }
        )
    if "head" in query:
        rows = [row for row in rows if row["head"]["ref"] == query["head"][0].split(":")[-1]]
    if f.variant() == "repeated-pages":
        query = {**query, "page": ["1"]}
    reply(f, paged(rows, query, cap))


def visible_notes(f: Fake) -> list[dict[str, Any]]:
    notes: list[dict[str, Any]] = f.state_json(NOTES, [])
    if f.variant() == "delete-confirmed-note":
        return []
    if f.variant() == "delay-confirm":
        return [note for note in notes if not note["delayed"]]
    return notes


def extra_inline_roots(f: Fake) -> list[dict[str, Any]]:
    if f.variant() != "seven-inline-roots":
        return []
    template = f.load_json("comments/101.json")
    roots = [
        {
            **template,
            "id": note_id,
            "note_id": note_id,
            "body": f"GitCode extra root {note_id}",
            "discussion_id": f"extra-discussion-{note_id}",
            "position": {**template["position"], "new_line": 7},
            "reply": [],
        }
        for note_id in range(501, 505)
    ]
    roots[-1]["reply"] = [{**template["reply"][0], "id": "505", "note_id": "505", "body": "GitCode extra reply 505"}]
    return roots


def hold_response(f: Fake, env_var: str, resource: str) -> None:
    release = os.environ.get(env_var)
    if release:
        f.record(f"held GitCode {resource}")
        for _ in range(200):
            if Path(release).exists():
                break
            time.sleep(0.05)
        f.record(f"released GitCode {resource}")


def thread_view(f: Fake, note: dict[str, Any]) -> dict[str, Any]:
    state = f.state_json(THREADS, {}).get(note.get("discussion_id"))
    if state is None:
        return note
    return {
        **note,
        "reply": [*(note.get("reply") or []), *state["replies"]],
        "resolved": note.get("resolved", False) or state["resolved"],
    }


def mutate_thread(f: Fake, discussion: str, *, resolve: bool) -> NoReturn:
    roots = f.load_json("comments.json") + visible_notes(f)
    root = next((root for root in roots if root["discussion_id"] == discussion), None)
    if root is None:
        f.unexpected("GitCode thread write must address a discussion ID")
    if resolve and root["comment_type"] != "diff_comment":
        f.unexpected("GitCode thread resolution must address an inline discussion")
    if os.environ.get("E2E_GC_REJECT_THREAD_WRITE") == "1":
        f.record("injected thread write rejection")
        fail(f, "403 Forbidden", "fixture rejected thread write")

    payload = json.loads(f.stdin or "")
    states = f.state_json(THREADS, {})
    state = states.setdefault(discussion, {"replies": [], "resolved": False})
    if resolve:
        if set(payload) != {"resolved"} or payload["resolved"] is not True:
            f.unexpected("GitCode thread resolution must supply resolved=true")
        state["resolved"] = True
        f.save_state(THREADS, states)
        reply(f, {"resolved": True})

    if set(payload) != {"body"} or not isinstance(payload["body"], str) or not payload["body"].strip():
        f.unexpected("GitCode thread reply must supply a nonempty body")
    note_id = f"reply-{sum(len(entry['replies']) for entry in states.values()) + 1}"
    viewer = f.load_json("user.json")
    state["replies"].append(
        {"id": note_id, "note_id": note_id, "author": viewer, "user": viewer, "body": payload["body"]}
    )
    f.save_state(THREADS, states)
    reply(f, {"note_id": note_id}, "201 Created")


def post_comment(f: Fake, refs: dict[str, str]) -> NoReturn:
    body = json.loads(f.stdin or "")
    attempt = f.state_json(POSTS, 0) + 1
    f.save_state(POSTS, attempt)
    if attempt == int(os.environ.get("E2E_GC_REJECT_POST", "0")):
        f.record("injected rejection")
        fail(f, "403 Forbidden", "fixture rejected this operation")

    if not isinstance(body.get("body"), str) or not body["body"]:
        f.unexpected("GitCode write must supply a nonempty body")
    if set(body) != {"body"} and (
        set(body) != {"body", "path", "position", "position_type"}
        or body["position_type"] != "text"
        or not isinstance(body["position"], int)
    ):
        f.unexpected("GitCode inline write must supply path, position and position_type")

    notes = f.state_json(NOTES, [])
    note_id = f"posted-{1001 + len(notes)}"
    viewer = f.load_json("user.json")
    note = {
        "id": note_id,
        "note_id": note_id,
        "author": viewer,
        "user": viewer,
        "body": body["body"],
        "discussion_id": f"discussion-{note_id}",
        "comment_type": "diff_comment" if "path" in body else "pr_comment",
        "is_outdated": False,
        "resolved": False,
        "reply": [],
        "delayed": attempt == int(os.environ.get("E2E_GC_DELAY_CONFIRM", "0")),
    }
    if "path" in body:
        note["position"] = {
            "position_type": "text",
            "path": body["path"],
            "old_path": body["path"],
            "new_path": body["path"],
            "new_line": body["position"],
            **refs,
        }
        if body["path"] == "src/greet.rs" and body["position"] == 8:
            note["position"]["old_line"] = 6
    notes.append(note)
    f.save_state(NOTES, notes)
    if attempt == int(os.environ.get("E2E_GC_LOSE_ACK", "0")):
        f.record("injected lost acknowledgement")
        reply(f, "{", "201 Created")
    reply(f, {"note_id": note_id}, "201 Created")


def handle(f: Fake) -> None:
    argv = f.argv
    f.start(read_stdin=f.flag("--input") == "-")
    if argv[:1] == ["version"] or argv[:1] == ["--version"]:
        f.out("gc version 0.19.0")
    if argv[:2] == ["api", "--help"]:
        f.out("Usage: gc api <endpoint> --include --method --input --no-interactive --no-update-check")
    if argv[:2] == ["pr", "review"]:
        approve(f, diff_refs(f, f.load_json("structured.json"))["head_sha"])
    if argv[:1] != ["api"] or len(argv) < 2:
        f.unexpected("unsupported gc command")
    if "--no-interactive" not in argv or "--no-update-check" not in argv:
        f.unexpected("gc request must disable interaction and update checks")
    ep = argv[1].lstrip("/")
    base, _, query_text = ep.partition("?")
    query = parse_qs(query_text)
    method = f.flag("--method") or "GET"
    if f.variant() == "logged-out":
        f.fail("authentication required; run gc auth login")
    if base == "user" and method == "GET":
        reply(f, f.load_json("user.json"))
    structured = f.load_json("structured.json")
    refs = diff_refs(f, structured)
    if f.variant() == "omitted-patch":
        greet = next(row for row in structured["diffs"] if row["statistic"]["new_path"] == "src/greet.rs")
        greet["added_lines"] = 2
        greet["remove_lines"] = 0
        greet["content"] = {}
    if base == PULL + "/comments" and method == "POST":
        return post_comment(f, refs)
    if method == "POST" and (discussion_reply := re.fullmatch(PULL + r"/discussions/([\w-]+)/comments", base)):
        return mutate_thread(f, discussion_reply[1], resolve=False)
    if method == "PUT" and (discussion_resolve := re.fullmatch(PULL + r"/comments/([\w-]+)", base)):
        return mutate_thread(f, discussion_resolve[1], resolve=True)
    if method != "GET":
        f.unexpected("unsupported gc API mutation")
    if base == PULL + "/files.json":
        reply(f, {**structured, "diff_refs": refs})
    if base == PULL + "/files":
        if f.variant() == "oversized-response":
            try:
                reply(f, "[" + (" " * (33 * 1024 * 1024)) + "]")
            except BrokenPipeError:
                # The consumer can close the pipe when the response crosses its byte limit.
                os._exit(0)
        raw_files = f.load_json("files.json")
        if f.variant() == "omitted-patch":
            greet = next(row for row in raw_files if row["patch"]["new_path"] == "src/greet.rs")
            greet["patch"]["diff"] = "The file is empty"
        reply(f, raw_files)
    if base == PULL + "/commits":
        reply(f, paged(f.load_json("commits.json"), query))
    if base == PULL + "/comments":
        notes = f.load_json("comments.json") + extra_inline_roots(f) + visible_notes(f)
        reply(f, paged([thread_view(f, note) for note in notes], query))
    detail = re.fullmatch(PULLS + r"/comments/([\w-]+)", base)
    if detail:
        note_id = detail[1]
        if f.variant() == "failed-thread-detail" and note_id == "101":
            fail(f, "404 Not Found", "fixture thread detail unavailable")
        if note_id == "101":
            hold_response(f, "E2E_GC_HOLD_THREAD_DETAIL", "thread detail")
        if note_id == "posted-1001" and f.variant() in ("stale-after-first-post", "stale-head-after-first-post"):
            f.save_state("gc_confirmed_first.json", True)
        for note in extra_inline_roots(f) + visible_notes(f):
            if str(note["id"]) == note_id:
                reply(f, thread_view(f, note))
        rel = f"comments/{note_id}.json"
        if f.has(rel):
            reply(f, thread_view(f, f.load_json(rel)))
        fail(f, "404 Not Found", "fixture note unavailable")
    if base == PULL and f.variant() == "rate-limited-once" and not f.state_json("gc_rate_limit.json", False):
        f.save_state("gc_rate_limit.json", True)
        f.record("injected 429 rate limit")
        fail(f, "429 Too Many Requests", "fixture rate limit", retry_after=0)
    if base in (PULLS, PULL):
        pr = f.load_json("pr.json")
        pr["head"]["sha"] = refs["head_sha"]
        pr["base"]["sha"] = refs["start_sha"]
        if base == PULLS:
            return pull_list(f, query, pr)
        vote = f.state_json(VOTE, None)
        if f.variant() == "advanced-after-vote" and vote:
            f.record("carried approval on new head")
            pr["approval_reviewers"] = reviewers(f, vote["head"])
        else:
            pr["approval_reviewers"] = reviewers(f, refs["head_sha"])
        reply(f, pr)
    compare = re.fullmatch(r"repos/contributor/demo/compare/([0-9a-f]{40})\.\.\.([0-9a-f]{40})", base)
    if compare and compare.groups() == ("a" * 40, "2" * 40):
        reply(f, f.load_json("compare.json"))
    blob = re.fullmatch(r"repos/(octo|contributor)/demo/contents/(.+)", base)
    if blob:
        owner, path = blob.groups()
        path = unquote(path)
        ref = query.get("ref", [""])[0]
        if re.fullmatch("[0-9a-f]{40}", ref) and ".." not in path.split("/") and not path.startswith("/"):
            rel = f"contents/{owner}/{ref}/{path}"
            if owner == "contributor" and path == "src/greet.rs" and ref == "2" * 40:
                if f.variant() == "missing-blob":
                    f.record("injected missing GitCode contents")
                    fail(f, "404 Not Found", "fixture blob unavailable")
                hold_response(f, "E2E_GC_HOLD_CONTENT", "contents")
            if f.has(rel):
                reply(f, f.load_json(rel))
            fail(f, "404 Not Found", "fixture blob unavailable")
    f.unexpected("GitCode endpoint has no fixture: " + ep)
