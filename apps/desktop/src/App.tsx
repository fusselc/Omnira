import { useCallback, useEffect, useState } from "react";
import { Sidebar } from "./components/Sidebar";
import { FirstRun } from "./components/FirstRun";
import { Chat } from "./pages/Chat";
import { Create } from "./pages/Create";
import { Models } from "./pages/Models";
import { Settings } from "./pages/Settings";
import { Diagnostics } from "./pages/Diagnostics";
import type { RuntimeStatus, Settings as SettingsType } from "./lib/ipc";
import { isScreenMounted, type Screen } from "./lib/screens";
import { applyTheme } from "./lib/theme";
import { useRuntimeStatus } from "./lib/modelSession";

import { Startup, useStartup } from "./components/Startup";

const stoppedStatus: RuntimeStatus = {
  state: "stopped",
  engine_label: null,
  variant: null,
  cuda_available: false,
  accelerator_label: null,
  fallback_reason: null,
  model_id: null,
  port: null,
  context_size: null,
  last_error: null,
};

export default function App() {
  const { ipc, error } = useStartup();
  const [screen, setScreen] = useState<Screen>("chat");
  const [visited, setVisited] = useState<ReadonlySet<Screen>>(() => new Set());
  const [settings, setSettings] = useState<SettingsType | null>(null);
  const { runtime, refreshRuntime } = useRuntimeStatus(stoppedStatus);

  const goTo = useCallback((next: Screen) => {
    setVisited((seen) => (seen.has(next) ? seen : new Set(seen).add(next)));
    setScreen(next);
  }, []);

  useEffect(() => {
    void ipc.getSettings().then(setSettings);
    void refreshRuntime();
    const t = setInterval(() => void refreshRuntime(), 4000);
    return () => clearInterval(t);
  }, [refreshRuntime]);

  const finishOnboarding = useCallback(() => {
    setSettings((saved) => saved && { ...saved, onboarding_complete: true });
  }, []);

  // Settings is the single owner of the theme value; every screen that saves
  // settings reports back through setSettings so this applies immediately.
  useEffect(() => {
    applyTheme(document.documentElement, settings?.theme);
  }, [settings?.theme]);

  if (!settings) {
    return <Startup error={error} retry={() => void ipc.getSettings().then(setSettings)} />;
  }

  if (!settings.onboarding_complete) {
    return (
      <FirstRun
        settings={settings}
        onComplete={finishOnboarding}
      />
    );
  }

  const chatVisible = screen === "chat";
  const createVisible = screen === "create";

  return (
    <div className="flex h-full">
      <Sidebar active={screen} onSelect={goTo} />
      <main className="min-w-0 flex-1">
        {/* Keep Chat mounted so an in-flight generation survives screen changes. */}
        {isScreenMounted("chat", screen, visited) && (
          <div
            className={chatVisible ? "h-full" : "hidden"}
            aria-hidden={!chatVisible}
          >
            <Chat
              visible={chatVisible}
              runtime={runtime}
              refreshRuntime={refreshRuntime}
              onGoToModels={() => goTo("models")}
              onGoToDiagnostics={() => goTo("diagnostics")}
            />
          </div>
        )}
        {/* Create keeps its job progress and Cancel once it has been opened. */}
        {isScreenMounted("create", screen, visited) && (
          <div
            className={createVisible ? "h-full" : "hidden"}
            aria-hidden={!createVisible}
          >
            <Create visible={createVisible} />
          </div>
        )}
        {isScreenMounted("models", screen, visited) && (
          <Models runtime={runtime} refreshRuntime={refreshRuntime} />
        )}
        {isScreenMounted("settings", screen, visited) && (
          <Settings settings={settings} onSettingsSaved={setSettings} />
        )}
        {isScreenMounted("diagnostics", screen, visited) && <Diagnostics />}
      </main>
    </div>
  );
}
