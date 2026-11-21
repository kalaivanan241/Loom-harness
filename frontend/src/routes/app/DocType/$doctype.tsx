import { createFileRoute } from "@tanstack/react-router";
import { DocTypeBuilder } from "@/features/doctype-builder/doctype-builder";

export const Route = createFileRoute("/app/DocType/$doctype")({
  component: EditDocType,
});

function EditDocType() {
  const { doctype } = Route.useParams();
  return <DocTypeBuilder key={doctype} doctype={doctype} />;
}
