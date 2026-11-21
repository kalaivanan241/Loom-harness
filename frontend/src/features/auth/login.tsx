import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Loader2 } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { errorMessage } from "@/lib/api/client";
import { appKeys } from "@/lib/api/keys";
import { api } from "@/lib/api/resource";
import { useSession } from "@/stores/session";
import { useTheme } from "@/features/workspace/theme";

export function Login({ redirect }: { redirect?: string | undefined }) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const setSession = useSession((s) => s.setSession);
  const theme = useTheme();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      await api.login(email, password);
      const session = await qc.fetchQuery({ queryKey: appKeys.session, queryFn: api.session });
      setSession(session);
      // Only follow same-site redirects.
      const target = redirect && redirect.startsWith("/") && !redirect.startsWith("//") ? redirect : "/app";
      await navigate({ href: target, replace: true });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <main className="flex min-h-svh items-center justify-center bg-muted/40 px-4">
      <div className="w-full max-w-sm space-y-6">
        <div className="text-center">
          <div className="mx-auto mb-3 flex size-12 items-center justify-center rounded-xl bg-primary text-lg font-semibold text-primary-foreground">
            {theme.logo_url ? <img src={theme.logo_url} alt="" className="size-8" /> : theme.brand_name.charAt(0)}
          </div>
          <h1 className="text-2xl font-semibold tracking-tight">{theme.brand_name}</h1>
          <p className="text-sm text-muted-foreground">Sign in to continue</p>
        </div>
        <form onSubmit={(e) => void submit(e)} className="space-y-4 rounded-xl border bg-card p-6 shadow-sm">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <div className="space-y-1.5">
            <Label htmlFor="email">Email</Label>
            <Input id="email" autoComplete="username" autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="password">Password</Label>
            <Input id="password" type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </div>
          <Button type="submit" className="w-full" disabled={busy || !email || !password}>
            {busy && <Loader2 className="size-4 animate-spin" />}
            {busy ? "Signing in…" : "Sign in"}
          </Button>
        </form>
      </div>
    </main>
  );
}
