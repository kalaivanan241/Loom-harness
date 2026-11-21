import { createFileRoute } from "@tanstack/react-router";
import { RolePermissionManager } from "@/features/permissions/role-permission-manager";

export const Route = createFileRoute("/app/role-permission-manager/$doctype")({
  component: PermRoute,
});

function PermRoute() {
  const { doctype } = Route.useParams();
  return <RolePermissionManager doctype={doctype} />;
}
