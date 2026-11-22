import { createFileRoute } from "@tanstack/react-router";
import { PageHeader } from "@/components/shell/page-header";
import { ChangesetCard } from "@/features/changeset/changeset-card";
import { StudioProposal } from "@/features/studio/proposal";

export const Route = createFileRoute("/app/Changeset/$name")({
  component: ChangesetPage,
});

function ChangesetPage() {
  const { name } = Route.useParams();
  return (
    <div className="flex h-full flex-col">
      <PageHeader title={`Changeset ${name}`} breadcrumb={{ label: "Changeset", to: "/app/$doctype", params: { doctype: "Changeset" } }} />
      <div className="mx-auto w-full max-w-5xl flex-1 space-y-4 overflow-y-auto p-4 md:p-6">
        <ChangesetCard key={name} name={name} />
        <StudioProposal key={`studio-${name}`} changeset={name} />
      </div>
    </div>
  );
}
