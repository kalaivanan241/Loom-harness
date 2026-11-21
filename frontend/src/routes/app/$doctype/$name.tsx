import { createFileRoute } from "@tanstack/react-router";
import { DocForm } from "@/features/doc/doc-form";

export const Route = createFileRoute("/app/$doctype/$name")({
  component: FormRoute,
});

function FormRoute() {
  const { doctype, name } = Route.useParams();
  return <DocForm doctype={doctype} name={name} />;
}
