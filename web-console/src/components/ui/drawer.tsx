"use client";

import { Drawer as DrawerPrimitive } from "@base-ui/react/drawer";
import { XIcon } from "lucide-react";
import type * as React from "react";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";

export function Drawer(props: DrawerPrimitive.Root.Props): React.ReactElement {
  return <DrawerPrimitive.Root data-slot="drawer" {...props} />;
}

export function DrawerTrigger(props: DrawerPrimitive.Trigger.Props): React.ReactElement {
  return <DrawerPrimitive.Trigger data-slot="drawer-trigger" {...props} />;
}

export function DrawerPortal(props: DrawerPrimitive.Portal.Props): React.ReactElement {
  return <DrawerPrimitive.Portal data-slot="drawer-portal" {...props} />;
}

export function DrawerBackdrop({
  className,
  ...props
}: DrawerPrimitive.Backdrop.Props): React.ReactElement {
  return (
    <DrawerPrimitive.Backdrop
      className={cn(
        // The drawer layers above in-page chrome (the repair notice sits at
        // z-900) but below the shared modal layer (z-1000): dialogs opened
        // while a non-modal inset drawer stays open — confirmations, task
        // creation, navigation guards — must paint and hit-test above it.
        // Popups launched from inside the drawer keep their own higher layers
        // (menus/selects/tooltips/toasts at z-1100+), so they are unaffected.
        "fixed inset-0 z-[950] bg-black/28 backdrop-blur-[1px] transition-opacity duration-200 data-ending-style:opacity-0 data-starting-style:opacity-0 motion-reduce:transition-none",
        className,
      )}
      data-slot="drawer-backdrop"
      {...props}
    />
  );
}

export function DrawerPopup({
  className,
  children,
  position = "right",
  variant = "inset",
  showCloseButton = false,
  closeLabel,
  showBackdrop = true,
  portalProps,
  ...props
}: DrawerPrimitive.Popup.Props & {
  position?: "right" | "left" | "bottom";
  variant?: "default" | "inset";
  showCloseButton?: boolean;
  closeLabel?: string;
  showBackdrop?: boolean;
  portalProps?: DrawerPrimitive.Portal.Props;
}): React.ReactElement {
  return (
    <DrawerPortal {...portalProps}>
      {showBackdrop && <DrawerBackdrop />}
      <DrawerPrimitive.Viewport
        className={cn(
          "fixed inset-0 z-[960] flex",
          !showBackdrop && "pointer-events-none",
          position === "right" && "justify-end",
          position === "left" && "justify-start",
          position === "bottom" && "items-end justify-center",
          variant === "inset" && "sm:p-3",
        )}
        data-coss-surface=""
        data-slot="drawer-viewport"
      >
        <DrawerPrimitive.Popup
          className={cn(
            "pointer-events-auto relative flex max-h-full flex-col overflow-hidden border border-border bg-card text-card-foreground shadow-xl outline-none transition-transform duration-200 motion-reduce:transition-none",
            position === "right" &&
              "h-full w-full data-ending-style:translate-x-full data-starting-style:translate-x-full",
            position === "left" &&
              "h-full w-full data-ending-style:-translate-x-full data-starting-style:-translate-x-full",
            position === "bottom" &&
              "w-full max-w-2xl rounded-t-2xl data-ending-style:translate-y-full data-starting-style:translate-y-full",
            variant === "inset" && position === "right" && "sm:w-[480px] sm:max-w-[calc(100vw-24px)]",
            variant === "inset" && position === "left" && "sm:w-[360px] sm:max-w-[calc(100vw-24px)]",
            variant === "inset" && position !== "bottom" && "sm:rounded-2xl",
            className,
          )}
          data-slot="drawer-popup"
          {...props}
        >
          {children}
          {showCloseButton && (
            <DrawerPrimitive.Close
              aria-label={closeLabel}
              className="absolute top-3 right-3"
              render={<Button size="icon" variant="ghost" />}
            >
              <XIcon className="size-4" aria-hidden="true" />
            </DrawerPrimitive.Close>
          )}
        </DrawerPrimitive.Popup>
      </DrawerPrimitive.Viewport>
    </DrawerPortal>
  );
}

export function DrawerHeader({
  className,
  ...props
}: React.ComponentProps<"div">): React.ReactElement {
  return (
    <div
      className={cn("flex flex-col gap-1 border-b border-border px-5 py-4", className)}
      data-slot="drawer-header"
      {...props}
    />
  );
}

export function DrawerTitle({
  className,
  ...props
}: DrawerPrimitive.Title.Props): React.ReactElement {
  return (
    <DrawerPrimitive.Title
      className={cn("m-0 font-semibold text-base text-foreground leading-snug", className)}
      data-slot="drawer-title"
      {...props}
    />
  );
}

export function DrawerDescription({
  className,
  ...props
}: DrawerPrimitive.Description.Props): React.ReactElement {
  return (
    <DrawerPrimitive.Description
      className={cn("m-0 text-muted-foreground text-[13px] leading-5", className)}
      data-slot="drawer-description"
      {...props}
    />
  );
}

export function DrawerPanel({
  className,
  ...props
}: React.ComponentProps<"div">): React.ReactElement {
  return (
    <div
      className={cn("flex-1 min-h-0 overflow-y-auto px-5 py-4", className)}
      data-slot="drawer-panel"
      {...props}
    />
  );
}

export function DrawerFooter({
  className,
  variant = "default",
  ...props
}: React.ComponentProps<"div"> & {
  variant?: "default" | "bare";
}): React.ReactElement {
  return (
    <div
      className={cn(
        "flex flex-col-reverse gap-2 px-5 py-3.5 sm:flex-row sm:justify-end",
        variant === "default" && "border-t border-border bg-muted/40",
        className,
      )}
      data-slot="drawer-footer"
      {...props}
    />
  );
}

export function DrawerClose(props: DrawerPrimitive.Close.Props): React.ReactElement {
  return <DrawerPrimitive.Close data-slot="drawer-close" {...props} />;
}

export { DrawerPrimitive };
