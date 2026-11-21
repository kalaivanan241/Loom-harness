import { createFileRoute } from "@tanstack/react-router";
import { DocTypeBuilder } from "@/features/doctype-builder/doctype-builder";

export const Route = createFileRoute("/app/DocType/new")({
  component: () => <DocTypeBuilder />,
});
