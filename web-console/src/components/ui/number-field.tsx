"use client";

import { NumberField as NumberFieldPrimitive } from "@base-ui/react/number-field";
import { MinusIcon, PlusIcon } from "lucide-react";
import * as React from "react";
import { cn } from "@/lib/utils";

const NumberFieldContext = React.createContext<{
  size: "sm" | "default" | "lg";
}>({ size: "default" });

export function NumberField({
  className,
  size = "default",
  ...props
}: NumberFieldPrimitive.Root.Props & {
  size?: "sm" | "default" | "lg";
}): React.ReactElement {
  return (
    <NumberFieldContext.Provider value={{ size }}>
      <NumberFieldPrimitive.Root
        className={cn("inline-flex flex-col items-start gap-1.5", className)}
        data-size={size}
        data-slot="number-field"
        {...props}
      />
    </NumberFieldContext.Provider>
  );
}

export function NumberFieldScrubArea({
  className,
  label,
  ...props
}: NumberFieldPrimitive.ScrubArea.Props & {
  label: string;
}): React.ReactElement {
  return (
    <NumberFieldPrimitive.ScrubArea
      className={cn("flex cursor-ew-resize select-none items-center gap-1.5", className)}
      data-slot="number-field-scrub-area"
      {...props}
    >
      <span className="font-medium text-foreground text-sm">{label}</span>
    </NumberFieldPrimitive.ScrubArea>
  );
}

export function NumberFieldGroup({
  className,
  ...props
}: NumberFieldPrimitive.Group.Props): React.ReactElement {
  const { size } = React.useContext(NumberFieldContext);
  return (
    <NumberFieldPrimitive.Group
      className={cn(
        "relative inline-flex items-center overflow-hidden rounded-lg border border-input bg-card text-foreground shadow-xs/5 ring-ring/24 transition-shadow focus-within:border-ring focus-within:ring-[3px] data-disabled:pointer-events-none data-disabled:opacity-64",
        size === "sm" && "h-8 sm:h-7",
        size === "default" && "h-9 sm:h-8",
        size === "lg" && "h-10 sm:h-9",
        className,
      )}
      data-slot="number-field-group"
      {...props}
    />
  );
}

export function NumberFieldDecrement({
  className,
  children,
  ...props
}: NumberFieldPrimitive.Decrement.Props): React.ReactElement {
  return (
    <NumberFieldPrimitive.Decrement
      className={cn(
        "inline-flex h-full aspect-square shrink-0 cursor-pointer items-center justify-center border-r border-border text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-40",
        className,
      )}
      data-slot="number-field-decrement"
      {...props}
    >
      {children ?? <MinusIcon className="size-3.5" aria-hidden="true" />}
    </NumberFieldPrimitive.Decrement>
  );
}

export function NumberFieldIncrement({
  className,
  children,
  ...props
}: NumberFieldPrimitive.Increment.Props): React.ReactElement {
  return (
    <NumberFieldPrimitive.Increment
      className={cn(
        "inline-flex h-full aspect-square shrink-0 cursor-pointer items-center justify-center border-l border-border text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-40",
        className,
      )}
      data-slot="number-field-increment"
      {...props}
    >
      {children ?? <PlusIcon className="size-3.5" aria-hidden="true" />}
    </NumberFieldPrimitive.Increment>
  );
}

export function NumberFieldInput({
  className,
  ...props
}: NumberFieldPrimitive.Input.Props): React.ReactElement {
  return (
    <NumberFieldPrimitive.Input
      className={cn(
        "h-full w-14 min-w-0 border-0 bg-transparent px-2 text-center font-medium text-[13px] text-foreground tabular-nums outline-none",
        className,
      )}
      data-slot="number-field-input"
      {...props}
    />
  );
}

export { NumberFieldPrimitive };
