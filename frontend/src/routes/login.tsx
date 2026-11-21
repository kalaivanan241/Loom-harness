import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";
import { Login } from "@/features/auth/login";

export const Route = createFileRoute("/login")({
  validateSearch: z.object({ redirect: z.string().optional().catch(undefined) }),
  component: LoginRoute,
});

function LoginRoute() {
  const { redirect } = Route.useSearch();
  return <Login redirect={redirect} />;
}
