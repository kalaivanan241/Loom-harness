import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { FlaskConical, LogOut, PanelLeft, Puzzle, Search, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { api } from "@/lib/api/resource";
import { NotificationBell } from "@/features/notifications/notification-bell";
import { PluginSlot } from "@/features/plugins/trusted";
import { useTheme } from "@/features/workspace/theme";
import { isSystemManager, useSession } from "@/stores/session";
import { useUi } from "@/stores/ui";
import { ThemeToggle } from "./theme-toggle";

export function Navbar({ showSidebarToggle }: { showSidebarToggle: boolean }) {
  const user = useSession((s) => s.user);
  const roles = useSession((s) => s.roles);
  const setSession = useSession((s) => s.setSession);
  const setCommandOpen = useUi((s) => s.setCommandOpen);
  const toggleSidebar = useUi((s) => s.toggleSidebar);
  const setAssistantOpen = useUi((s) => s.setAssistantOpen);
  const navigate = useNavigate();
  const qc = useQueryClient();
  const theme = useTheme();

  async function logout() {
    try {
      await api.logout();
    } finally {
      setSession(null);
      qc.clear();
      await navigate({ to: "/login" });
    }
  }

  return (
    <header className="z-30 flex h-12 shrink-0 items-center gap-2 border-b bg-background px-3">
      {showSidebarToggle && (
        <Button variant="ghost" size="icon" onClick={toggleSidebar} aria-label="Toggle sidebar" className="hidden md:inline-flex">
          <PanelLeft className="size-4" />
        </Button>
      )}
      <Link to="/app" className="flex items-center gap-2 font-semibold" aria-label="Home">
        {theme.logo_url ? (
          <img src={theme.logo_url} alt="" className="h-7 w-7 rounded" />
        ) : (
          <span className="flex size-7 items-center justify-center rounded-lg bg-primary text-sm text-primary-foreground">
            {theme.brand_name.charAt(0)}
          </span>
        )}
        <span className="hidden text-sm sm:inline">{theme.brand_name}</span>
      </Link>

      <button
        type="button"
        onClick={() => setCommandOpen(true)}
        className="mx-auto flex h-8 w-full max-w-sm items-center gap-2 rounded-md border bg-muted/50 px-3 text-sm text-muted-foreground hover:bg-muted"
      >
        <Search className="size-4" />
        <span className="flex-1 text-left">Search or jump to…</span>
        <kbd className="hidden rounded border bg-background px-1.5 font-mono text-[10px] sm:inline">Ctrl K</kbd>
      </button>

      <PluginSlot name="navbar.right" props={{ user }} className="flex items-center gap-1" />
      <NotificationBell />
      <Button variant="ghost" size="icon" aria-label="Open assistant" onClick={() => setAssistantOpen(true)}>
        <Sparkles className="size-4" />
      </Button>
      <ThemeToggle />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon" className="rounded-full" aria-label="Account">
            <span className="flex size-7 items-center justify-center rounded-full bg-primary/15 text-xs font-semibold text-primary">
              {(user ?? "?").charAt(0).toUpperCase()}
            </span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-52">
          <DropdownMenuLabel className="truncate font-normal text-muted-foreground">{user}</DropdownMenuLabel>
          <DropdownMenuSeparator />
          {isSystemManager(roles, user) && (
            <>
              <DropdownMenuItem asChild>
                <Link to="/app/plugins">
                  <Puzzle /> Plugins
                </Link>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <Link to="/app/studio">
                  <FlaskConical /> Plugin Studio
                </Link>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
            </>
          )}
          <DropdownMenuItem onSelect={() => void logout()}>
            <LogOut /> Log out
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </header>
  );
}
