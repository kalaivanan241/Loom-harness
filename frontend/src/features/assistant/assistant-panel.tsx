import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { useUi } from "@/stores/ui";

export function AssistantPanel() {
  const open = useUi((s) => s.assistantOpen);
  const setOpen = useUi((s) => s.setAssistantOpen);
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetContent className="w-full sm:max-w-lg">
        <SheetHeader>
          <SheetTitle>Assistant</SheetTitle>
          <SheetDescription>Describe an app and the assistant proposes it as a changeset.</SheetDescription>
        </SheetHeader>
      </SheetContent>
    </Sheet>
  );
}
