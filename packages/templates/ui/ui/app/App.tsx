import type { Loom } from "@loom/plugin-ui";
import { Check, Plus } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Badge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "../components/ui/card";
import { Input } from "../components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "../components/ui/table";

interface Task {
  id: string;
  title: string;
  done: boolean;
}

const DOCTYPE = "{{NAMESPACE}} Task";

export function App({ loom }: { loom: Loom }) {
  const [tasks, setTasks] = useState<Task[] | null>(null);
  const [title, setTitle] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  // Reads go through the desk, as the person using it (ui:read).
  const load = useCallback(async () => {
    const rows = await loom.docs.list(DOCTYPE, { fields: ["id", "title", "done"], orderBy: "done asc, modified desc", limit: 100 });
    setTasks(rows as unknown as Task[]);
  }, [loom]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  // Changes go through the plugin's own routes.
  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await action();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  // Forms can't submit in the sandbox: handle the event and stop it.
  function add(e: FormEvent) {
    e.preventDefault();
    if (!title.trim()) return;
    void run(async () => {
      await loom.api.post("/tasks", { title });
      setTitle("");
      loom.toast("Task added", { kind: "success" });
    });
  }

  const open = tasks?.filter((t) => !t.done).length ?? 0;

  return (
    <main className="mx-auto max-w-3xl p-4 md:p-6">
      <Card>
        <CardHeader>
          <CardTitle>Tasks</CardTitle>
          <CardDescription>{tasks ? `${open} open of ${tasks.length}` : "Loading…"}</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <div className="flex gap-2">
            <Input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && add(e)}
              placeholder="What needs doing?"
              aria-label="New task"
            />
            <Button type="button" onClick={add} disabled={busy || !title.trim()}>
              <Plus /> Add
            </Button>
          </div>
          {error && (
            <p role="alert" className="text-sm text-destructive">
              {error}
            </p>
          )}
          {tasks && tasks.length === 0 && <p className="py-6 text-center text-sm text-muted-foreground">No tasks yet.</p>}
          {tasks && tasks.length > 0 && (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Task</TableHead>
                  <TableHead>State</TableHead>
                  <TableHead className="text-right">
                    <span className="sr-only">Actions</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {tasks.map((t) => (
                  <TableRow key={t.id}>
                    <TableCell className={t.done ? "text-muted-foreground line-through" : undefined}>{t.title}</TableCell>
                    <TableCell>
                      <Badge variant={t.done ? "secondary" : "outline"}>{t.done ? "Done" : "Open"}</Badge>
                    </TableCell>
                    <TableCell className="text-right">
                      {!t.done && (
                        <Button
                          variant="outline"
                          size="sm"
                          disabled={busy}
                          onClick={() => run(() => loom.api.post(`/tasks/${encodeURIComponent(t.id)}/done`))}
                        >
                          <Check /> Done
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </CardContent>
      </Card>
    </main>
  );
}
