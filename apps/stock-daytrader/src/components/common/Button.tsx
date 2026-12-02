import type { ComponentPropsWithoutRef } from "react";

type Variant = "primary" | "subtle" | "danger" | "ghost";

export function Button({ type = "button", variant = "subtle", className = "", ...props }: ComponentPropsWithoutRef<"button"> & { variant?: Variant }) {
  return <button type={type} className={`button button-${variant} ${className}`} {...props} />;
}
