import { createFileRoute } from "@tanstack/react-router";
import { SessionList } from "@/features/studio/session-list";

export const Route = createFileRoute("/app/studio/")({
  component: SessionList,
});
