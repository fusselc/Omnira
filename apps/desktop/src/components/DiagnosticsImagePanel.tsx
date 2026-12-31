import type { ImageRuntimeStatus } from "../lib/ipc";
import { imageVariantBadge, variantBadgeClass } from "../lib/diagnosticsDisplay";

export function DiagnosticsImagePanel({ status }: { status: ImageRuntimeStatus }) {
  const badge = imageVariantBadge(status);

  return (
    <section className="rounded-xl border border-brand-border bg-brand-card p-4">
      <h2 className="text-sm font-semibold">Image engine</h2>
      <p className="mt-0.5 text-xs text-brand-textMuted">
        How Omnira creates images on this computer. It runs once per image and
        never opens a network port. The Create screen only says &ldquo;Running
        locally&rdquo;.
      </p>
      <dl className="mt-4 grid gap-3 sm:grid-cols-2">
        <div>
          <dt className="text-xs text-brand-textMuted">Engine</dt>
          <dd className="mt-0.5 select-text text-sm">stable-diffusion.cpp (sd-cli)</dd>
        </div>
        <div>
          <dt className="text-xs text-brand-textMuted">Selected runtime</dt>
          <dd className="mt-1">
            <span
              className={`rounded-full px-2.5 py-0.5 text-xs font-medium ${variantBadgeClass(badge.tone)}`}
            >
              {badge.label}
            </span>
          </dd>
        </div>
      </dl>
      {status.variant === "vulkan" && (
        <p className="mt-3 text-xs text-brand-textMuted">
          This label identifies the selected runtime, not measured GPU usage.
          Without a working Vulkan driver, the engine can run on the CPU.
        </p>
      )}
      {status.last_error && (
        <div className="mt-3 select-text text-xs">
          <span className="font-mono text-accent-danger">{status.last_error.code}</span>{" "}
          <span className="text-brand-textMuted">{status.last_error.message}</span>
          {status.last_error.detail && (
            <p className="mt-0.5 break-words font-mono text-[11px] text-zinc-600">
              {status.last_error.detail}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
