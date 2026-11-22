import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, FlaskConical, XCircle } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { studioApi, studioKeys, type DryRun, type TestReport } from "./api";

/** "2 days 5 h", "7 h". */
function span(hours: number) {
  const d = Math.floor(hours / 24);
  const h = hours % 24;
  const days = d === 1 ? "1 day" : `${d} days`;
  return d === 0 ? `${h} h` : h === 0 ? days : `${days} ${h} h`;
}

function Count({ n, label }: { n: number; label: string }) {
  return (
    <div className="rounded-md border px-3 py-2">
      <div className="text-lg font-semibold tabular-nums">{n.toLocaleString()}</div>
      <div className="text-xs text-muted-foreground">{label}</div>
    </div>
  );
}

/** What a week of sample activity did with the plugin installed. */
export function DryRunReport({ report }: { report: DryRun }) {
  if (report.error) {
    return <p className="text-sm text-destructive">The dry run couldn't run: {report.error}</p>;
  }
  const docs = [
    ...Object.entries(report.created).map(([d, n]) => ({ n, label: `${d} created` })),
    ...Object.entries(report.changed).map(([d, n]) => ({ n, label: `${d} changed` })),
    ...Object.entries(report.deleted).map(([d, n]) => ({ n, label: `${d} deleted` })),
  ];
  return (
    <div className="space-y-3 text-sm" data-testid="dry-run">
      <p className="text-muted-foreground">
        In a sandbox with sample data, the plugin's hooked documents were saved again
        {Object.keys(report.resaved).length > 0 &&
          ` (${Object.entries(report.resaved)
            .map(([d, n]) => `${n} ${d}`)
            .join(", ")})`}{" "}
        and the clock ran for {report.stopped ? span(report.hours) : `${report.days} days`}. Every email and request was held back.
      </p>
      {report.stopped && (
        <p className="rounded-md bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-400" data-testid="dry-run-stopped">
          Stopped early: it covered {span(report.hours)} of the {report.days} days ({report.covered_percent}%) because {report.stopped}. The counts
          are for that part of the week only.
        </p>
      )}
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        <Count n={report.emails} label="emails" />
        <Count n={report.notifications} label="notifications" />
        <Count n={report.http_requests} label="HTTP calls" />
        <Count n={report.failed_jobs.length} label="failed jobs" />
        {docs.map((d) => (
          <Count key={d.label} n={d.n} label={d.label} />
        ))}
      </div>
      <p className="text-xs text-muted-foreground">
        Jobs a day: <span className="tabular-nums">{report.jobs_per_day.join(" · ")}</span>
        {Object.keys(report.logs).length > 0 &&
          ` · logged ${Object.entries(report.logs)
            .map(([level, n]) => `${n} ${level}`)
            .join(", ")}`}
      </p>
      {report.email_examples.length > 0 && (
        <Examples title="Emails, for example">
          {report.email_examples.map((e, i) => (
            <li key={i}>
              <span className="font-medium">{e.subject}</span> <span className="text-muted-foreground">to {e.to.join(", ")}</span>
            </li>
          ))}
        </Examples>
      )}
      {report.http_examples.length > 0 && (
        <Examples title="HTTP calls, for example">
          {report.http_examples.map((h, i) => (
            <li key={i} className="font-mono text-xs">
              {h.method} {h.url}
            </li>
          ))}
        </Examples>
      )}
      {report.changes.length > 0 && (
        <Examples title="Changed documents, for example">
          {report.changes.map((c, i) => (
            <li key={i}>
              {c.doctype} <span className="font-mono text-xs">{c.id}</span>: {c.fields.join(", ")}
            </li>
          ))}
        </Examples>
      )}
      {(report.failed_jobs.length > 0 || report.save_errors.length > 0) && (
        <Examples title="Failures" tone="destructive">
          {report.failed_jobs.map((f, i) => (
            <li key={`j${i}`}>
              {f.job}: {f.error}
            </li>
          ))}
          {report.save_errors.map((e, i) => (
            <li key={`s${i}`}>{e}</li>
          ))}
        </Examples>
      )}
    </div>
  );
}

function Examples({ title, tone, children }: { title: string; tone?: "destructive"; children: React.ReactNode }) {
  return (
    <div>
      <h4 className={tone ? "text-xs font-medium text-destructive" : "text-xs font-medium"}>{title}</h4>
      <ul className="mt-1 list-disc space-y-0.5 pl-5">{children}</ul>
    </div>
  );
}

export function TestReportView({ report }: { report: TestReport }) {
  return (
    <div className="space-y-2 text-sm" data-testid="test-report">
      {report.error && <p className="text-destructive">{report.error}</p>}
      <ul className="space-y-1">
        {report.tests.map((t) => (
          <li key={t.name} className="flex items-start gap-2">
            {t.passed ? (
              <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-emerald-600" aria-label="passed" />
            ) : (
              <XCircle className="mt-0.5 size-4 shrink-0 text-destructive" aria-label="failed" />
            )}
            <span>
              {t.name}
              {t.message && <span className="block font-mono text-xs text-muted-foreground">{t.message}</span>}
            </span>
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap gap-1">
        {report.covered.map((c) => (
          <Badge key={c} variant="secondary">
            {c}
          </Badge>
        ))}
        {report.not_covered.map((c) => (
          <Badge key={c} variant="destructive">
            not tested: {c}
          </Badge>
        ))}
      </div>
    </div>
  );
}

/** On a changeset Studio proposed: the tests and the dry run it was proven with. */
export function StudioProposal({ changeset }: { changeset: string }) {
  const q = useQuery({
    queryKey: studioKeys.proposal(changeset),
    queryFn: () => studioApi.proposal(changeset),
    retry: false,
  });
  if (!q.data) return null;
  const p = q.data;
  return (
    <section className="space-y-4 rounded-md border p-4" data-testid="studio-proposal">
      <h3 className="flex items-center gap-2 text-sm font-semibold">
        <FlaskConical className="size-4 text-primary" />
        Proven in Plugin Studio: {p.plugin} {p.version}
      </h3>
      <div className="space-y-1">
        <h4 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">A week's dry run</h4>
        <DryRunReport report={p.dry_run} />
      </div>
      <div className="space-y-1">
        <h4 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Tests</h4>
        <TestReportView report={p.test_report} />
      </div>
    </section>
  );
}
