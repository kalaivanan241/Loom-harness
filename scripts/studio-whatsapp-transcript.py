#!/usr/bin/env python3
"""Write crates/loom_tests/fixtures/studio_whatsapp_transcript.json: Plugin
Studio's agent building the WhatsApp Assistant reference plugin (phase P4)
from the brief's prompt, as a replay transcript.

The plugin is examples/plugins/whatsapp-assistant. The agent reads the
site's DocTypes and the SDK, writes the plugin with one mistake (an order's
items can be missing), reads the build error and fixes it, loads it, checks
that an unsigned webhook is refused, looks at the sample data with run_code,
writes the tests, runs them and proposes the changeset. Run this after
changing the example; studio_whatsapp.rs checks the two agree.
"""
import json
import pathlib

repo = pathlib.Path(__file__).resolve().parent.parent
plugin = repo / "examples/plugins/whatsapp-assistant"
out = repo / "crates/loom_tests/fixtures/studio_whatsapp_transcript.json"

files = {
    p.relative_to(plugin).as_posix(): p.read_text()
    for p in sorted(plugin.rglob("*"))
    if p.is_file() and "dist" not in p.relative_to(plugin).parts and p.name != "loom-site.d.ts"
}
# The mistake, and its fix.
GOOD = "items: (order.items ?? []).map((i) => ({ item: i.item, qty: i.qty, amount: i.amount })),"
BAD = "items: order.items.map((i) => ({ item: i.item, qty: i.qty, amount: i.amount })),"
assert files["src/bot.ts"].count(GOOD) == 1, "bot.ts's order items changed; update this script"

steps = []
n = 0
# What the model is sent each turn: Studio's system prompt and tools, then
# the conversation so far (its own output and the tool results).
history = [9000]
spent = {"input": 0, "output": 0}


def turn(text, calls, result_tokens=400):
    """One model response: some text, then one or more tool calls (a model
    makes independent calls together)."""
    global n
    content = []
    if text:
        content.append({"type": "text", "text": text})
    out_tokens = len(text or "") // 4 + 20
    for tool, inp in calls:
        n += 1
        content.append({"type": "tool_use", "id": f"toolu_w{n:02}", "name": tool, "input": inp})
        out_tokens += len(json.dumps(inp)) // 4 + 20
    steps.append({"content": content, "stop_reason": "tool_use", "usage": {"input_tokens": history[0], "output_tokens": out_tokens}})
    spent["input"] += history[0]
    spent["output"] += out_tokens
    history[0] += out_tokens + result_tokens * len(calls)


def write(*paths, text=None, note=None):
    turn(note, [("write_file", {"path": p, "content": files[p] if text is None else text}) for p in paths], 40)


turn("I'll start with what the site has: customers, orders, invoices and products.", [("list_doctypes", {})], 300)
turn(None, [("get_doctype", {"name": name}) for name in ["Customer", "Sales Order", "Sales Invoice", "Item"]], 500)
turn(
    "Customers have a `mobile_no`, which is how I'll link WhatsApp numbers to them. Orders and invoices link to the customer. "
    "Now the parts of the SDK this needs: routes for the webhook, the queue, and the model with tools scoped to one customer.",
    [("sdk_reference", {"topic": "LlmRunOptions"}), ("sdk_reference", {"topic": "Request"}), ("example_plugin", {"kind": "integration"})],
    1500,
)
write(
    "plugin.json",
    "doctypes/wa_conversation.json",
    "doctypes/wa_message.json",
    "doctypes/wa_settings.json",
    note=(
        "The plan:\n"
        "- a public webhook that checks Meta's signature over the raw body, answers at once and queues each message;\n"
        "- its own conversation and message DocTypes, with the 24-hour service window and bot/human/closed modes;\n"
        "- an assistant whose tools only read the conversation's own customer (set in the run's scope, which the model can't change);\n"
        "- staff routes to take over and hand back, an inbox page, a customer sidebar, and `messaging.whatsapp` for other plugins.\n\n"
        "I'll ask only for the DocTypes it reads, Meta's API host and three secrets."
    ),
)
write("src/service.d.ts", "src/graph.ts", "src/conversations.ts", note="The service other plugins will use, then sending and the conversation logic.")
turn(None, [("write_file", {"path": "src/outbound.ts", "content": files["src/outbound.ts"]}), ("write_file", {"path": "src/bot.ts", "content": files["src/bot.ts"].replace(GOOD, BAD)})], 40)
write("src/server.ts")
write(
    "ui/inbox.html",
    "ui/inbox/inbox.css",
    "ui/inbox/main.ts",
    "ui/customer-sidebar.ts",
    note="The inbox page reads through the desk as the person using it and sets text only with textContent; the sidebar is a small module for the customer form.",
)
turn(None, [("build", {})], 300)
turn(
    "The build caught a real case: an order's items are optional, so an order saved without lines would break the tool. I'll treat them as empty.",
    [("edit_file", {"path": "src/bot.ts", "old": BAD, "new": GOOD})],
    40,
)
turn(None, [("build", {})], 100)
turn("It builds. I'll load it and check the webhook refuses a request without Meta's signature.", [("load", {})], 200)
turn(
    None,
    [("simulate", {"kind": "route", "method": "POST", "path": "/webhooks/whatsapp", "body": "{\"entry\":[]}", "headers": {"content-type": "application/json"}})],
    300,
)
turn(
    "Refused with 401, as it should be. How many of the sample customers have a mobile number to match on?",
    [("run_code", {"code": "const all = await ctx.docs.list(\"Customer\", { fields: [\"id\", \"mobile_no\"], limit: 500 });\nreturn { customers: all.length, with_mobile: all.filter((c) => c.mobile_no).length };"})],
    100,
)
write(
    "tests/helpers.ts",
    "tests/webhook.test.ts",
    "tests/assistant.test.ts",
    "tests/staff.test.ts",
    note=(
        "Now the tests, with WhatsApp's API mocked and the model scripted: verification and signatures, duplicates, "
        "linking, statuses, the assistant's scoped tools, a prompt-injection attempt, the reply limit, the 24-hour window, "
        "staff actions and the service."
    ),
)
write("README.md", note="And a README with the setup steps, the permissions, and WhatsApp's rules for business bots.")
turn(None, [("build", {})], 100)
turn(None, [("run_tests", {})], 1500)
turn("Every test passes and every route and job is covered. Proposing it.", [("propose_changeset", {})], 800)
final_text = (
    "I've proposed **WhatsApp Assistant 1.0.0** for your approval.\n\n"
    "Messages to your WhatsApp Business number arrive in an inbox (WhatsApp in the desk), linked to the customer "
    "with that mobile number. The assistant answers questions about that customer's own orders and invoices and "
    "about products, and hands over to a person when it's unsure; staff can take over and hand back. It never "
    "sends free-form text more than 24 hours after the customer's last message, flagging the conversation for a "
    "template instead.\n\n"
    "It asks to read Customers, Sales Orders, Sales Invoices and Items, to call graph.facebook.com, for three "
    "secrets, and to use the language model. After you approve it, set the secrets and point Meta's webhook at "
    "/api/public/wa/webhooks/whatsapp (the README has the steps). Note that WhatsApp only allows bots that support "
    "your business, and bills business replies per message."
)
steps.append(
    {
        "content": [{"type": "text", "text": final_text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": history[0], "output_tokens": len(final_text) // 4},
    }
)
spent["input"] += history[0]
spent["output"] += len(final_text) // 4

out.write_text(json.dumps(steps, indent=1) + "\n")
cost = spent["input"] * 3 / 1e6 + spent["output"] * 15 / 1e6
print(f"wrote {out.relative_to(repo)}: {len(steps)} responses, {n} tool calls, "
      f"{spent['input']:,} input and {spent['output']:,} output tokens (${cost:.2f} at the default $3/$15 per Mtok)")
