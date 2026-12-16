import { Loader2Icon } from "lucide-react";
import type React from "react";
import { cn } from "@/lib/utils";
import { useTranslation } from "@/locale/react";

export function Spinner({
  className,
  ...props
}: React.ComponentProps<typeof Loader2Icon>): React.ReactElement {
  const tx = useTranslation();
  const decorative = props["aria-hidden"] === true || props["aria-hidden"] === "true";
  return (
    <Loader2Icon
      aria-label={decorative ? undefined : tx("common:activity.loading")}
      className={cn("animate-spin", className)}
      role={decorative ? undefined : "status"}
      {...props}
    />
  );
}
