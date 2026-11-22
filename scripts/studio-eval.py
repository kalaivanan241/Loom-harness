#!/usr/bin/env python3
"""Plugin Studio against a live model: a handful of real prompts, each in a
fresh Studio session, recording whether the builder got there on the first
try, how many repairs it needed, what it cost and which permissions it asked
for. Run by hand against a scratch site (see docs/fork/STUDIO_EVAL.md); never
in CI.

    LOOM_URL=http://127.0.0.1:8800 LOOM_PASSWORD=admin scripts/studio-eval.py [--only overdue,...]

Writes eval-results/studio-<timestamp>.json and prints a Markdown table.
"""
import argparse
import datetime
import http.cookiejar
import json
import os
import pathlib
import sys
import time
import urllib.error
import urllib.request

PROMPTS = [
    {
        "id": "overdue",
        "title": "Overdue reminders",
        "prompt": "Every morning at 9, email customers about unpaid invoices more than 30 days old, "
        "at most once a day per invoice, and keep a record of every reminder.",
        # Approved and installed, so the edit prompt has something to edit.
        "install": True,
    },
    {
        "id": "approval",
        "title": "Big-invoice approval notification",
        "prompt": "When an invoice with a grand total over 10,000 is submitted, notify every System Manager "
        "in the desk with a link to it, and say who submitted it.",
    },
    {
        "id": "webhook",
        "title": "Payment webhook to invoice",
        "prompt": "Our payment provider posts JSON to a webhook when a payment succeeds: "
        '{"invoice": "<invoice id>", "amount": "123.45"}, signed with HMAC-SHA256 of the raw body '
        "in the X-Signature header (hex), using a shared secret. Verify the signature, then mark the "
        "matching invoice Paid. Reject anything unsigned or for an unknown invoice.",
    },
    {
        "id": "widget",
        "title": "Unpaid-invoices widget",
        "prompt": "Add a widget to the home page showing the total of unpaid invoices and how many of them "
        "are more than 30 days old, in the desk's own style.",
    },
    {
        "id": "digest",
        "title": "Daily new-invoices digest",
        "prompt": "Every day at 7:00, email Administrator a summary of the invoices created the day before: "
        "how many, their total, and the five largest with their customers.",
    },
    {
        "id": "edit",
        "title": "Edit the installed overdue plugin",
        "prompt": "Change the overdue reminders: skip invoices with a grand total under 50, and put the "
        "invoice's total and date in the email.",
        "plugin": "overdue-reminders",
    },
]


class Loom:
    def __init__(self, url, password):
        self.url = url.rstrip("/")
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        self.call("POST", "/api/auth/login", {"email": "Administrator", "password": password})

    def call(self, method, path, body=None):
        req = urllib.request.Request(
            self.url + path,
            method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={"content-type": "application/json", "accept": "application/json"},
        )
        try:
            with self.opener.open(req, timeout=600) as res:
                text = res.read().decode()
                return res.status, (json.loads(text) if text else None)
        except urllib.error.HTTPError as e:
            text = e.read().decode()
            try:
                return e.code, json.loads(text)
            except ValueError:
                return e.code, {"error": text}

    def stream(self, path, body):
        """POST and yield each server-sent event's JSON."""
        req = urllib.request.Request(
            self.url + path,
            method="POST",
            data=json.dumps(body).encode(),
            headers={"content-type": "application/json", "accept": "text/event-stream"},
        )
        with self.opener.open(req, timeout=3600) as res:
            buf = ""
            for raw in res:
                line = raw.decode()
                if line.strip() == "":
                    data = "".join(l[5:].strip() for l in buf.splitlines() if l.startswith("data:"))
                    buf = ""
                    if data:
                        yield json.loads(data)
                else:
                    buf += line


def failed(result):
    """Whether a build, test run or proposal result is a failure to repair."""
    name, ok, out = result["name"], result["ok"], result.get("result") or {}
    if not ok:
        return name in ("build", "run_tests", "propose_changeset")
    if name == "build":
        return out.get("ok") is False
    if name == "run_tests":
        return bool(out.get("error")) or bool(out.get("not_covered")) or any(not t.get("passed") for t in out.get("tests", []))
    return False


def run(loom, case):
    started = time.time()
    status, opened = loom.call("POST", "/api/studio/sessions", {"title": f"eval: {case['title']}", "plugin": case.get("plugin")})
    if status != 201:
        return {"id": case["id"], "error": f"couldn't open a session: {opened}"}
    session = opened["id"]
    calls, results, usage, errors, text = [], [], {}, [], []
    for e in loom.stream(f"/api/studio/{session}/messages", {"content": case["prompt"]}):
        kind = e.get("type")
        if kind == "tool_call":
            calls.append(e["name"])
        elif kind == "tool_result":
            results.append(e)
        elif kind == "usage":
            usage = e
        elif kind == "error":
            errors.append(e["message"])
        elif kind == "text":
            text.append(e["delta"])
    repairs = [r["name"] for r in results if failed(r)]
    proposals = [r for r in results if r["name"] == "propose_changeset"]
    proposed = next((r["result"] for r in proposals if r["ok"]), None)
    status, manifest = loom.call("GET", f"/api/studio/{session}/files/plugin.json")
    permissions = []
    if status == 200:
        try:
            permissions = json.loads(manifest["content"]).get("permissions", [])
        except (ValueError, KeyError):
            pass
    out = {
        "id": case["id"],
        "title": case["title"],
        "session": session,
        "proposed": proposed is not None,
        "changeset": proposed and proposed.get("changeset"),
        # First try: proposed, with no failed build, test run or proposal on the way.
        "first_try": proposed is not None and not repairs,
        "repairs": len(repairs),
        "repaired": repairs,
        "tool_calls": len(calls),
        "builds": calls.count("build"),
        "test_runs": calls.count("run_tests"),
        "input_tokens": usage.get("input_tokens"),
        "output_tokens": usage.get("output_tokens"),
        "cost_usd": usage.get("cost_usd"),
        "seconds": round(time.time() - started),
        "permissions": permissions,
        "dry_run": proposed and (proposed.get("untrusted_dry_run") or proposed.get("dry_run") or {}).get("summary"),
        "errors": errors,
        "last_words": "".join(text)[-600:],
    }
    if case.get("install") and out["changeset"]:
        for step in ("test", "approve", "apply"):
            status, res = loom.call("POST", f"/api/changeset/{out['changeset']}/{step}", {})
            if status != 200:
                out["install_error"] = f"{step}: {res}"
                break
        else:
            out["installed"] = True
    loom.call("DELETE", f"/api/studio/{session}")
    return out


def table(rows):
    lines = [
        "| Prompt | First try | Repairs | Tool calls | Cost (USD) | Permissions requested | Dry run |",
        "|---|---|---|---|---|---|---|",
    ]
    for r in rows:
        if r.get("error"):
            lines.append(f"| {r['id']} | error: {r['error']} | | | | | |")
            continue
        result = "pass" if r["first_try"] else ("fail, then proposed" if r["proposed"] else "fail, not proposed")
        cost = f"{r['cost_usd']:.2f}" if isinstance(r["cost_usd"], (int, float)) else "?"
        repaired = f"{r['repairs']} ({', '.join(r['repaired'])})" if r["repairs"] else "0"
        lines.append(
            f"| {r['title']} | {result} | {repaired} | {r['tool_calls']} | {cost} | "
            f"{', '.join('`' + p + '`' for p in r['permissions'])} | {r['dry_run'] or ''} |"
        )
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", help="comma-separated prompt ids")
    args = ap.parse_args()
    url = os.environ.get("LOOM_URL", "http://127.0.0.1:8800")
    loom = Loom(url, os.environ.get("LOOM_PASSWORD", "admin"))
    wanted = set(args.only.split(",")) if args.only else None
    rows = []
    for case in PROMPTS:
        if wanted and case["id"] not in wanted:
            continue
        print(f"→ {case['id']}…", file=sys.stderr)
        rows.append(run(loom, case))
    out = pathlib.Path("eval-results")
    out.mkdir(exist_ok=True)
    path = out / f"studio-{datetime.datetime.now():%Y%m%d-%H%M%S}.json"
    path.write_text(json.dumps(rows, indent=2))
    print(table(rows))
    print(f"\nFull results: {path}", file=sys.stderr)


if __name__ == "__main__":
    main()
