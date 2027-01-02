import { ipc } from "./ipc";

// Settings may unmount while the IPC command is pending. Notify the mounted
// Chat view only once the core has actually removed the rows.
const listeners = new Set<() => void>();

export function onConversationsCleared(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export async function clearConversationHistory() {
  await ipc.clearConversations();
  listeners.forEach((listener) => listener());
}
