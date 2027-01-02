/**
 * Create: local text-to-image generation (docs/image-provider.md). The only
 * screen that generates, reads, or deletes images.
 *
 * Prompt privacy: prompts live only in this form's state and in the
 * generate request. They are never written to localStorage, the URL,
 * or the console, and gallery entries do not display stored prompts.
 * Errors surface only as the normalized code's friendly copy.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  FilePlus,
  ImagePlus,
  Pencil,
  Square,
  Trash2,
} from "lucide-react";
import { pickImageModelFile } from "../lib/dialog";
import { formatBytes, formatWhen } from "../lib/format";
import {
  defaultImageDimension,
  imageDimensionBounds,
  validateImageDimensions,
} from "../lib/imageBounds";
import {
  initialImageJobState,
  isImageJobActive,
  listenImageJob,
  reduceImageJobEvent,
  type ImageJobUiState,
  type UnlistenImageJob,
} from "../lib/imageJob";
import {
  forImageSurface,
  ipc,
  toAppError,
  type AppError,
  type ImageArchitecture,
  type ImageEntry,
  type ImageGenerateRequest,
  type ImageModelEntry,
  type ImageRuntimeStatus,
} from "../lib/ipc";
import { acquire, release } from "../lib/singleFlight";
import { ErrorBanner } from "../components/ErrorBanner";
import { ModelNameInput } from "../components/ModelNameInput";

/** Sampler allowlist mirrored from the Rust supervisor (pinned build). */
export const SAMPLER_OPTIONS = [
  "euler",
  "euler_a",
  "heun",
  "dpm2",
  "dpm++2s_a",
  "dpm++2m",
  "dpm++2mv2",
  "ipndm",
  "ipndm_v",
  "lcm",
  "ddim_trailing",
  "tcd",
  "res_multistep",
  "res_2s",
  "er_sde",
  "euler_cfg_pp",
  "euler_a_cfg_pp",
  "euler_ge",
  "dpm++2m_sde",
  "dpm++2m_sde_bt",
  "lms",
] as const;

export function imageArchitectureLabel(architecture: ImageArchitecture): string {
  switch (architecture) {
    case "sd1":
      return "SD 1.x";
    case "sd2":
      return "SD 2.x";
    case "sdxl":
      return "SDXL";
    default: {
      const unreachable: never = architecture;
      throw new Error(`unknown image architecture: ${String(unreachable)}`);
    }
  }
}

export interface CreateFormValues {
  modelId: string;
  prompt: string;
  negativePrompt: string;
  width: number;
  height: number;
  steps: number;
  cfgScale: number;
  seedText: string;
  sampler: string;
}

/** Build the Step 5 generate request; empty optionals become null. */
export function buildImageGenerateRequest(
  values: CreateFormValues,
  jobId: string,
): ImageGenerateRequest {
  const seed = values.seedText.trim() === "" ? null : Number(values.seedText);
  return {
    jobId,
    modelId: values.modelId,
    prompt: values.prompt,
    negativePrompt: values.negativePrompt.trim() === "" ? null : values.negativePrompt,
    width: values.width,
    height: values.height,
    steps: values.steps,
    cfgScale: values.cfgScale,
    seed: seed !== null && Number.isFinite(seed) ? Math.trunc(seed) : null,
    sampler: values.sampler === "" ? null : values.sampler,
  };
}

/**
 * Generate is enabled only with a usable model, a prompt, in-bounds
 * dimensions, a ready runtime, and no active (or starting) job. It
 * re-enables only on a terminal job state.
 */
export function canGenerateCreate(args: {
  model: ImageModelEntry | null;
  prompt: string;
  width: number;
  height: number;
  active: boolean;
  starting: boolean;
  runtimeReady: boolean;
}): boolean {
  if (args.active || args.starting || !args.runtimeReady) return false;
  if (!args.model || args.model.status !== "ok") return false;
  if (args.prompt.trim() === "") return false;
  return validateImageDimensions(args.model.architecture, args.width, args.height) === null;
}

/**
 * The failed job's error, unless the engine banner already says the same
 * thing: a job that fails on a missing engine also makes the next status
 * check report it, and both would otherwise be on screen together.
 */
export function jobFailureToShow(
  job: ImageJobUiState,
  runtimeError: AppError | null,
): AppError | null {
  if (job.status !== "failed" || !job.error) return null;
  return job.error.code === runtimeError?.code ? null : job.error;
}

export function Create({ visible = true }: { visible?: boolean }) {
  const [models, setModels] = useState<ImageModelEntry[]>([]);
  const [images, setImages] = useState<ImageEntry[]>([]);
  const [runtimeStatus, setRuntimeStatus] = useState<ImageRuntimeStatus | null>(null);
  const [selectedModelId, setSelectedModelId] = useState("");
  const [prompt, setPrompt] = useState("");
  const [negativePrompt, setNegativePrompt] = useState("");
  const [widthText, setWidthText] = useState("512");
  const [heightText, setHeightText] = useState("512");
  const [stepsText, setStepsText] = useState("20");
  const [cfgText, setCfgText] = useState("7");
  const [seedText, setSeedText] = useState("");
  const [sampler, setSampler] = useState("");
  const [jobState, setJobState] = useState<ImageJobUiState>(initialImageJobState);
  const [starting, setStarting] = useState(false);
  const [preview, setPreview] = useState<{ id: string; url: string | null } | null>(null);
  const [galleryState, setGalleryState] = useState<"loading" | "ready" | "error">("loading");
  const galleryRead = useRef(0);
  const modelRead = useRef(0);
  const [clearing, setClearing] = useState(false);
  const [error, setError] = useState<AppError | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const startLockRef = useRef(false);
  const unlistenRef = useRef<UnlistenImageJob | null>(null);
  const jobIdRef = useRef<string | null>(null);
  const selectedModelIdRef = useRef("");

  const selectedModel = models.find((m) => m.id === selectedModelId) ?? null;
  const active = isImageJobActive(jobState.status);
  const width = Number(widthText);
  const height = Number(heightText);
  const runtimeReady =
    runtimeStatus !== null &&
    runtimeStatus.available &&
    runtimeStatus.storage_reconciled;
  const generateEnabled = canGenerateCreate({
    model: selectedModel,
    prompt,
    width,
    height,
    active,
    starting: starting || clearing,
    runtimeReady,
  });

  const reloadModels = useCallback(async () => {
    const request = ++modelRead.current;
    const list = await ipc.listImageModels();
    if (request !== modelRead.current) return [];
    setModels(list);
    return list;
  }, []);

  const reloadImages = useCallback(async () => {
    const request = ++galleryRead.current;
    setGalleryState("loading");
    try {
      const list = await ipc.listImages();
      if (request !== galleryRead.current) return;
      setImages(list);
      setPreview((current) => current && list.some(
        (image) => image.id === current.id && image.status === "ok",
      ) ? current : null);
      setGalleryState("ready");
    } catch {
      if (request === galleryRead.current) setGalleryState("error");
    }
  }, []);

  useEffect(() => {
    selectedModelIdRef.current = selectedModelId;
  }, [selectedModelId]);

  // Create stays mounted after its first visit, so each return refreshes
  // whatever changed meanwhile. The form and any running job are left alone.
  useEffect(() => {
    if (!visible) {
      // An armed "Click again to confirm" must not survive leaving the screen.
      setConfirmClear(false);
      return;
    }
    let live = true;
    void (async () => {
      try {
        const [status, modelList] = await Promise.all([
          ipc.imageRuntimeStatus(),
          ipc.listImageModels(),
        ]);
        if (!live) return;
        setRuntimeStatus(status);
        setModels(modelList);
        const firstOk = modelList.find((m) => m.status === "ok");
        if (firstOk && selectedModelIdRef.current === "") {
          setSelectedModelId(firstOk.id);
          const dim = String(defaultImageDimension(firstOk.architecture));
          setWidthText(dim);
          setHeightText(dim);
        }
      } catch (e) {
        if (live) setError(toAppError(e));
      }
      if (live) await reloadImages();
    })();
    return () => {
      live = false;
    };
  }, [visible, reloadImages]);

  useEffect(
    () => () => {
      unlistenRef.current?.();
      unlistenRef.current = null;
    },
    [],
  );

  // Generate stays disabled from click until the terminal event: the
  // invoke returning does not mean the job's first event has arrived.
  useEffect(() => {
    if (
      jobState.status === "completed" ||
      jobState.status === "cancelled" ||
      jobState.status === "failed"
    ) {
      setStarting(false);
      jobIdRef.current = null;
      unlistenRef.current?.();
      unlistenRef.current = null;
    }
  }, [jobState.status]);

  // Reuse the gallery's read instead of fetching a second full-size data URL.
  // Selection is independent of the last job and may change during that read.
  useEffect(() => {
    if (jobState.status !== "completed" || !jobState.imageId) return;
    setPreview({ id: jobState.imageId, url: null });
    void reloadImages();
  }, [jobState.status, jobState.imageId, reloadImages]);

  const previewReady = useCallback((id: string, url: string) => {
    setPreview((current) => current?.id === id && !current.url ? { id, url } : current);
  }, []);

  const selectModel = (id: string) => {
    setSelectedModelId(id);
    const model = models.find((m) => m.id === id);
    if (model) {
      const dim = String(defaultImageDimension(model.architecture));
      setWidthText(dim);
      setHeightText(dim);
    }
  };

  const addModel = async () => {
    setError(null);
    try {
      const selected = await pickImageModelFile();
      if (!selected) return;
      const entry = await ipc.addImageModel(selected);
      const list = await reloadModels();
      if (list.some((m) => m.id === entry.id)) {
        setSelectedModelId(entry.id);
        const dim = String(defaultImageDimension(entry.architecture));
        setWidthText(dim);
        setHeightText(dim);
      }
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const removeModel = async (id: string) => {
    setError(null);
    try {
      await ipc.removeImageModel(id);
      setModels((current) => current.filter((m) => m.id !== id));
      setSelectedModelId((current) => current === id ? "" : current);
      await reloadModels();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const saveRename = async (id: string) => {
    const trimmed = editName.trim();
    setEditingId(null);
    if (!trimmed || models.find((model) => model.id === id)?.name === trimmed) return;
    try {
      await ipc.renameImageModel(id, trimmed);
      await reloadModels();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const generate = async () => {
    if (!generateEnabled || !selectedModel) return;
    if (!acquire(startLockRef)) return;
    setError(null);
    setPreview(null);
    setConfirmClear(false);
    setStarting(true);
    const jobId = crypto.randomUUID();
    jobIdRef.current = jobId;
    setJobState(initialImageJobState());
    let started = false;
    try {
      // Client-supplied job id: subscribe before invoking.
      const unlisten = await listenImageJob(jobId, (event) => {
        setJobState((state) => reduceImageJobEvent(state, event));
      });
      unlistenRef.current = unlisten;
      const values: CreateFormValues = {
        modelId: selectedModel.id,
        prompt,
        negativePrompt,
        width,
        height,
        steps: Number(stepsText),
        cfgScale: Number(cfgText),
        seedText,
        sampler,
      };
      await ipc.imageGenerate(buildImageGenerateRequest(values, jobId));
      started = true;
    } catch (e) {
      // Backend rejection (e.g. GenerationFailed validation): show the
      // normalized friendly copy and keep every form value untouched.
      unlistenRef.current?.();
      unlistenRef.current = null;
      jobIdRef.current = null;
      setJobState(initialImageJobState());
      setError(toAppError(e));
    } finally {
      release(startLockRef);
      if (!started) setStarting(false);
    }
  };

  const cancelJob = async () => {
    const jobId = jobIdRef.current;
    if (!jobId) return;
    try {
      await ipc.imageCancel(jobId);
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const deleteImage = async (id: string) => {
    setError(null);
    try {
      await ipc.deleteImage(id);
      setConfirmClear(false);
      setImages((current) => current.filter((image) => image.id !== id));
      setPreview((current) => current?.id === id ? null : current);
      await reloadImages();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const clearImages = async () => {
    if (!confirmClear) {
      setConfirmClear(true);
      return;
    }
    setConfirmClear(false);
    setError(null);
    setClearing(true);
    try {
      await ipc.clearImages();
      ++galleryRead.current;
      setPreview(null);
      setImages([]);
      setGalleryState("ready");
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setClearing(false);
    }
  };

  const bounds = selectedModel
    ? imageDimensionBounds(selectedModel.architecture)
    : null;
  const dimensionError =
    selectedModel && widthText.trim() !== "" && heightText.trim() !== ""
      ? validateImageDimensions(selectedModel.architecture, width, height)
      : null;
  const storageError =
    runtimeStatus && !runtimeStatus.storage_reconciled
      ? forImageSurface(
          runtimeStatus.last_error ??
            toAppError(new Error("image storage is not ready")),
        )
      : null;
  const runtimeError =
    runtimeStatus && runtimeStatus.storage_reconciled && !runtimeStatus.available
      ? forImageSurface(
          runtimeStatus.last_error ??
            toAppError(new Error("image runtime is not available")),
        )
      : null;
  const jobFailure = jobFailureToShow(jobState, runtimeError);
  const progressPercent =
    jobState.total > 0
      ? Math.min(100, Math.round((jobState.step / jobState.total) * 100))
      : 0;

  return (
    <div className="mx-auto flex h-full max-w-5xl flex-col gap-4 overflow-y-auto px-8 py-6">
      <header>
        <h1 className="text-xl font-semibold">Create</h1>
        <p className="mt-1 text-sm text-brand-textMuted">
          Running locally. Images are created on this computer, and nothing
          leaves it.
        </p>
        <p className="mt-1 text-sm text-brand-textMuted">
          Creating an image can take from a few seconds to several minutes, and
          longer when other apps are using a lot of memory.
        </p>
      </header>

      {error && (
        <ErrorBanner error={forImageSurface(error)} onDismiss={() => setError(null)} />
      )}
      {jobFailure && (
        <ErrorBanner
          error={forImageSurface(jobFailure)}
          onDismiss={() => setJobState(initialImageJobState())}
        />
      )}
      {storageError && (
        <div className="rounded-lg border border-accent-danger/30 bg-accent-danger/10 px-4 py-3 text-sm">
          <p className="font-medium text-zinc-100">{storageError.message}</p>
          <p className="mt-0.5 text-brand-textMuted">
            {storageError.suggested_action}
          </p>
          <p className="mt-1 text-xs text-brand-textMuted">
            Image storage could not be prepared. Restart Omnira to try again.
          </p>
        </div>
      )}
      {runtimeError && !storageError && (
        <ErrorBanner error={runtimeError} />
      )}

      <section className="rounded-xl border border-brand-border bg-brand-card p-5">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="font-semibold">Image model</h2>
          <button
            onClick={() => void addModel()}
            className="flex items-center gap-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
          >
            <FilePlus size={16} />
            Add image model
          </button>
        </div>
        {models.length === 0 ? (
          <p className="text-sm text-brand-textMuted">
            No image model added yet. Choose a .safetensors or .gguf image
            model file from your computer. Omnira does not download models,
            and the file stays where it is.
          </p>
        ) : (
          <ul className="flex flex-col gap-3">
            {models.map((m) => (
              <li
                key={m.id}
                tabIndex={-1}
                onKeyDown={(e) => {
                  if (e.key === "F2" && editingId !== m.id) {
                    e.preventDefault();
                    setEditingId(m.id);
                    setEditName(m.name);
                  }
                }}
                className={`flex items-center gap-4 rounded-xl border px-4 py-3 ${
                  m.id === selectedModelId
                    ? "border-accent-primary/60 bg-accent-primary/10"
                    : "border-brand-border"
                }`}
              >
                <div className="flex min-w-0 flex-1 items-start gap-3">
                  <input
                    type="radio"
                    id={`image-model-${m.id}`}
                    aria-label={m.name}
                    name="create-image-model"
                    className="mt-1"
                    checked={m.id === selectedModelId}
                    onChange={() => selectModel(m.id)}
                  />
                  <span className="min-w-0">
                    {editingId === m.id ? (
                      <ModelNameInput
                        label="Image model display name"
                        value={editName}
                        onChange={setEditName}
                        onSave={() => saveRename(m.id)}
                        onCancel={() => setEditingId(null)}
                      />
                    ) : (
                      <label className="block cursor-pointer truncate font-medium" htmlFor={`image-model-${m.id}`}>
                        {m.name}
                      </label>
                    )}
                    <label htmlFor={`image-model-${m.id}`} className="block cursor-pointer truncate text-xs text-zinc-600" title={m.path}>
                      {m.path}
                    </label>
                    <label htmlFor={`image-model-${m.id}`} className="mt-0.5 block cursor-pointer text-xs text-brand-textMuted">
                      {imageArchitectureLabel(m.architecture)} ·{" "}
                      {formatBytes(m.file_size_bytes)}
                      {m.status !== "ok" && (
                        <span className="text-accent-warning">
                          {" "}
                          · {m.status === "missing"
                            ? "File missing"
                            : m.status === "invalid"
                              ? "File invalid"
                              : "Not supported yet"}
                        </span>
                      )}
                    </label>
                  </span>
                </div>
                {editingId !== m.id && (
                  <button
                    onClick={() => {
                      setEditingId(m.id);
                      setEditName(m.name);
                    }}
                    className="rounded-lg border border-brand-border p-2 text-brand-textMuted hover:bg-brand-hover hover:text-zinc-100"
                    title="Rename display name (file path unchanged)"
                    aria-label="Rename image model"
                  >
                    <Pencil size={13} />
                  </button>
                )}
                <button
                  onClick={() => void removeModel(m.id)}
                  className="rounded-lg border border-brand-border p-2 text-brand-textMuted hover:bg-brand-hover hover:text-accent-danger"
                  title="Remove from Omnira (your file is not deleted)"
                  aria-label="Remove image model"
                >
                  <Trash2 size={13} />
                </button>
              </li>
            ))}
          </ul>
        )}
        <p className="mt-3 text-xs text-zinc-600">
          Removing an image model only removes it from this list. Your model
          file stays exactly where it is.
        </p>
      </section>

      <section className="rounded-xl border border-brand-border bg-brand-card p-5">
        <h2 className="mb-3 font-semibold">New image</h2>
        <div className="flex flex-col gap-3">
          <label className="block text-sm">
            <span className="text-brand-textMuted">Prompt</span>
            <textarea
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              rows={3}
              className="mt-1 w-full rounded-lg border border-brand-border bg-brand-deep px-3 py-2 text-sm outline-none placeholder:text-zinc-700 focus:border-accent-primary/50"
              placeholder="Describe the image to create"
            />
          </label>
          <label className="block text-sm">
            <span className="text-brand-textMuted">Negative prompt (optional)</span>
            <textarea
              value={negativePrompt}
              onChange={(e) => setNegativePrompt(e.target.value)}
              rows={2}
              className="mt-1 w-full rounded-lg border border-brand-border bg-brand-deep px-3 py-2 text-sm outline-none placeholder:text-zinc-700 focus:border-accent-primary/50"
              placeholder="What to avoid"
            />
          </label>
          <div className="grid grid-cols-2 gap-3">
            <NumberField label="Width" value={widthText} onChange={setWidthText} />
            <NumberField label="Height" value={heightText} onChange={setHeightText} />
          </div>
          {bounds && selectedModel && (
            <p className="text-xs text-brand-textMuted">
              Width and height: multiples of {bounds.dimensionMultiple}, from{" "}
              {bounds.minDimension} to {bounds.maxDimension}. Default for{" "}
              {imageArchitectureLabel(selectedModel.architecture)}:{" "}
              {bounds.defaultDimension}.
            </p>
          )}
          {dimensionError && (
            <p className="text-xs text-accent-warning">
              Check the width and height, then try again.
            </p>
          )}
          <details className="rounded-lg border border-brand-border px-3 py-2">
            <summary className="cursor-pointer rounded text-sm text-brand-textMuted outline-none hover:text-zinc-100 focus-visible:ring-1 focus-visible:ring-accent-primary/50">
              Advanced options
            </summary>
            <div className="mt-3 grid grid-cols-2 gap-3">
              <NumberField label="Steps" value={stepsText} onChange={setStepsText} hint="1 to 100" />
              <NumberField label="CFG scale" value={cfgText} onChange={setCfgText} hint="0 to 30" step="0.1" />
              <NumberField
                label="Seed (optional)"
                value={seedText}
                onChange={setSeedText}
                placeholder="Random"
              />
              <label className="block text-sm">
                <span className="text-brand-textMuted">Sampler</span>
                <select
                  value={sampler}
                  onChange={(e) => setSampler(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-brand-border bg-brand-deep px-3 py-2 text-sm outline-none focus:border-accent-primary/50"
                  aria-label="Sampler"
                >
                  <option value="">Default</option>
                  {SAMPLER_OPTIONS.map((option) => (
                    <option key={option} value={option}>
                      {option}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          </details>
          <div className="flex items-center gap-3">
            <button
              onClick={() => void generate()}
              disabled={!generateEnabled}
              className="flex items-center gap-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90 disabled:opacity-40"
            >
              <ImagePlus size={16} />
              Generate
            </button>
            {(active || starting) && (
              <button
                onClick={() => void cancelJob()}
                className="flex items-center gap-2 rounded-lg border border-brand-border px-4 py-2 text-sm hover:bg-brand-hover"
              >
                <Square size={14} />
                Cancel
              </button>
            )}
          </div>
          {jobState.status === "queued" && (
            <p className="text-sm text-brand-textMuted">Queued...</p>
          )}
          {jobState.status === "loading" && (
            <p className="text-sm text-brand-textMuted">Loading model...</p>
          )}
          {jobState.status === "running" && !jobState.finishing && (
            <div>
              <p className="text-sm text-brand-textMuted">
                Generating... Step {jobState.step} of {jobState.total}
              </p>
              <div className="mt-2 h-2 rounded-full bg-brand-deep">
                <div
                  className="h-2 rounded-full bg-accent-primary"
                  style={{ width: `${progressPercent}%` }}
                />
              </div>
            </div>
          )}
          {jobState.status === "running" && jobState.finishing && (
            <div>
              <p className="text-sm text-brand-textMuted">Finishing...</p>
              <div className="mt-2 h-2 animate-pulse rounded-full bg-accent-primary/40 motion-reduce:animate-none" />
            </div>
          )}
          {jobState.status === "cancelled" && (
            <p className="text-sm text-brand-textMuted">Generation stopped.</p>
          )}
          {jobState.status === "completed" && (
            <p className="text-sm text-brand-textMuted">Done.</p>
          )}
        </div>
        {preview?.url && (
          <img
            src={preview.url}
            alt="Generated image"
            className="mt-4 max-h-[420px] rounded-xl border border-brand-border object-contain"
          />
        )}
      </section>

      <section className="rounded-xl border border-brand-border bg-brand-card p-5">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="font-semibold">Gallery</h2>
          {images.length > 0 && (
            <button
              onClick={() => void clearImages()}
              onKeyDown={(e) => { if (e.key === "Escape") setConfirmClear(false); }}
              disabled={active || starting || clearing}
              className={`rounded-lg px-3 py-1.5 text-xs ${
                confirmClear
                  ? "bg-accent-danger text-white hover:bg-accent-danger/90"
                  : "border border-accent-danger/40 text-accent-danger hover:bg-accent-danger/10"
              } disabled:opacity-40`}
            >
              {clearing ? "Clearing..." : confirmClear ? "Click again to confirm" : "Clear all images"}
            </button>
          )}
        </div>
        {galleryState === "error" && (
          <p role="alert" className="mb-3 text-sm">
            Could not refresh the gallery.{" "}
            <button className="underline" onClick={() => void reloadImages()}>Retry gallery</button>
          </p>
        )}
        {galleryState === "loading" && <p role="status" className="text-sm">Loading gallery...</p>}
        {images.length === 0 && galleryState === "ready" ? (
          <p className="text-sm text-brand-textMuted">
            No images yet. Generated images will appear here.
          </p>
        ) : (
          <ul className="grid grid-cols-2 gap-3 md:grid-cols-3">
            {images.map((image) => (
              <GalleryItem
                key={image.id}
                image={image}
                onDelete={() => void deleteImage(image.id)}
                onSelect={(url) => setPreview({ id: image.id, url })}
                onReady={preview?.id === image.id && !preview.url ? previewReady : undefined}
              />
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}

function NumberField({
  label,
  value,
  onChange,
  hint,
  placeholder,
  step,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  hint?: string;
  placeholder?: string;
  step?: string;
}) {
  return (
    <label className="block text-sm">
      <span className="text-brand-textMuted">{label}</span>
      <input
        type="number"
        value={value}
        step={step ?? "1"}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="mt-1 w-full rounded-lg border border-brand-border bg-brand-deep px-3 py-2 text-sm outline-none placeholder:text-zinc-700 focus:border-accent-primary/50"
      />
      {hint && <span className="mt-0.5 block text-[11px] text-zinc-600">{hint}</span>}
    </label>
  );
}

function GalleryItem({
  image,
  onDelete,
  onSelect,
  onReady,
}: {
  image: ImageEntry;
  onDelete: () => void;
  onSelect: (url: string) => void;
  onReady?: (id: string, url: string) => void;
}) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    setUrl(null);
    setFailed(false);
    if (image.status !== "ok") return;
    let live = true;
    void ipc
      .imageRead(image.id)
      .then((loaded) => {
        if (live) setUrl(loaded);
      })
      .catch(() => {
        if (live) setFailed(true);
      });
    return () => {
      live = false;
    };
  }, [image.id, image.status, attempt]);

  useEffect(() => {
    if (url && image.status === "ok") onReady?.(image.id, url);
  }, [image.id, image.status, onReady, url]);

  return (
    <li className="rounded-xl border border-brand-border p-3">
      {image.status === "ok" && url ? (
        <button
          type="button"
          onClick={() => onSelect(url)}
          className="block w-full"
          aria-label="View image"
        >
          <img
            src={url}
            alt="Generated image"
            className="max-h-40 w-full rounded-lg object-contain"
          />
        </button>
      ) : image.status === "ok" && failed ? (
        <div className="flex h-40 flex-col items-center justify-center gap-2 text-sm">
          <p>Preview unavailable.</p>
          <button className="underline" onClick={() => setAttempt((n) => n + 1)}>Retry preview</button>
        </div>
      ) : (
        <div className="flex h-40 items-center justify-center rounded-lg bg-brand-deep text-xs text-brand-textMuted">
          {image.status === "ok" ? "Loading..." : "File missing"}
        </div>
      )}
      <div className="mt-2 flex items-center justify-between">
        <p className="text-xs text-brand-textMuted">
          {image.width}×{image.height} · {formatWhen(image.created_at)}
        </p>
        <button
          onClick={onDelete}
          className="rounded-lg border border-brand-border p-1.5 text-brand-textMuted hover:bg-brand-hover hover:text-accent-danger"
          title="Delete image"
          aria-label="Delete image"
        >
          <Trash2 size={13} />
        </button>
      </div>
    </li>
  );
}
