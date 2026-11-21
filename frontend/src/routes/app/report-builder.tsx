import { createFileRoute } from "@tanstack/react-router";
import { ReportBuilder } from "@/features/report/report-builder";

export const Route = createFileRoute("/app/report-builder")({
  component: ReportBuilder,
});
