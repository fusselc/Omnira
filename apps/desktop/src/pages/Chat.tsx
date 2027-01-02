import { useCallback, useEffect, useRef, useState } from "react";
import { Plus, Send, Square, Trash2, Boxes, Pencil, AlertTriangle } from "lucide-react";
import {
  ipc,
  toAppError,
  type AppError,
  type Conversation,
  type Message,
  type RuntimeStatus,
} from "../lib/ipc";
import { startStream, truncateToBudget, type StreamHandle } from "../lib/chat";
import { sendBlocker } from "../lib/chatGuards";
import { onConversationsCleared } from "../lib/conversationHistory";
import { acquire, release } from "../lib/singleFlight";
import { Markdown } from "../lib/markdown";
import { StatusPill } from "../components/StatusPill";
import { UnloadRuntimeButton } from "../components/UnloadRuntimeButton";
import { ErrorBanner } from "../components/ErrorBanner";
import { formatWhen } from "../lib/format";
import { onModelStop, useModelRegistry } from "../lib/modelSession";

export function Chat({
  visible = true,
  runtime,
  refreshRuntime,
  onGoToModels,
  onGoToDiagnostics,
}: {
  /** Chat stays mounted while hidden; this flags when it is on screen. */
  visible?: boolean;
  runtime: RuntimeStatus;
  refreshRuntime: () => Promise<void>;
  onGoToModels: () => void;
  onGoToDiagnostics: () => void;
}) {
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const { models: entries, reload, pending, failure } = useModelRegistry();
  const [activeId, setActiveId] = useState<string | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [draft, setDraft] = useState("");
  const [streamingText, setStreamingText] = useState<string | null>(null);
  const [generatingId, setGeneratingId] = useState<string | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [truncatedForId, setTruncatedForId] = useState<string | null>(null);
  const [pendingDelete, setPendingDelete] = useState<{
    id: string;
    stoppedGeneration: boolean;
  } | null>(null);
  const streamRef = useRef<StreamHandle | null>(null);
  const streamBufferRef = useRef("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const restoredRef = useRef(false);
  const listRead = useRef(0);
  const messageRead = useRef(0);
  const historyRevision = useRef(0);
  const sendRef = useRef<{ id: string | null } | null>(null);
  const [reading, setReading] = useState(false);
  const [readFailed, setReadFailed] = useState(false);
  const [preparing, setPreparing] = useState(false);
  const activeIdRef = useRef<string | null>(null);
  const mountedRef = useRef(true);
  const startLockRef = useRef(false);
  const [lengthLimitedIds, setLengthLimitedIds] = useState<string[]>([]);

  // Renaming & Fallback states
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const discardRename = useRef(false);
  const [dismissedFallback, setDismissedFallback] = useState(false);
  const [startingModel, setStartingModel] = useState(false);
  const registryReady = !pending && !failure && !startingModel;
  const models = registryReady ? entries : [];
  useEffect(() => onModelStop(() => streamRef.current?.cancel()), []);

  const generating = generatingId !== null;
  const viewingStream = generating && activeId === generatingId;
  const activeConvo = conversations.find((c) => c.id === activeId);
  /** Model tied to the active conversation (persisted), not the live runtime. */
  const conversationModelId = activeConvo?.model_id ?? null;
  /** Dropdown reflects the conversation's model when one is selected. */
  const dropdownModelId = conversationModelId ?? runtime.model_id;
  const conversationModel = models.find((m) => m.id === conversationModelId);
  const runtimeModel = models.find((m) => m.id === runtime.model_id);
  /** Registry entry removed; conversation still references the old id. */
  const conversationModelUnregistered =
    registryReady && conversationModelId != null && conversationModel === undefined;
  /** Registry entry exists but the on-disk .gguf is gone. */
  const conversationModelFileMissing = conversationModel?.status === "missing";
  const conversationModelInvalid = conversationModel?.status === "invalid";
  const needsRuntimeReload =
    conversationModelId != null &&
    conversationModel?.status === "ok" &&
    (conversationModelId !== runtime.model_id || runtime.state !== "ready") &&
    !generating;
  /**
   * The engine reports a model that is no longer in the registry (removed
   * while loaded) or whose file is gone. Nothing may be sent to it.
   */
  const loadedModelUnavailable =
    registryReady &&
    runtime.state === "ready" &&
    runtime.model_id != null &&
    runtimeModel?.status !== "ok";
  const canSend =
    !reading && !readFailed && !preparing &&
    sendBlocker({ runtime, models, conversationModelId, generating }) === null;
  /** Prefer the core's last_error while the engine is in error; otherwise the local stream/IPC error. */
  const engineError =
    runtime.state === "error" ? (runtime.last_error ?? error) : error;
  const showErrorEmpty =
    runtime.state === "error" && messages.length === 0 && !viewingStream;

  const loadConversations = useCallback(async () => {
    const read = ++listRead.current;
    const list = await ipc.listConversations();
    if (read === listRead.current) setConversations(list);
    return list;
  }, []);

  const selectThread = useCallback((id: string | null, fresh = false) => {
    restoredRef.current = true;
    const read = ++messageRead.current;
    activeIdRef.current = id;
    setActiveId(id);
    setMessages([]);
    setReadFailed(false);
    setError(null);
    setReading(!!id && !fresh);
    if (!id || fresh) return;
    void ipc.listMessages(id).then(
      (rows) => {
        if (read !== messageRead.current) return;
        setMessages(rows);
        setReading(false);
      },
      (e) => {
        if (read !== messageRead.current) return;
        setError(toAppError(e));
        setReading(false);
        setReadFailed(true);
        // Keep sending blocked until the history can actually be read.
      },
    );
  }, []);

  const discard = useCallback((id: string | null) => {
    ++historyRevision.current;
    ++listRead.current;
    setConversations((rows) => id ? rows.filter((c) => c.id !== id) : []);
    if (!id || sendRef.current?.id === id) {
      // Invalidate before cancel: the transport may finish synchronously.
      sendRef.current = null;
      streamRef.current?.cancel();
      streamRef.current = null;
      streamBufferRef.current = "";
      setPreparing(false);
      setGeneratingId(null);
      setStreamingText(null);
    }
    if (id && id !== activeIdRef.current) return;
    selectThread(null);
    setDraft("");
    setEditTitle("");
    setEditingId(null);
    setPendingDelete(null);
    setTruncatedForId(null);
    setError(null);
    if (!id) setLengthLimitedIds([]);
  }, [selectThread]);

  useEffect(() => onConversationsCleared(() => discard(null)), [discard]);

  const loadModels = useCallback(async () => {
    await reload();
  }, [reload]);

  useEffect(() => {
    let live = true;
    void (async () => {
      const [list, settings] = await Promise.all([
        loadConversations(), ipc.getSettings().catch(() => null),
      ]);
      if (!live || restoredRef.current) return;
      restoredRef.current = true;
      const lastId = settings?.last_conversation_id;
      if (lastId && list.some((c) => c.id === lastId)) selectThread(lastId);
    })().catch((e) => { if (live) setError(toAppError(e)); });
    return () => { live = false; };
  }, [loadConversations, selectThread]);

  // Chat is never unmounted, so registry changes made on Models (remove,
  // rename, add) and engine changes must be picked up when the user comes
  // back or when the loaded model changes underneath us.
  useEffect(() => {
    if (!visible) return;
    void loadModels();
    void loadConversations().catch((e) => setError(toAppError(e)));
  }, [visible, runtime.model_id, runtime.state, loadModels, loadConversations]);

  useEffect(() => {
    setTruncatedForId((prev) => (prev === activeId ? prev : null));
    setPendingDelete((prev) => (prev && prev.id !== activeId ? null : prev));
  }, [activeId]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      // App close / true unmount: abort so the cancelled path can persist
      // any partial assistant text (stream-boundary contract).
      streamRef.current?.cancel();
    };
  }, []);

  useEffect(() => {
    // Only track selections the user made this session, so the initial null
    // state cannot erase the thread we are about to restore.
    if (!restoredRef.current) return;
    void ipc.setLastConversation(activeId).catch(() => undefined);
  }, [activeId]);

  useEffect(() => {
    stickToBottomRef.current = true;
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [activeId]);

  useEffect(() => {
    const el = scrollRef.current;
    // A display:none thread has no scroll height. Catch up when it becomes
    // visible again, unless the reader deliberately scrolled away.
    if (!visible || !el || !stickToBottomRef.current) return;
    el.scrollTop = el.scrollHeight;
  }, [visible, messages, streamingText]);

  useEffect(() => {
    if (!visible) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (editingId !== null) {
        e.preventDefault();
        setEditingId(null);
        setEditTitle("");
        return;
      }
      if (pendingDelete !== null) {
        e.preventDefault();
        setPendingDelete(null);
        return;
      }
      if (generatingId !== null) {
        e.preventDefault();
        streamRef.current?.cancel();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [visible, editingId, pendingDelete, generatingId]);

  useEffect(() => {
    setDismissedFallback(false);
  }, [runtime.model_id]);

  const selectModel = async (modelId: string) => {
    if (!acquire(startLockRef)) return;
    setError(null);
    setStartingModel(true);
    try {
      const status = await ipc.startRuntime(modelId);
      if (activeId && status.state === "ready" && status.model_id === modelId) {
        await ipc.setConversationModel(activeId, modelId);
        await loadConversations();
      }
    } catch (e) {
      setError(toAppError(e));
    } finally {
      release(startLockRef);
      setStartingModel(false);
      await refreshRuntime();
    }
  };

  const loadConversationModel = async () => {
    if (!conversationModelId) return;
    await selectModel(conversationModelId);
  };

  const newConversation = async () => {
    // Defensive check: prevent programmatically creating empty conversations if not ready
    if (runtime.state !== "ready") return;
    const revision = historyRevision.current;
    try {
      const convo = await ipc.createConversation("New conversation", runtime.model_id);
      if (revision !== historyRevision.current) return;
      selectThread(convo.id, true);
      await loadConversations();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const cancelPendingDelete = () => {
    setPendingDelete(null);
  };

  const confirmDelete = async (id: string) => {
    setPendingDelete(null);
    try {
      await ipc.deleteConversation(id);
      discard(id);
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const requestDelete = (id: string) => {
    if (pendingDelete?.id === id) {
      void confirmDelete(id);
      return;
    }
    const stoppedGeneration = generatingId === id;
    if (stoppedGeneration) streamRef.current?.cancel();
    setPendingDelete({ id, stoppedGeneration });
  };

  const startRename = (convo: Conversation, e: React.MouseEvent | React.KeyboardEvent) => {
    e.stopPropagation();
    if (generating) return; // cannot conflict with active streaming
    discardRename.current = false;
    setEditingId(convo.id);
    setEditTitle(convo.title);
  };

  const cancelRename = () => {
    setEditingId(null);
    setEditTitle("");
  };

  const saveRename = async (id: string) => {
    const trimmed = editTitle.trim();
    if (!trimmed) {
      // Revert/cancel empty titles
      cancelRename();
      return;
    }
    const original = conversations.find((c) => c.id === id)?.title;
    if (trimmed === original) {
      cancelRename();
      return;
    }
    try {
      await ipc.renameConversation(id, trimmed);
      await loadConversations();
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setEditingId(null);
      setEditTitle("");
    }
  };

  const stopGeneration = () => {
    streamRef.current?.cancel();
  };

  const send = async () => {
    const content = draft.trim();
    if (!content || generating || !canSend || sendRef.current) return;
    const sendToken = { id: activeId };
    sendRef.current = sendToken;
    const current = () => sendRef.current === sendToken;
    setPreparing(true);
    setError(null);
    setDraft("");

    let persistedUser = false;
    try {
      // Ensure a conversation exists.
      let convoId = activeId;
      if (!convoId) {
        const title = content.length > 48 ? `${content.slice(0, 48)}...` : content;
        const convo = await ipc.createConversation(title, runtime.model_id);
        if (!current()) return;
        convoId = convo.id;
        sendToken.id = convoId;
        if (!activeIdRef.current) selectThread(convoId, true);
        await loadConversations();
      } else if (messages.length === 0) {
        const title = content.length > 48 ? `${content.slice(0, 48)}...` : content;
        await ipc.renameConversation(convoId, title);
        await loadConversations();
      }

      if (!current()) return;
      if (dropdownModelId && activeConvo?.model_id !== dropdownModelId) {
        await ipc.setConversationModel(convoId, dropdownModelId);
        await loadConversations();
      }

      // Persist the user message BEFORE streaming (stream-boundary contract).
      if (!current()) return;
      const userMsg = await ipc.addMessage(convoId, "user", content, "complete");
      if (!current()) return;
      persistedUser = true;
      const history = [...messages, userMsg];
      if (activeIdRef.current === convoId) {
        ++messageRead.current;
        setReading(false);
        setMessages(history);
      }

      // The core is the authority on whether an engine is actually up: this
      // fails with BackendUnavailable when llama-server died or was unloaded,
      // so nothing is ever streamed to a model that is not loaded. It also
      // supplies the character budget used for truncation.
      const budget = (await ipc.chatEndpoint()).context_chars_budget;
      if (!current()) return;
      const { messages: wire, truncated } = truncateToBudget(history, budget);
      setTruncatedForId(truncated ? convoId : null);

      streamBufferRef.current = "";
      setPreparing(false);
      setGeneratingId(convoId);
      setStreamingText("");

      const persistAssistant = async (
        text: string,
        status: "complete" | "interrupted",
        lengthLimited = false,
      ) => {
        if (!current()) return;
        streamRef.current = null;
        const finishUi = () => {
          if (!current() || !mountedRef.current) return;
          sendRef.current = null;
          setStreamingText(null);
          setGeneratingId(null);
        };
        if (text.length === 0 && status === "interrupted") {
          finishUi();
          return;
        }
        try {
          const saved = await ipc.addMessage(convoId, "assistant", text, status);
          if (!current()) return;
          if (lengthLimited) {
            setLengthLimitedIds((prev) =>
              prev.includes(saved.id) ? prev : [...prev, saved.id],
            );
          }
          const listed = await ipc.listMessages(convoId);
          if (current() && mountedRef.current && activeIdRef.current === convoId) {
            ++messageRead.current;
            setReading(false);
            setMessages(listed);
          }
        } catch (e) {
          if (current() && mountedRef.current) setError(toAppError(e));
        } finally {
          if (current() && mountedRef.current) {
            void loadConversations().catch((e) => setError(toAppError(e)));
          }
          finishUi();
        }
      };

      streamRef.current = startStream(wire, {
        onChunk: (delta) => {
          if (!current()) return;
          streamBufferRef.current += delta;
          if (mountedRef.current) setStreamingText(streamBufferRef.current);
        },
        onDone: (reason) => {
          void persistAssistant(
            streamBufferRef.current,
            reason === "cancelled" ? "interrupted" : "complete",
            reason === "length",
          );
        },
        onError: (err) => {
          if (!current()) return;
          // Persist whatever partial content arrived, then surface the error.
          void persistAssistant(streamBufferRef.current, "interrupted");
          if (mountedRef.current && err.code !== "GenerationCancelled") {
            setError(err);
          }
        },
      });
    } catch (e) {
      if (!current()) return;
      sendRef.current = null;
      setPreparing(false);
      if (!persistedUser) setDraft(content);
      setError(toAppError(e));
      setStreamingText(null);
      setGeneratingId(null);
      // The engine may have gone away; show its real state right now.
      void refreshRuntime();
    }
  };

  const unloadRuntime = () => {
    // Free the in-flight stream first so the cancelled path persists any
    // partial answer before the engine disappears.
    streamRef.current?.cancel();
  };

  const readyModels = models.filter((m) => m.status === "ok");

  return (
    <div className="flex h-full">
      {/* Conversation list */}
      <aside className="flex w-56 shrink-0 flex-col border-r border-brand-border bg-brand-card/30 xl:w-64">
        <div className="flex items-center justify-between px-4 py-3">
          <h2 className="text-sm font-medium text-brand-textMuted">Conversations</h2>
          <button
            onClick={() => void newConversation()}
            disabled={runtime.state !== "ready" || !registryReady || loadedModelUnavailable || startingModel}
            className="rounded-lg p-1.5 text-brand-textMuted hover:bg-brand-hover hover:text-zinc-100 disabled:opacity-30 disabled:hover:bg-transparent disabled:hover:text-brand-textMuted transition-all"
            title={runtime.state === "ready" ? "New conversation" : "Please select and start a model first"}
            aria-label={runtime.state === "ready" ? "New conversation" : "New conversation disabled (select and start a model first)"}
          >
            <Plus size={16} />
          </button>
        </div>
        <div className="flex-1 overflow-y-auto px-2 pb-2">
          {conversations.length === 0 && (
            <p className="px-3 py-6 text-center text-xs text-zinc-600">
              No conversations yet. Your chats stay on this computer.
            </p>
          )}
          {conversations.map((c) => (
            <div
              key={c.id}
              tabIndex={0}
              aria-current={c.id === activeId ? "true" : undefined}
              onKeyDown={(e) => {
                if (e.key === "Escape" && pendingDelete?.id === c.id) {
                  e.preventDefault();
                  e.stopPropagation();
                  cancelPendingDelete();
                  e.currentTarget.focus();
                  return;
                }
                if (e.target !== e.currentTarget) return;
                if (e.key === "F2" && !generating) {
                  startRename(c, e);
                } else if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  selectThread(c.id);
                }
              }}
              className={`group flex items-center gap-2 rounded-lg px-3 py-2 text-sm cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-accent-primary/50 focus-visible:ring-offset-1 focus-visible:ring-offset-brand-deep ${
                c.id === activeId
                  ? "bg-brand-hover text-zinc-100 font-medium"
                  : "text-brand-textMuted hover:bg-brand-hover/60"
              }`}
              onClick={() => selectThread(c.id)}
            >
              {editingId === c.id ? (
                <input
                  type="text"
                  aria-label="Conversation title"
                  value={editTitle}
                  onChange={(e) => setEditTitle(e.target.value)}
                  onBlur={() => {
                    if (!discardRename.current) void saveRename(c.id);
                  }}
                  onKeyDown={(e) => {
                    e.stopPropagation();
                    if (e.nativeEvent.isComposing) return;
                    if (e.key === "Enter") {
                      e.preventDefault();
                      // Moving focus commits through onBlur exactly once.
                      e.currentTarget.parentElement?.focus();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      discardRename.current = true;
                      cancelRename();
                      e.currentTarget.parentElement?.focus();
                    }
                  }}
                  className="min-w-0 flex-1 rounded border border-accent-primary/60 bg-brand-card px-1 py-0.5 text-sm text-zinc-100 outline-none focus-visible:ring-1 focus-visible:ring-accent-primary/50"
                  autoFocus
                  onFocus={(e) => e.target.select()}
                  onClick={(e) => e.stopPropagation()}
                />
              ) : pendingDelete?.id === c.id ? (
                <div
                  className="flex min-w-0 flex-1 flex-col items-stretch gap-1"
                  onClick={(e) => e.stopPropagation()}
                >
                  <span className="truncate text-sm">{c.title}</span>
                  {pendingDelete.stoppedGeneration && (
                    <span className="text-[10px] text-brand-textMuted">
                      Generation stopped.
                    </span>
                  )}
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={() => void confirmDelete(c.id)}
                      className="rounded bg-accent-danger px-1.5 py-0.5 text-[10px] font-medium text-white hover:bg-accent-danger/90"
                    >
                      Click again to delete
                    </button>
                    <button
                      type="button"
                      autoFocus
                      onClick={(e) => {
                        cancelPendingDelete();
                        e.currentTarget.closest<HTMLElement>("[tabindex]")?.focus();
                      }}
                      className="rounded px-1.5 py-0.5 text-[10px] text-brand-textMuted hover:text-zinc-100"
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              ) : (
                <>
                  {c.id === generatingId && (
                    <span
                      className="h-1.5 w-1.5 shrink-0 rounded-full bg-accent-primary"
                      title="Generating a response"
                      aria-label="Generating a response"
                    />
                  )}
                  <span
                    className="flex-1 truncate"
                    onDoubleClick={(e) => startRename(c, e)}
                  >
                    {c.title}
                  </span>
                  <span className="text-[10px] text-zinc-600 group-hover:hidden group-focus-within:hidden">
                    {formatWhen(c.updated_at)}
                  </span>
                  <div className="hidden shrink-0 items-center gap-1 group-hover:flex group-focus-within:flex">
                    <button
                      onClick={(e) => startRename(c, e)}
                      disabled={generating}
                      className="rounded p-0.5 text-zinc-500 hover:text-zinc-200 disabled:opacity-30"
                      title="Rename conversation"
                      aria-label="Rename conversation"
                    >
                      <Pencil size={12} />
                    </button>
                    <button
                      onClick={(e) => {
                        e.stopPropagation();
                        requestDelete(c.id);
                      }}
                      className="rounded p-0.5 text-zinc-500 hover:text-accent-danger"
                      title="Delete conversation"
                      aria-label="Delete conversation"
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                </>
              )}
            </div>
          ))}
        </div>
      </aside>

      {/* Thread */}
      <section className="flex min-w-0 flex-1 flex-col">
        <header className="flex flex-wrap items-center justify-between gap-3 border-b border-brand-border px-5 py-3">
          <div className="flex min-w-0 flex-1 basis-28 items-center gap-3">
            <h1 className="truncate text-sm font-medium">
              {activeConvo?.title ?? "Chat"}
            </h1>
          </div>
          <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
            <select
              value={dropdownModelId ?? ""}
              onChange={(e) => e.target.value && void selectModel(e.target.value)}
              disabled={!registryReady || runtime.state === "starting" || generating || startingModel}
              aria-label="Model"
              className="min-w-0 max-w-40 rounded-lg border border-brand-border bg-brand-card px-3 py-1.5 text-xs text-zinc-100 outline-none focus:border-accent-primary/50 focus-visible:ring-1 focus-visible:ring-accent-primary/50 xl:max-w-56"
            >
              <option value="" disabled>
                {startingModel ? "Starting model..." : pending ? "Checking models..." : failure ? "Models unavailable" :
                  readyModels.length ? "Choose a model" : models.length ? "No usable models" : "No models added"}
              </option>
              {conversationModelUnregistered && conversationModelId && (
                <option value={conversationModelId} disabled>
                  Model no longer available
                </option>
              )}
              {conversationModel &&
                conversationModel.status !== "ok" &&
                !readyModels.some((m) => m.id === conversationModel.id) && (
                  <option value={conversationModel.id} disabled>
                    {conversationModel.name} (unavailable)
                  </option>
                )}
              {readyModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.name}
                </option>
              ))}
            </select>
            <StatusPill status={runtime} />
            <UnloadRuntimeButton
              runtime={runtime}
              refreshRuntime={refreshRuntime}
              onBeforeStop={unloadRuntime}
              onError={setError}
              compact
            />
          </div>
        </header>

        {failure && (
          <div className="px-5 pt-3">
            <ErrorBanner error={failure} />
            <button className="mt-2 text-sm underline" onClick={() => void loadModels()}>
              Retry loading models
            </button>
          </div>
        )}
        {loadedModelUnavailable && !conversationModelUnregistered && (
          <div className="mx-5 mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-accent-danger/30 bg-accent-danger/10 px-4 py-3 text-sm">
            <p className="text-brand-textMuted">
              The loaded model is no longer available in Omnira, so chat is
              paused. Choose another model, or unload the engine.
            </p>
            <button
              onClick={onGoToModels}
              className="shrink-0 rounded-lg border border-brand-border px-3 py-1.5 text-xs font-medium hover:bg-brand-hover"
            >
              Go to Models
            </button>
          </div>
        )}

        {conversationModelUnregistered && (
          <div className="mx-5 mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-accent-danger/30 bg-accent-danger/10 px-4 py-3 text-sm">
            <p className="text-brand-textMuted">
              This conversation used a model that&apos;s no longer available in
              Omnira. Re-add the model on the Models screen, or delete this
              conversation and start a new one.
            </p>
            <button
              onClick={onGoToModels}
              className="shrink-0 rounded-lg border border-brand-border px-3 py-1.5 text-xs font-medium hover:bg-brand-hover"
            >
              Go to Models
            </button>
          </div>
        )}

        {conversationModelFileMissing && (
          <div className="mx-5 mt-3 rounded-lg border border-accent-danger/30 bg-accent-danger/10 px-4 py-3 text-sm">
            <p className="text-brand-textMuted">
              This conversation&apos;s model file is missing:{" "}
              <span className="font-medium text-zinc-100">
                {conversationModel?.name ?? "Unknown model"}
              </span>
              . Restore the file on disk or remove the entry from Models.
            </p>
          </div>
        )}

        {conversationModelInvalid && (
          <div className="mx-5 mt-3 rounded-lg border border-accent-danger/30 bg-accent-danger/10 px-4 py-3 text-sm">
            <p className="text-brand-textMuted">
              This conversation&apos;s model file is invalid or corrupt. Choose
              a different model or re-add a valid .gguf file on the Models
              screen.
            </p>
          </div>
        )}

        {needsRuntimeReload && (
          <div className="mx-5 mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-accent-warning/30 bg-accent-warning/10 px-4 py-3 text-sm">
            <p className="text-brand-textMuted">
              This conversation uses{" "}
              <span className="font-medium text-zinc-100">
                {conversationModel?.name ?? "another model"}
              </span>
              {runtimeModel && runtime.state === "ready" ? (
                <>
                  , but the chat engine is running{" "}
                  <span className="font-medium text-zinc-100">{runtimeModel.name}</span>.
                </>
              ) : (
                <> — load it to continue chatting.</>
              )}
            </p>
            <button
              onClick={() => void loadConversationModel()}
              disabled={
                runtime.state === "starting" ||
                startingModel ||
                conversationModel?.status !== "ok"
              }
              className="max-w-full truncate rounded-lg bg-accent-primary px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-primary/90 disabled:opacity-40"
            >
              Load {conversationModel?.name ?? "model"}
            </button>
          </div>
        )}

        {engineError && !showErrorEmpty && (
          <div className="px-5 pt-3">
            <ErrorBanner
              error={engineError}
              onDismiss={runtime.state === "error" ? undefined : () => setError(null)}
            />
          </div>
        )}

        {runtime.state === "ready" && runtime.variant === "cpu" && runtime.fallback_reason && !dismissedFallback && (
          <div className="px-5 pt-3">
            <div className="flex items-center justify-between rounded-xl border border-accent-warning/30 bg-accent-warning/5 px-4 py-3 text-sm text-zinc-200">
              <div className="flex flex-wrap items-center gap-2">
                <span>
                  Running on CPU. Responses may take longer on this computer.
                </span>
                <button
                  onClick={onGoToDiagnostics}
                  className="ml-1 text-xs font-semibold text-accent-primary hover:underline"
                >
                  View details
                </button>
              </div>
              <button
                onClick={() => setDismissedFallback(true)}
                className="ml-4 text-xs text-brand-textMuted hover:text-zinc-100"
                title="Dismiss performance notice"
                aria-label="Dismiss performance notice"
              >
                Dismiss
              </button>
            </div>
          </div>
        )}

        <div
          ref={scrollRef}
          role="region"
          aria-label="Conversation messages"
          onScroll={() => {
            const el = scrollRef.current;
            if (!visible || !el) return;
            stickToBottomRef.current =
              el.scrollHeight - el.scrollTop - el.clientHeight < 64;
          }}
          className="min-h-0 flex-1 overflow-y-auto px-5 py-4 [overflow-wrap:anywhere]"
        >
          {/* Empty states are first-class (docs/design-principles.md) */}
          {reading || readFailed ? (
            <p role="status" className="text-center text-sm text-brand-textMuted">
              {readFailed ? "Select this conversation again to retry." : "Loading conversation..."}
            </p>
          ) : runtime.state === "stopped" && messages.length === 0 && !viewingStream ? (
            <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
              <div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-brand-card text-accent-primary">
                <Boxes size={26} />
              </div>
              <h2 className="text-lg font-medium">Omnira needs a local GGUF model before chat can begin</h2>
              <p className="max-w-sm text-sm text-brand-textMuted">
                All inference runs completely offline and privately on your computer.
              </p>
              <button
                onClick={onGoToModels}
                className="mt-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
              >
                Choose a model
              </button>
            </div>
          ) : runtime.state === "starting" && messages.length === 0 && !viewingStream ? (
            <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
              <div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-brand-card text-accent-warning animate-pulse motion-reduce:animate-none">
                <Boxes size={26} />
              </div>
              <h2 className="text-lg font-medium">Starting local model...</h2>
              <p className="max-w-sm text-sm text-brand-textMuted">
                This can take up to a minute depending on your computer's performance and the model's size.
              </p>
            </div>
          ) : showErrorEmpty ? (
            <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
              <div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-brand-card text-accent-danger">
                <AlertTriangle size={26} />
              </div>
              <h2 className="text-lg font-medium">
                {engineError?.message ?? "Omnira's engine is not responding."}
              </h2>
              <p className="max-w-sm text-sm text-brand-textMuted">
                {engineError?.suggested_action ?? "Restart Omnira."}
              </p>
              <button
                onClick={onGoToDiagnostics}
                className="mt-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
              >
                Advanced Diagnostics
              </button>
            </div>
          ) : messages.length === 0 && !viewingStream ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-center">
              <h2 className="text-lg font-medium">Ready when you are</h2>
              <p className="max-w-sm text-sm text-brand-textMuted">
                Type a message below. Responses are generated locally on this
                computer.
              </p>
            </div>
          ) : (
            <div className="mx-auto flex max-w-3xl flex-col gap-4">
              {truncatedForId === activeId && (
                <p className="text-center text-[11px] text-zinc-600">
                  Earlier messages are not included -- this conversation is
                  longer than the model can read at once.
                </p>
              )}
              {messages.map((m) => (
                <MessageBubble
                  key={m.id}
                  message={m}
                  lengthLimited={lengthLimitedIds.includes(m.id)}
                />
              ))}
              {viewingStream && streamingText !== null && (
                <div className="max-w-[85%] select-text self-start rounded-2xl rounded-bl-sm bg-brand-card px-4 py-3">
                  {streamingText === "" ? (
                    <span className="text-sm text-brand-textMuted animate-pulse motion-reduce:animate-none">
                      Thinking...
                    </span>
                  ) : (
                    <Markdown text={streamingText} />
                  )}
                </div>
              )}
            </div>
          )}
        </div>

        {/* Composer */}
        <footer className="border-t border-brand-border px-5 py-4">
          <div className="mx-auto flex max-w-3xl items-end gap-2">
            <div aria-live="polite" aria-atomic="true" className="sr-only">
              {generating
                ? streamingText
                  ? "Generating a response"
                  : "Thinking..."
                : ""}
            </div>
            <textarea
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  void send();
                }
              }}
              aria-label="Message"
              rows={Math.min(6, Math.max(1, draft.split("\n").length))}
              placeholder={
                conversationModelUnregistered
                  ? "This conversation's model is no longer available..."
                  : conversationModelFileMissing
                    ? "Restore the model file to continue..."
                    : needsRuntimeReload
                      ? "Load this conversation's model to continue..."
                      : loadedModelUnavailable
                        ? "The loaded model was removed. Choose another model..."
                      : runtime.state === "error"
                        ? (engineError?.message ?? "Omnira's engine is not responding.")
                        : runtime.state === "ready"
                          ? "Message your local model..."
                          : runtime.state === "starting"
                            ? "Starting model..."
                            : "Choose a model to start"
              }
              disabled={!canSend || generating}
              className="min-w-0 flex-1 resize-none rounded-xl border border-brand-border bg-brand-card px-4 py-3 text-sm outline-none placeholder:text-zinc-600 focus:border-accent-primary/50 focus-visible:ring-1 focus-visible:ring-accent-primary/50 disabled:opacity-60"
            />
            {generating ? (
              <button
                onClick={stopGeneration}
                className="flex h-11 items-center gap-2 rounded-xl bg-accent-danger px-4 font-medium text-white hover:bg-accent-danger/90 transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-accent-primary/50"
                title="Stop generating"
                aria-label="Stop generating"
              >
                <Square size={14} fill="currentColor" />
                <span className="text-sm">Stop</span>
              </button>
            ) : (
              <button
                onClick={() => void send()}
                disabled={!canSend || !draft.trim()}
                className="flex h-11 w-11 items-center justify-center rounded-xl bg-accent-primary text-white hover:bg-accent-primary/90 disabled:opacity-40 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-accent-primary/50"
                title="Send message"
                aria-label="Send message"
              >
                <Send size={16} />
              </button>
            )}
          </div>
        </footer>
      </section>
    </div>
  );
}

function MessageBubble({
  message,
  lengthLimited = false,
}: {
  message: Message;
  lengthLimited?: boolean;
}) {
  if (message.role === "user") {
    return (
      <div className="max-w-[85%] select-text self-end whitespace-pre-wrap rounded-2xl rounded-br-sm bg-accent-primary/20 px-4 py-3 text-sm">
        {message.content}
      </div>
    );
  }
  return (
    <div className="max-w-[85%] select-text self-start rounded-2xl rounded-bl-sm bg-brand-card px-4 py-3">
      <Markdown text={message.content} />
      {message.status === "interrupted" && (
        <p className="mt-1 text-[11px] italic text-zinc-600">
          Generation stopped -- partial response kept.
        </p>
      )}
      {lengthLimited && message.status === "complete" && (
        <p className="mt-1 text-[11px] italic text-zinc-600">
          Response reached the length limit.
        </p>
      )}
    </div>
  );
}
