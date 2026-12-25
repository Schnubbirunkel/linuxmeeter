import type { BusId } from "../types";
import { ipc } from "../ipc";
import { themeOf, type ThemeId } from "../themes";
import { setVu } from "./meters";

/** Last theme, so the window opens in it instead of flashing the standard one. */
const CACHE = "lm-theme";
function cached(): string | null {
  try {
    return localStorage.getItem(CACHE);
  } catch {
    return null;
  }
}

/** Transient UI state that isn't mixer state (open panels, etc.). */

class UiStore {
  /** Strip id whose EQ panel is open, or null. */
  eqStrip = $state<number | null>(null);
  /** A bus whose output EQ panel is open, or null. */
  eqBus = $state<BusId | null>(null);
  /** Strip id whose Dynamics (gate/comp) panel is open, or null. */
  dynStrip = $state<number | null>(null);
  /** Settings panel (notifications, global shortcuts). */
  settingsOpen = $state(false);
  /** Show the channel selectors / Mono/Stereo/Error badges in strip headers. */
  channelSelectors = $state(true);
  /** Look of the window. Set it through `applyTheme` / `pickTheme`. */
  theme = $state<ThemeId>("standard");

  constructor() {
    this.applyTheme(cached());
  }

  applyTheme(id: string | null): void {
    const theme = themeOf(id);
    // Before the components that read colours from it are rebuilt.
    document.documentElement.dataset.theme = theme.id;
    setVu(theme.display === "vu");
    this.theme = theme.id;
    try {
      localStorage.setItem(CACHE, theme.id);
    } catch {
      // Only costs a flash of the standard theme at the next start.
    }
  }

  async loadTheme(): Promise<void> {
    this.applyTheme(await ipc.getTheme());
  }

  pickTheme(id: ThemeId): void {
    this.applyTheme(id);
    void ipc.setTheme(id);
  }
}

export const ui = new UiStore();
