import type { ReactNode } from "react";
import { Link, type LinkProps } from "@tanstack/react-router";
import { ChevronLeft } from "lucide-react";

export interface PageHeaderProps {
  title: ReactNode;
  subtitle?: ReactNode;
  breadcrumb?: { label: string; to: LinkProps["to"]; params?: LinkProps["params"] };
  badge?: ReactNode;
  actions?: ReactNode;
}

export function PageHeader({ title, subtitle, breadcrumb, badge, actions }: PageHeaderProps) {
  return (
    <div className="flex flex-wrap items-center gap-3 border-b bg-background px-4 py-3 md:px-6">
      <div className="min-w-0 flex-1">
        {breadcrumb && (
          <Link
            to={breadcrumb.to}
            params={breadcrumb.params as never}
            className="inline-flex items-center gap-0.5 text-xs text-muted-foreground hover:text-primary"
          >
            <ChevronLeft className="size-3" />
            {breadcrumb.label}
          </Link>
        )}
        <div className="flex items-center gap-2">
          <h1 className="truncate text-lg font-semibold tracking-tight">{title}</h1>
          {badge}
        </div>
        {subtitle && <p className="text-xs text-muted-foreground">{subtitle}</p>}
      </div>
      {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
    </div>
  );
}
