"use client";

import { mergeProps } from "@base-ui/react/merge-props";
import { useRender } from "@base-ui/react/use-render";
import * as React from "react";
import { cn } from "@/lib/utils";

export type SegmentedControlSize = "sm" | "default" | "lg";

const SegmentedControlSizeContext = React.createContext<SegmentedControlSize>("default");

export const segmentedControlItemSizeClassNames: Record<SegmentedControlSize, string> = {
  sm: "h-7 px-2.5 text-xs",
  default: "h-8 px-3 text-[13px]",
  lg: "h-9 px-3.5 text-sm",
};

export function SegmentedControl({
  className,
  size = "default",
  render,
  ...props
}: useRender.ComponentProps<"div"> & {
  size?: SegmentedControlSize;
}): React.ReactElement {
  const defaultProps = {
    className: cn(
      "relative inline-flex w-fit items-center gap-0.5 rounded-lg bg-muted p-0.5 text-muted-foreground",
      className,
    ),
    "data-size": size,
    "data-slot": "segmented-control",
  };
  const element = useRender({
    defaultTagName: "div",
    props: mergeProps<"div">(defaultProps, props),
    render,
  });

  return (
    <SegmentedControlSizeContext.Provider value={size}>
      {element}
    </SegmentedControlSizeContext.Provider>
  );
}

export function SegmentedControlItem({
  className,
  size,
  render,
  ...props
}: useRender.ComponentProps<"button"> & {
  size?: SegmentedControlSize;
}): React.ReactElement {
  const contextSize = React.useContext(SegmentedControlSizeContext);
  const resolvedSize = size ?? contextSize;

  const defaultProps = {
    className: cn(
      "relative inline-flex shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-md border border-transparent font-medium text-muted-foreground outline-none transition-[background-color,color,box-shadow] hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring data-checked:bg-card data-checked:text-foreground data-checked:shadow-xs/5 data-pressed:bg-card data-pressed:text-foreground data-pressed:shadow-xs/5 aria-pressed:bg-card aria-pressed:text-foreground aria-pressed:shadow-xs/5 aria-[current=page]:bg-card aria-[current=page]:text-foreground aria-[current=page]:shadow-xs/5 disabled:pointer-events-none disabled:opacity-50 [&_svg:not([class*='size-'])]:size-3.5 [&_svg]:shrink-0",
      segmentedControlItemSizeClassNames[resolvedSize],
      className,
    ),
    "data-size": resolvedSize,
    "data-slot": "segmented-control-item",
  };
  return useRender({
    defaultTagName: "button",
    props: mergeProps<"button">(defaultProps, props),
    render,
  });
}
