import { Toaster as Sonner, type ToasterProps } from "sonner";
import { useUi } from "@/stores/ui";

const Toaster = ({ ...props }: ToasterProps) => {
  const theme = useUi((s) => s.theme);
  return (
    <Sonner
      theme={theme}
      className="toaster group"
      style={
        {
          "--normal-bg": "var(--popover)",
          "--normal-text": "var(--popover-foreground)",
          "--normal-border": "var(--border)",
        } as React.CSSProperties
      }
      {...props}
    />
  );
};

export { Toaster };
