"use client";

import { cva, type VariantProps } from "class-variance-authority";
import type * as React from "react";
import { cn } from "@/lib/utils";

const alertVariants = cva(
  "relative grid w-full items-start gap-x-2.5 gap-y-1 rounded-xl border px-3.5 py-3 text-card-foreground text-[13px] leading-5 has-[>svg]:grid-cols-[calc(var(--spacing)*4)_1fr] has-[>[data-slot=alert-action]]:grid-cols-[1fr_auto] has-[>svg]:has-[>[data-slot=alert-action]]:grid-cols-[calc(var(--spacing)*4)_1fr_auto] [&>svg]:mt-0.5 [&>svg]:size-4 [&>svg]:shrink-0",
  {
    defaultVariants: {
      variant: "default",
    },
    variants: {
      variant: {
        default: "border-border bg-card [&>svg]:text-muted-foreground",
        error: "border-destructive/32 bg-destructive/6 [&>svg]:text-destructive-foreground",
        info: "border-info/32 bg-info/6 [&>svg]:text-info-foreground",
        success: "border-success/32 bg-success/6 [&>svg]:text-success-foreground",
        warning: "border-warning/36 bg-warning/8 [&>svg]:text-warning-foreground",
      },
    },
  },
);

export function Alert({
  className,
  variant,
  ...props
}: React.ComponentProps<"div"> & VariantProps<typeof alertVariants>): React.ReactElement {
  return (
    <div
      className={cn(alertVariants({ variant }), className)}
      data-slot="alert"
      role="alert"
      {...props}
    />
  );
}

export function AlertTitle({
  className,
  ...props
}: React.ComponentProps<"div">): React.ReactElement {
  return (
    <div
      className={cn("font-medium text-foreground [svg~&]:col-start-2", className)}
      data-slot="alert-title"
      {...props}
    />
  );
}

export function AlertDescription({
  className,
  ...props
}: React.ComponentProps<"div">): React.ReactElement {
  return (
    <div
      className={cn("flex flex-col gap-1.5 text-muted-foreground wrap-anywhere [svg~&]:col-start-2", className)}
      data-slot="alert-description"
      {...props}
    />
  );
}

export function AlertAction({
  className,
  ...props
}: React.ComponentProps<"div">): React.ReactElement {
  return (
    <div
      className={cn("col-start-2 row-span-2 row-start-1 flex items-center gap-1.5 self-center justify-self-end [svg~&]:col-start-3", className)}
      data-slot="alert-action"
      {...props}
    />
  );
}
