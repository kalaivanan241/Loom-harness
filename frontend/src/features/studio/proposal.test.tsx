import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { DryRun } from "./api";
import { DryRunReport, TestReportView } from "./proposal";

const report: DryRun = {
  days: 7,
  hours: 168,
  stopped: null,
  covered_percent: 100,
  resaved: { "Sales Invoice": 6 },
  save_errors: [],
  jobs_per_day: [1, 1, 1, 1, 1, 1, 1],
  created: { "OVERDUE Reminder": 14 },
  changed: {},
  deleted: {},
  changes: [],
  emails: 14,
  email_examples: [{ to: ["ann@example.com"], subject: "Invoice INV-1 is overdue" }],
  notifications: 0,
  notification_examples: [],
  http_requests: 0,
  http_examples: [],
  failed_jobs: [],
  logs: { info: 7 },
  usage: { invocations: 7 },
  error: null,
  summary: "14 emails, 0 notifications, 14 OVERDUE Reminder created, 0 HTTP calls, 0 failed jobs",
};

describe("the dry-run report", () => {
  it("counts each kind of effect and shows examples", () => {
    render(<DryRunReport report={report} />);
    expect(screen.getByText("OVERDUE Reminder created").previousSibling).toHaveTextContent("14");
    expect(screen.getByText("emails").previousSibling).toHaveTextContent("14");
    expect(screen.getByText("HTTP calls").previousSibling).toHaveTextContent("0");
    expect(screen.getByText("Invoice INV-1 is overdue")).toBeInTheDocument();
    expect(screen.getByText(/saved again \(6 Sales Invoice\)/)).toBeInTheDocument();
    expect(screen.queryByText("Failures")).not.toBeInTheDocument();
  });

  it("says when it stopped early, and how far it got", () => {
    render(
      <DryRunReport
        report={{ ...report, hours: 53, covered_percent: 31, stopped: "the dry run's 60 s ran out: it covered 2 days 5 h of the 7 days (31%), 3180 jobs in" }}
      />,
    );
    expect(screen.getByText(/the clock ran for 2 days 5 h/)).toBeInTheDocument();
    expect(screen.getByTestId("dry-run-stopped")).toHaveTextContent("Stopped early: it covered 2 days 5 h of the 7 days (31%)");
  });

  it("says why it couldn't run", () => {
    render(<DryRunReport report={{ ...report, error: "the plugin didn't start" }} />);
    expect(screen.getByText(/couldn't run: the plugin didn't start/)).toBeInTheDocument();
  });

  it("lists failures", () => {
    render(<DryRunReport report={{ ...report, failed_jobs: [{ job: "plugin:x/schedule:remind", error: "boom", attempts: 3 }] }} />);
    expect(screen.getByText("Failures")).toBeInTheDocument();
    expect(screen.getByText("plugin:x/schedule:remind: boom")).toBeInTheDocument();
  });
});

describe("the test report", () => {
  it("marks what no test covers", () => {
    render(
      <TestReportView
        report={{ tests: [{ name: "reminds", passed: true }], covered: ["schedule remind"], not_covered: ["hook Sales Invoice:before_save"], error: null }}
      />,
    );
    expect(screen.getByLabelText("passed")).toBeInTheDocument();
    expect(screen.getByText("not tested: hook Sales Invoice:before_save")).toBeInTheDocument();
  });
});
