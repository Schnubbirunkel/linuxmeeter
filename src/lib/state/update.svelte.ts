import { ipc, type UpdateInfo } from "../ipc";

/** The update the background check found, and the one install both the banner and the settings start. */
class UpdateStore {
  /** Shown as a banner; null when up to date or put off. */
  offer = $state<UpdateInfo | null>(null);
  installing = $state(false);
  progress = $state("");
  /** Why the last install failed. */
  error = $state<string | null>(null);

  /** Subscribe; returns unsubscribe. */
  init(): () => void {
    const offs = [ipc.onUpdateOffer((o) => (this.offer = o)), ipc.onUpdateProgress((t) => (this.progress = t))];
    void ipc.getUpdateOffer().then((o) => (this.offer = o));
    return () => offs.forEach((off) => off());
  }

  async install(info: UpdateInfo): Promise<void> {
    if (!info.asset || this.installing) return;
    this.installing = true;
    this.error = null;
    this.progress = "Starting…";
    try {
      await ipc.installUpdate(info.platform, info.asset);
      // On success the app restarts before this returns.
    } catch (e) {
      this.error = String(e);
      this.installing = false;
      this.progress = "";
    }
  }

  dismiss(): void {
    this.offer = null;
    this.error = null;
    void ipc.dismissUpdate();
  }
}

export const update = new UpdateStore();
