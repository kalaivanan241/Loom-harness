#!/usr/bin/env python3
"""Write crates/loom_tests/fixtures/studio_overdue_transcript.json: Plugin
Studio's agent building the overdue-reminders plugin, as a replay transcript
(acceptance tests P3.1 and P3.4).

The plugin is frontend/e2e/fixtures/studio-overdue. The agent writes it with
one mistake (it forgets a customer can be missing), reads the build error,
fixes it, then builds, loads, tries, tests and proposes. Run this after
changing the fixture; studio_transcript.rs checks the two agree.
"""
import json
import pathlib

repo = pathlib.Path(__file__).resolve().parent.parent
fixture = repo / "frontend/e2e/fixtures/studio-overdue"
out = repo / "crates/loom_tests/fixtures/studio_overdue_transcript.json"

files = {p.relative_to(fixture).as_posix(): p.read_text() for p in sorted(fixture.rglob("*")) if p.is_file()}
# The mistake, and its fix.
GOOD = "if (!customer?.email) continue;"
BAD = "if (!customer.email) continue;"
assert files["src/server.ts"].count(GOOD) == 1, "the fixture's customer check changed; update this script"

steps = []
n = 0


def turn(text, tool, inp, tokens=(1800, 120)):
    global n
    n += 1
    content = []
    if text:
        content.append({"type": "text", "text": text})
    content.append({"type": "tool_use", "id": f"toolu_s{n:02}", "name": tool, "input": inp})
    steps.append({"content": content, "stop_reason": "tool_use", "usage": {"input_tokens": tokens[0], "output_tokens": tokens[1]}})


turn("I'll look at the site's invoices and customers first.", "list_doctypes", {})
turn(None, "get_doctype", {"name": "Demo Invoice"})
turn(None, "get_doctype", {"name": "Demo Customer"})
turn("Invoices have an `invoice_date` and a status of Unpaid or Paid; customers have an email. Let me check the scheduler's API.", "sdk_reference", {"topic": "SchedulerService"})
turn(
    "I'll write the plugin: a schedule every minute, its own Reminder DocType so each invoice gets at most one reminder a day, and email.",
    "write_file",
    {"path": "plugin.json", "content": files["plugin.json"]},
    (2600, 420),
)
turn(None, "write_file", {"path": "doctypes/overdue_reminder.json", "content": files["doctypes/overdue_reminder.json"]}, (2900, 260))
turn(None, "write_file", {"path": "src/server.ts", "content": files["src/server.ts"].replace(GOOD, BAD)}, (3100, 640))
turn(None, "write_file", {"path": "README.md", "content": files["README.md"]}, (3600, 120))
turn(None, "build", {}, (3700, 30))
turn(
    "The build caught a real case: an invoice's customer can have been deleted. I'll skip those.",
    "edit_file",
    {"path": "src/server.ts", "old": BAD, "new": GOOD},
    (4300, 90),
)
turn("Now a test for the schedule: one unpaid old invoice gets one email and one reminder; a paid one gets none.", "write_file", {"path": "tests/remind.test.ts", "content": files["tests/remind.test.ts"]}, (4500, 380))
turn(None, "build", {}, (4900, 30))
turn("It builds. I'll load it into the sandbox and let an hour pass.", "load", {}, (5100, 40))
turn(None, "simulate", {"kind": "time", "advance": "1h"}, (5300, 40))
turn("It sent reminders for the sample's overdue invoices. Now the tests.", "run_tests", {}, (5700, 30))
turn("The tests pass and cover the schedule. Proposing it.", "propose_changeset", {}, (6000, 40))
steps.append(
    {
        "content": [
            {
                "type": "text",
                "text": (
                    "I've proposed **Overdue reminders 0.1.0** for your approval.\n\n"
                    "Every minute it looks for unpaid Demo Invoices more than 30 days old and emails the customer, "
                    "at most once a day per invoice, keeping a record of each reminder.\n\n"
                    "It asks to read Demo Invoices and Demo Customers, to manage its own reminder records, and to send email. "
                    "Its test passes, and the dry run with sample data is on the changeset. Review the changeset to install it."
                ),
            }
        ],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 6800, "output_tokens": 160},
    }
)

out.write_text(json.dumps(steps, indent=1) + "\n")
print(f"wrote {out.relative_to(repo)}: {len(steps)} responses")
