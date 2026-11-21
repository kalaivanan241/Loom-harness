import {
  BarChart3,
  Bolt,
  Box,
  CheckCircle2,
  FileText,
  Grid2x2,
  Home,
  Lock,
  Settings,
  Shield,
  Users,
  type LucideIcon,
} from "lucide-react";

/** Icon names used by app workspaces (`"icon": "users"` in hooks). */
const ICONS: Record<string, LucideIcon> = {
  home: Home,
  grid: Grid2x2,
  document: FileText,
  users: Users,
  settings: Settings,
  shield: Shield,
  lock: Lock,
  chart: BarChart3,
  check: CheckCircle2,
  cube: Box,
  bolt: Bolt,
};

export function AppIcon({ name, className }: { name?: string | undefined; className?: string }) {
  const Icon = ICONS[name ?? "grid"] ?? Grid2x2;
  return <Icon className={className} aria-hidden />;
}

export const APP_COLORS = [
  "#7C6EBF", "#D4A843", "#5BA375", "#C06E8A", "#5B8EC9",
  "#E07A5F", "#6BAAB0", "#9B7EB8", "#C9985B", "#6B9E5B",
];
