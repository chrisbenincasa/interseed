import type { ButtonHTMLAttributes, InputHTMLAttributes, ReactNode, SelectHTMLAttributes } from "react";
import { ChevronDown } from "lucide-react";

export function Card({
  children,
  className = "",
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={`rounded-lg border border-border-subtle bg-surface ${className}`}
    >
      {children}
    </div>
  );
}

export function SectionHeader({
  title,
  description,
  right,
}: {
  title: string;
  description?: string;
  right?: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="space-y-1">
        <h2 className="text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
          {title}
        </h2>
        {description && (
          <p className="text-xs text-ink-dim leading-relaxed">{description}</p>
        )}
      </div>
      {right}
    </div>
  );
}

export function Field({
  label,
  hint,
  optional,
  className = "",
  children,
}: {
  label: string;
  hint?: string;
  optional?: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={`space-y-1.5 ${className}`}>
      <div className="flex items-center justify-between gap-2">
        <label className="block text-xs font-medium text-ink">
          {label}
        </label>
        {optional && (
          <span className="text-[10px] font-mono uppercase tracking-wider text-ink-dim">
            Optional
          </span>
        )}
      </div>
      {children}
      {hint && (
        <p className="text-[11px] leading-relaxed text-ink-muted">{hint}</p>
      )}
    </div>
  );
}

export function FormSection({
  title,
  description,
  icon,
  children,
}: {
  title: string;
  description?: string;
  icon?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="space-y-4 border-t border-border-subtle pt-5 first:border-t-0 first:pt-0">
      <div className="space-y-0.5">
        <div className="flex items-center gap-2 text-xs font-semibold text-ink">
          {icon}
          <span>{title}</span>
        </div>
        {description && (
          <p className="text-xs text-ink-muted leading-relaxed">{description}</p>
        )}
      </div>
      {children}
    </div>
  );
}

type ButtonVariant = "primary" | "secondary" | "subtle" | "danger" | "ok";
type ButtonSize = "sm" | "md";

const BTN_VARIANT: Record<ButtonVariant, string> = {
  primary:
    "bg-accent text-on-accent font-semibold hover:bg-accent-bright border border-accent/80",
  secondary:
    "bg-elevated text-ink border border-border-strong hover:bg-hover",
  subtle:
    "bg-transparent text-ink-muted border border-border-subtle hover:bg-elevated hover:text-ink",
  danger:
    "bg-err/12 text-err-ink border border-err/40 hover:bg-err/20",
  ok:
    "bg-ok/12 text-ok-ink border border-ok/40 hover:bg-ok/20",
};

const BTN_SIZE: Record<ButtonSize, string> = {
  sm: "px-2.5 py-1 text-xs rounded-md gap-1.5",
  md: "px-3.5 py-1.5 text-sm rounded-md gap-2",
};

export function Button({
  variant = "secondary",
  size = "md",
  className = "",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
}) {
  return (
    <button
      {...props}
      className={`inline-flex items-center justify-center font-medium transition-colors disabled:opacity-45 disabled:pointer-events-none ${BTN_VARIANT[variant]} ${BTN_SIZE[size]} ${className}`}
    />
  );
}

export function Input({
  className = "",
  ...props
}: InputHTMLAttributes<HTMLInputElement>) {
  return (
    <input
      {...props}
      className={`w-full rounded-md border border-border-strong bg-canvas px-3 py-1.5 text-sm text-ink placeholder:text-ink-dim outline-none transition focus:border-accent focus:ring-1 focus:ring-accent/40 ${className}`}
    />
  );
}

export function Select({
  className = "",
  ...props
}: SelectHTMLAttributes<HTMLSelectElement>) {
  const isFullWidth = /\bw-full\b/.test(className);
  return (
    <div className={`relative ${isFullWidth ? "w-full" : "inline-block"}`}>
      <select
        {...props}
        className={`appearance-none rounded-md border border-border-strong bg-canvas py-1.5 pl-3 pr-9 text-sm text-ink outline-none transition focus:border-accent focus:ring-1 focus:ring-accent/40 disabled:cursor-not-allowed disabled:opacity-50 ${className}`}
      />
      <ChevronDown
        className="pointer-events-none absolute right-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-ink-muted"
        aria-hidden="true"
      />
    </div>
  );
}
