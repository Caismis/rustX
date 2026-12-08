"use client";

import { Toggle as TogglePrimitive } from "@base-ui/react/toggle";
import { cva, type VariantProps } from "class-variance-authority";
import type React from "react";
import { cn } from "@/lib/utils";

export const toggleVariants = cva(
  "relative inline-flex shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border border-transparent font-medium text-sm outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-background disabled:pointer-events-none disabled:opacity-64 [&_svg:not([class*='size-'])]:size-4 [&_svg]:pointer-events-none [&_svg]:shrink-0",
  {
    defaultVariants: {
      size: "default",
      variant: "default",
    },
    variants: {
      size: {
        default: "h-9 min-w-9 px-2.5 sm:h-8 sm:min-w-8 sm:text-[13px]",
        lg: "h-10 min-w-10 px-3 sm:h-9 sm:min-w-9",
        sm: "h-8 min-w-8 px-2 text-xs sm:h-7 sm:min-w-7",
      },
      variant: {
        default:
          "bg-transparent text-muted-foreground hover:bg-accent hover:text-foreground data-pressed:bg-[var(--coss-accent-subtle,var(--accent))] data-pressed:text-[var(--coss-accent-text,var(--foreground))]",
        outline:
          "border-input bg-card text-muted-foreground shadow-xs/5 hover:bg-accent hover:text-foreground data-pressed:border-primary/40 data-pressed:bg-[var(--coss-accent-subtle,var(--accent))] data-pressed:text-[var(--coss-accent-text,var(--foreground))]",
      },
    },
  },
);

export function Toggle({
  className,
  variant,
  size,
  ...props
}: TogglePrimitive.Props & VariantProps<typeof toggleVariants>): React.ReactElement {
  return (
    <TogglePrimitive
      className={cn(toggleVariants({ className, size, variant }))}
      data-slot="toggle"
      {...props}
    />
  );
}

export { TogglePrimitive };
