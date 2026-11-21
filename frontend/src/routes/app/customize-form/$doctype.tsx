import { createFileRoute } from "@tanstack/react-router";
import { CustomizeForm } from "@/features/customize/customize-form";

export const Route = createFileRoute("/app/customize-form/$doctype")({
  component: CustomizeRoute,
});

function CustomizeRoute() {
  const { doctype } = Route.useParams();
  return <CustomizeForm key={doctype} doctype={doctype} />;
}
