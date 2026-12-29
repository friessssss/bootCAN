import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type { UpdateInfo, UpdateProgress, UpdateState } from "../types/can";
import { addNotice, errorText, removeNotices, useCanStore, type CanState, type Notice } from "./canStore";
import { openInBrowser, useSetupStore } from "./setupStore";

export type UpdateStep =
  | { step: "idle" }
  /** `thenInstall` is false once the user has chosen Later. */
  | { step: "downloading"; progress: UpdateProgress | null; thenInstall: boolean }
  | { step: "installing" }
  /** `netsLost`: nets were disconnected for an install that then failed. */
  | { step: "failed"; during: "download" | "install"; error: string; netsLost: boolean };

export interface UpdateView {
  button: string;
  disabled: boolean;
  warnings: string[];
}

/**
 * What the update dialog offers. `state` is null until it has been read; its
 * nets are shown the way they are given. `unsaved` is whether the restart could
 * lose something that belongs in a project.
 */
export function updateView(
  state: UpdateState | null,
  update: UpdateInfo | null,
  progress: UpdateStep,
  unsaved = false
): UpdateView {
  const warnings: string[] = [];
  if (state?.moveToApplications) {
    warnings.push("Move bootCAN to your Applications folder first.");
  }
  if (state?.recording) warnings.push("Stop the recording before updating.");
  const nets = state?.connectedNets ?? [];
  if (nets.length > 0) warnings.push(`This disconnects: ${nets.join(", ")}.`);
  if (unsaved) warnings.push("Save your project first. Unsaved changes will be lost.");
  if (state && state.traceFrames > 0) {
    warnings.push("The recorded trace will be lost. Export it first if you need it.");
  }

  if (progress.step === "downloading" || progress.step === "installing") {
    const button = progress.step === "downloading" ? "Downloading…" : "Installing…";
    return { button, disabled: true, warnings };
  }
  return {
    button: nets.length > 0 ? "Disconnect and update" : "Update and restart",
    disabled: !update || !state || state.recording || state.moveToApplications,
    warnings,
  };
}

/** bootCAN doesn't know what has been saved, so anything there may not be. */
export const mayLoseWork = (s: Pick<CanState, "nets" | "transmitRows">) =>
  s.nets.length > 0 || s.transmitRows.length > 0;

/** Why the state couldn't be read, unless the dialog already says it or is past it. */
export function shownStateError(stateError: string | null, step: UpdateStep): string | null {
  if (step.step === "installing") return null;
  return step.step === "failed" && step.error === stateError ? null : stateError;
}

/** What the dialog says about a failure, a paragraph each. */
export function failureLines(
  { during, error, netsLost }: Extract<UpdateStep, { step: "failed" }>,
  version: string
): string[] {
  const lines =
    during === "install"
      ? [
          `The update couldn't be installed, so you still have version ${version}.`,
          `Reason: ${error}`,
        ]
      : [error, `You still have version ${version}.`];
  if (netsLost) lines.push("Your nets were disconnected. Connect them again yourself.");
  return lines;
}

/** Whether updating would now end more than the user has agreed to. */
function endsMore(now: UpdateState, agreed: UpdateState): boolean {
  return (
    now.connectedNets.some((id) => !agreed.connectedNets.includes(id)) ||
    (now.traceFrames > 0 && agreed.traceFrames === 0)
  );
}

interface UpdateStore {
  /** The newer version, if one was found. */
  update: UpdateInfo | null;
  launchChecked: boolean;
  /** A check the user asked for is running. */
  checking: boolean;
  /** Whether the dialog is shown. */
  open: boolean;
  /** Null until it has been read for this dialog. */
  state: UpdateState | null;
  /** Why the state couldn't be read. */
  stateError: string | null;
  step: UpdateStep;
  /** Why the release page couldn't be opened. */
  linkError: string | null;

  /**
   * Waits until setup is finished, then looks for a newer version and says if
   * the last update didn't finish. A failed check says nothing. Never rejects.
   */
  checkOnLaunch: () => Promise<void>;
  /** The user asked. Always shows a result. */
  checkNow: () => Promise<void>;
  openDialog: () => void;
  /** Does nothing while installing. A download goes on, but won't be installed. */
  closeDialog: () => void;
  /** Keeps `state` up to date until the returned function is called. */
  watch: () => () => void;
  /** Downloads and installs. A good install ends the app. */
  install: () => Promise<void>;
  openReleasePage: () => Promise<void>;
}

const READ_INTERVAL_MS = 2_000;

/** Numbers of the last read that was started and of the oldest that still counts. */
let startedRead = 0;
let oldestRead = 0;

async function readState(): Promise<UpdateState> {
  const number = ++startedRead;
  const show = (answer: Pick<UpdateStore, "state" | "stateError">) => {
    if (number < oldestRead) return;
    oldestRead = number;
    useUpdateStore.setState(answer);
  };
  try {
    const state = await invoke<UpdateState>("get_update_state");
    show({ state, stateError: null });
    return state;
  } catch (error) {
    show({ state: null, stateError: errorText(error) });
    throw error;
  }
}

async function check(): Promise<UpdateInfo | null> {
  const update = await invoke<UpdateInfo | null>("check_for_update");
  useUpdateStore.setState(update ? { update } : { update, open: false });
  return update;
}

function setupFinished(): Promise<void> {
  return new Promise((resolve) => {
    if (useSetupStore.getState().screen === "main") return resolve();
    const unsubscribe = useSetupStore.subscribe(({ screen }) => {
      if (screen !== "main") return;
      unsubscribe();
      resolve();
    });
  });
}

/** The backend says this only once, so it must not replace another notice. */
async function reportUnfinishedUpdate() {
  try {
    const text = await invoke<string | null>("take_update_notice");
    if (text) addNotice({ kind: "error", text, appWide: true });
  } catch (error) {
    console.error("Failed to ask about the last update:", error);
  }
}

/** What the last check that was asked for said. */
let checkNotice: Notice | null = null;

export const useUpdateStore = create<UpdateStore>((set, get) => ({
  update: null,
  launchChecked: false,
  checking: false,
  open: false,
  state: null,
  stateError: null,
  step: { step: "idle" },
  linkError: null,

  checkOnLaunch: async () => {
    // React StrictMode calls effects twice
    if (get().launchChecked) return;
    set({ launchChecked: true });
    await setupFinished();
    await Promise.all([
      reportUnfinishedUpdate(),
      check().catch(() => {
        // Offline, for example. Asking for a check says why.
      }),
    ]);
  },

  checkNow: async () => {
    if (get().checking) return;
    const { setNotice } = useCanStore.getState();
    removeNotices((part) => part === checkNotice);
    checkNotice = null;
    set({ checking: true });
    try {
      if (!(await check())) {
        checkNotice = { kind: "info", text: "bootCAN is up to date." };
      } else if (useSetupStore.getState().screen === "main") {
        get().openDialog();
      }
    } catch (error) {
      checkNotice = { kind: "error", text: errorText(error) };
    } finally {
      set({ checking: false });
    }
    if (checkNotice) setNotice(checkNotice);
  },

  openDialog: () => {
    if (get().open) return;
    // Nothing read before now counts.
    oldestRead = startedRead + 1;
    set({ open: true, state: null, stateError: null, linkError: null });
  },

  closeDialog: () => {
    const { step } = get();
    if (step.step === "installing") return;
    set({ open: false });
    if (step.step === "downloading") set({ step: { ...step, thenInstall: false } });
    if (step.step === "failed") set({ step: { step: "idle" } });
  },

  watch: () => {
    let reading = false;
    const update = async () => {
      if (reading || get().step.step === "installing") return;
      reading = true;
      try {
        await readState();
      } catch {
        // Shown as `stateError`
      } finally {
        reading = false;
      }
    };
    void update();
    const timer = setInterval(update, READ_INTERVAL_MS);
    return () => clearInterval(timer);
  },

  install: async () => {
    const { state: agreed, update, step } = get();
    if (!agreed || updateView(agreed, update, step).disabled) return;
    set({ step: { step: "downloading", progress: null, thenInstall: true }, linkError: null });

    let unlisten: UnlistenFn | undefined;
    let connected: string[];
    try {
      unlisten = await listen<UpdateProgress>("update-progress", ({ payload }) =>
        set((s) =>
          s.step.step === "downloading" ? { step: { ...s.step, progress: payload } } : s
        )
      );
      await invoke("download_update");

      const now = await readState();
      const { step: current } = get();
      const stillWanted = current.step === "downloading" && current.thenInstall;
      if (!stillWanted || endsMore(now, agreed)) {
        // The dialog shows what is true now, and the button can be clicked again.
        set({ step: { step: "idle" } });
        return;
      }
      connected = now.connectedNets;
    } catch (error) {
      set({ step: { step: "failed", during: "download", error: errorText(error), netsLost: false } });
      return;
    } finally {
      unlisten?.();
    }

    set({ step: { step: "installing" } });
    try {
      // Only answers if it failed. `went-offline` disconnects the nets shown.
      await invoke("install_update");
    } catch (error) {
      // The button depends on it. If it can't be read, the dialog says why.
      await readState().catch(() => {});
      const netsLost = useCanStore
        .getState()
        .nets.some((n) => connected.includes(n.id) && n.connectionStatus === "disconnected");
      set({ step: { step: "failed", during: "install", error: errorText(error), netsLost } });
    }
  },

  openReleasePage: async () => set({ linkError: await openInBrowser("releases") }),
}));
