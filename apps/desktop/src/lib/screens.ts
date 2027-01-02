/** The active screens (AGENTS.md: Chat, Create, Models, Settings, Advanced Diagnostics). */
export type Screen = "chat" | "create" | "models" | "settings" | "diagnostics";

/**
 * Screens that stay mounted (hidden, not unmounted) while another screen is
 * shown. Chat owns the in-flight generation stream; unmounting it would abort
 * the response the moment the user peeks at Models or Settings.
 */
export const PERSISTENT_SCREENS: readonly Screen[] = ["chat"];

/**
 * Screens that mount on their first visit and stay mounted afterwards. Create
 * owns the image job's event listener and Cancel handle, so it must survive
 * navigation, but mounting it at launch would probe the image runtime and
 * load the whole gallery for users who only chat.
 */
export const KEEP_AFTER_VISIT: readonly Screen[] = ["create"];

export function isScreenMounted(
  screen: Screen,
  active: Screen,
  visited: ReadonlySet<Screen>,
): boolean {
  return (
    screen === active ||
    PERSISTENT_SCREENS.includes(screen) ||
    (KEEP_AFTER_VISIT.includes(screen) && visited.has(screen))
  );
}
