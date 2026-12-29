import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-shell";
import type { DriverInstall, InstallProgress, SetupStatus } from "../types/can";
import { isDialogOpen } from "../keyboard";
import { errorText, removeNotices, useCanStore, type Notice } from "./canStore";

/**
 * The only addresses the app may open. `plugins.shell.open` in tauri.conf.json
 * must allow each of them.
 */
export const LINKS = {
  macLicense: "https://github.com/mac-can/PCBUSB-Library/blob/main/LICENSE",
  peakLicense: "https://www.peak-system.com/support/eula/",
  peakDrivers: "https://www.peak-system.com/support/downloads/drivers/",
  releases: "https://github.com/friessssss/bootCAN/releases/latest",
};

/** Opens the address in the browser. Returns what to say if that fails. */
export async function openInBrowser(link: keyof typeof LINKS): Promise<string | null> {
  try {
    await open(LINKS[link]);
    return null;
  } catch (error) {
    console.error("Failed to open a link:", error);
    return `Couldn't open your browser. The address is ${LINKS[link]}`;
  }
}

export type InstallState =
  | { step: "idle" }
  | { step: "running"; progress: InstallProgress | null; cancelling: boolean }
  | { step: "ended"; outcome: DriverInstall }
  | { step: "failed"; error: string };

/** What a row says. The title alone tells the state; the tone only adds a symbol. */
export interface RowView {
  tone: "ok" | "attention" | "busy" | "none";
  title: string;
  /** What went wrong with the last try. */
  problem: string | null;
  lines: string[];
  /** The technical reason. */
  detail: string | null;
}

export interface DriverAction {
  action: "install" | "website";
  label: string;
}

export interface SetupView {
  driver: RowView;
  adapter: RowView;
  /** The button to highlight. "restart" is up to the user, so then it is none. */
  primary: "install" | "website" | "createNet" | "start" | "continue" | "restart";
  notes: string[];
  driverActions: DriverAction[];
  /** Set while the driver is being installed. */
  progress: { text: string | null; percent: number | null; canCancel: boolean } | null;
  /** Show what a company's IT department needs. */
  itHelp: boolean;
  /** Label of the button that leaves the screen. */
  leaveLabel: string;
}

const PEAK_WEBSITE: DriverAction = { action: "website", label: "Open PEAK's website" };
/** How long a new adapter may take until the driver lists it. */
const ADAPTER_PATIENCE_MS = 15_000;

/**
 * Whether the driver works, null if nobody can tell. This is the only place
 * that decides it. On a PC that bootCAN can't install the driver on, one from
 * elsewhere can still work, which shows once it lists an adapter.
 */
export function driverWorks({ driver, adapter }: SetupStatus): boolean | null {
  switch (driver.state) {
    case "ready":
    case "updateRecommended":
      return true;
    case "unsupported":
      if (adapter.state === "none") return null;
      return adapter.state === "ready" || adapter.state === "inUse";
    default:
      return false;
  }
}

/**
 * What the setup screen shows. `adapterSeenForMs` is how long the adapter has
 * been plugged in without the working driver listing it.
 */
export function setupView(
  status: SetupStatus,
  install: InstallState,
  adapterSeenForMs: number,
  hasNets = false
): SetupView {
  const { platform, adapter } = status;
  const running = install.step === "running";
  const outcome = install.step === "ended" ? install.outcome : null;
  // The status may not have caught up with the installer yet.
  const state = outcome?.result === "restartRequired" ? "restartRequired" : status.driver.state;
  const works = state !== "restartRequired" && driverWorks(status) === true;

  const driverActions: DriverAction[] = [];
  if (!running && state !== "restartRequired") {
    if (status.installAction === "website" || outcome?.result === "notTrusted") {
      driverActions.push(PEAK_WEBSITE);
    }
    if (status.installAction === "bundled" || status.installAction === "download") {
      const again = install.step === "failed" || (outcome && outcome.result !== "installed");
      driverActions.push({
        action: "install",
        label: again ? "Try again" : state === "updateRecommended" ? "Update driver" : "Install driver",
      });
    }
  }

  let primary: SetupView["primary"];
  if (state === "restartRequired" && !running) {
    primary = "restart";
  } else if (!works) {
    primary = running ? "install" : (driverActions[0]?.action ?? "continue");
  } else if (adapter.state !== "ready") {
    primary = "continue";
  } else {
    primary = hasNets ? "start" : "createNet";
  }

  const notes: string[] = [];
  if (platform === "macos" && adapter.state !== "ready") {
    notes.push(
      "If macOS asks to allow the accessory, click Allow.",
      "A PCAN-USB FD's light stays off when you first plug it in. That is normal.",
      "Only one app can use an adapter at a time."
    );
  }
  if (adapter.firstChannelOnly) {
    notes.push("On a Mac, only the first channel of a PCAN-USB Pro FD works.");
  }

  let leaveLabel = "Close";
  if (status.showOnLaunch) {
    leaveLabel = works && adapter.state === "ready" ? "Start" : "Continue without an adapter";
  }

  return {
    driver: driverRow(status, state, works, install),
    adapter: adapterRow(status, adapterSeenForMs),
    primary,
    notes,
    driverActions,
    progress: install.step === "running" ? progressView(platform, install) : null,
    itHelp: platform === "windows" && status.installAction === "download" && !works && !running,
    leaveLabel,
  };
}

function row(tone: RowView["tone"], title: string, lines: string[] = []): RowView {
  return { tone, title, lines, problem: null, detail: null };
}

function driverRow(
  { platform, driver, installAction }: SetupStatus,
  state: SetupStatus["driver"]["state"],
  works: boolean,
  install: InstallState
): RowView {
  if (install.step === "running") {
    switch (install.progress?.phase) {
      case "verifying":
        return row("busy", "Checking that the download is from PEAK…");
      case "installing":
        return row("busy", "Installing…", ["If Windows asks for permission, choose Yes."]);
      case "checking":
        return row("busy", "Checking that the driver works…");
      default:
        return row("busy", platform === "windows" ? "Downloading…" : "Installing…");
    }
  }

  const offer: string[] = [];
  if (installAction === "bundled") {
    offer.push("Free, by UV Software (MacCAN).", "No password or restart needed.");
  } else if (installAction === "download") {
    offer.push(
      "This is PEAK's official driver, about 182 MB. It is only for PEAK adapters and also installs PCAN-View.",
      "Windows will ask for permission."
    );
  } else if (installAction === "website" && state !== "unsupported") {
    offer.push("Install the driver from PEAK's website. bootCAN notices when it works.");
  }

  const version = driver.version ? `, version ${driver.version}` : "";
  let view: RowView;
  switch (state) {
    case "ready":
      // Nothing that went wrong before matters now.
      return row("ok", platform === "linux" ? "Part of Linux" : `Installed and working${version}`);
    case "updateRecommended":
      view = row("attention", `Working${version}, but an update is recommended`, [
        "The update fixes security problems.",
        ...offer,
      ]);
      break;
    case "missing":
      view = row("attention", "Not installed", offer);
      break;
    case "tooOld":
      view = row("attention", `Too old${version}`, [
        "bootCAN can install its own copy. Yours won't be changed.",
        ...offer,
      ]);
      break;
    case "broken":
      view = row("attention", "Installed, but not working", offer);
      break;
    case "restartRequired":
      return row("attention", "Restart needed", ["Restart the PC to finish installing the driver."]);
    case "unsupported":
      if (works) {
        return row("ok", `Working${version}, but bootCAN can't update it on this PC`);
      }
      view = row("attention", "bootCAN can't install it on this PC", [
        "PEAK's website shows which driver fits.",
      ]);
      break;
  }
  if (install.step === "failed") view.problem = install.error;
  else if (install.step === "ended" && install.outcome.result !== "installed") {
    view.problem = install.outcome.message ?? "The driver was not installed.";
  }
  return { ...view, detail: driver.detail };
}

function adapterRow({ platform, adapter }: SetupStatus, seenForMs: number): RowView {
  const found = `${adapter.model ?? "Adapter"} found`;
  switch (adapter.state) {
    case "none":
      return row("none", "No adapter found", [
        "Plug it in now, or continue without one and use a virtual interface.",
      ]);
    case "waitingForDriver":
      return row("busy", `${found}, waiting for the driver`);
    case "notResponding": {
      if (seenForMs < ADAPTER_PATIENCE_MS) return row("busy", "Checking…", [`${found}.`]);
      const lines = ["Unplug the adapter and plug it in again."];
      if (platform === "windows") lines.push("If that doesn't help, restart the PC.");
      return row("attention", `${found}, but it doesn't respond`, lines);
    }
    case "inUse":
      return row("attention", `${found}, but it is in use`, [
        "Another app is using this adapter. Close it and try again.",
      ]);
    case "ready":
      return row("ok", found);
  }
}

/** How far a download is. `percent` is null if its size is unknown. */
export function downloadProgress({ received, total }: { received: number; total: number | null }) {
  const megabytes = (bytes: number) => Math.round(bytes / 1_000_000);
  return total
    ? {
        text: `${megabytes(received)} of ${megabytes(total)} MB`,
        percent: Math.min(100, Math.floor((received / total) * 100)),
      }
    : { text: `${megabytes(received)} MB`, percent: null };
}

function progressView(
  platform: string,
  { progress, cancelling }: Extract<InstallState, { step: "running" }>
): SetupView["progress"] {
  const phase = progress?.phase ?? "downloading";
  const canCancel =
    platform === "windows" && !cancelling && (phase === "downloading" || phase === "verifying");
  if (progress?.phase !== "downloading") return { text: null, percent: null, canCancel };
  return { ...downloadProgress(progress), canCancel };
}

/** Plain text to send to whoever helps with a problem. */
export function setupDetails(
  status: SetupStatus | null,
  install: InstallState,
  checkError: string | null
): string {
  const lines = [`bootCAN ${__APP_VERSION__}`];
  if (status) {
    const { driver, adapter } = status;
    lines.push(
      `System: ${status.platform}`,
      `Driver: ${driver.state}, version ${driver.version ?? "unknown"}`,
      `Driver location: ${driver.location ?? "none"}`,
      `Driver problem: ${driver.detail ?? "none"}`,
      `Fix: ${status.installAction}`,
      `Adapter: ${adapter.state}, ${adapter.model ?? "no model"}, ${adapter.interfaceId ?? "no interface"}`
    );
  }
  if (install.step === "failed") lines.push(`Install failed: ${install.error}`);
  if (install.step === "ended") {
    lines.push(`Install: ${install.outcome.result}, ${install.outcome.message ?? "no message"}`);
  }
  if (checkError) lines.push(`Check failed: ${checkError}`);
  return lines.join("\n");
}

interface SetupState {
  /** "starting" until the first check has decided what to show. */
  screen: "starting" | "setup" | "main";
  status: SetupStatus | null;
  /** Why the latest check failed. */
  checkError: string | null;
  installState: InstallState;
  adapterSeenForMs: number;

  /** Decides whether to begin with the setup screen. Never rejects. */
  checkOnLaunch: () => Promise<void>;
  openScreen: () => void;
  /** Keeps the status up to date until the returned function is called. */
  watch: () => () => void;
  install: () => Promise<void>;
  cancelInstall: () => Promise<void>;
  /** Leaves the screen for good. It leaves even if that can't be saved. */
  finish: () => Promise<void>;
  /** Defines a net for the adapter, without connecting it. */
  createFirstNet: (bitrate: number) => Promise<void>;
  openLink: (link: keyof typeof LINKS) => Promise<void>;
  /** UV Software's license while it is shown. It comes with bootCAN. */
  license: string | null;
  showMacLicense: () => Promise<void>;
  hideLicense: () => void;
}

const CHECK_INTERVAL_MS = 2_000;
/** After this long without an answer, the app goes on without it, or asks again. */
const CHECK_TIMEOUT_MS = 5_000;

/** Numbers of the last check that was started and of the newest one shown. */
let startedCheck = 0;
let shownCheck = 0;
/** When the adapter was first seen not responding. */
let silentSince: number | null = null;

/** Shows the answer to check `number`, unless a newer answer is shown. */
function showCheck(number: number, answer: Partial<SetupState>) {
  if (number < shownCheck) return;
  shownCheck = number;
  useSetupStore.setState(answer);
}

/** Asks the backend for the status and shows the answer, however late it is. */
async function askForStatus(number: number): Promise<SetupStatus> {
  try {
    const status = await invoke<SetupStatus>("get_setup_status");
    if (number >= shownCheck) {
      if (status.adapter.state !== "notResponding") silentSince = null;
      else silentSince ??= Date.now();
    }
    showCheck(number, {
      status,
      checkError: null,
      adapterSeenForMs: silentSince === null ? 0 : Date.now() - silentSince,
    });
    return status;
  } catch (error) {
    showCheck(number, { checkError: errorText(error) });
    throw error;
  }
}

/** Checks the driver and adapter. Fails if there is no answer in time. */
async function check(): Promise<SetupStatus> {
  const number = ++startedCheck;
  let timer: ReturnType<typeof setTimeout>;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      const error = "the check took too long";
      // Not an answer, so the real one can still replace it.
      if (number >= shownCheck) useSetupStore.setState({ checkError: error });
      reject(error);
    }, CHECK_TIMEOUT_MS);
  });
  return Promise.race([askForStatus(number), timeout]).finally(() => clearTimeout(timer));
}

/**
 * Whether the driver has worked on this computer, so that one that stops
 * working can be told from one that was never wanted.
 */
const DRIVER_WORKED_KEY = "setup-driver-worked";
function driverWorked(): boolean {
  try {
    return localStorage.getItem(DRIVER_WORKED_KEY) !== null;
  } catch {
    return false;
  }
}
function rememberDriver(worked: boolean) {
  try {
    if (worked) localStorage.setItem(DRIVER_WORKED_KEY, "1");
    else localStorage.removeItem(DRIVER_WORKED_KEY);
  } catch {
    // Only the notice depends on it.
  }
}

/**
 * Says how an install ended to someone who has left the screen. `recheck` is
 * the status after the install, or why there is none.
 */
function installNotice(
  installState: InstallState,
  recheck: SetupStatus | { error: string }
): Notice {
  if (installState.step === "ended" && installState.outcome.result === "restartRequired") {
    return {
      kind: "info",
      text: installState.outcome.message ?? "Restart the PC to finish installing the driver.",
    };
  }
  if (installState.step === "ended" && installState.outcome.result === "installed") {
    const failure = { kind: "error", action: "checkSetup", appWide: true } as const;
    if ("error" in recheck) {
      return { ...failure, text: `Couldn't check whether the new driver works: ${recheck.error}` };
    }
    if (driverWorks(recheck)) return { kind: "info", text: "The driver is installed." };
    const { detail } = recheck.driver;
    return { ...failure, text: `The new driver doesn't work.${detail ? ` ${detail}` : ""}` };
  }
  const reason =
    installState.step === "failed"
      ? installState.error
      : installState.step === "ended"
        ? installState.outcome.message
        : null;
  return {
    kind: "error",
    text: `The driver was not installed.${reason ? ` ${reason}` : ""}`,
    action: "checkSetup",
    appWide: true,
  };
}

let launching = false;

export const useSetupStore = create<SetupState>((set, get) => ({
  screen: "starting",
  status: null,
  checkError: null,
  installState: { step: "idle" },
  adapterSeenForMs: 0,

  checkOnLaunch: async () => {
    // React StrictMode calls effects twice
    if (launching || get().screen !== "starting") return;
    launching = true;
    const { setNotice } = useCanStore.getState();
    try {
      const status = await check();
      const works = driverWorks(status);
      if (works) {
        rememberDriver(true);
      } else if (works === false && !status.showOnLaunch && driverWorked()) {
        setNotice({
          kind: "error",
          text: "The driver for your CAN adapter has stopped working.",
          action: "checkSetup",
          appWide: true,
        });
      }
      set({ screen: status.showOnLaunch ? "setup" : "main" });
    } catch (error) {
      setNotice({
        kind: "error",
        text: `Couldn't check whether the CAN driver works: ${errorText(error)}`,
        action: "checkSetup",
        appWide: true,
      });
      set({ screen: "main" });
    } finally {
      launching = false;
    }
  },

  openScreen: () => {
    removeNotices((part) => part.action === "checkSetup");
    // Still says how an install ended that was left before its end.
    set({ screen: "setup" });
  },

  watch: () => {
    silentSince = null;
    let checking = false;
    const update = async () => {
      if (checking) return;
      checking = true;
      try {
        await check();
      } catch {
        // Shown as `checkError`
      } finally {
        checking = false;
      }
    };
    void update();
    const timer = setInterval(update, CHECK_INTERVAL_MS);
    return () => clearInterval(timer);
  },

  install: async () => {
    if (get().installState.step === "running") return;
    set({ installState: { step: "running", progress: null, cancelling: false } });

    let unlisten: UnlistenFn | undefined;
    let installState: InstallState;
    try {
      unlisten = await listen<InstallProgress>("driver-install-progress", ({ payload }) =>
        set((s) =>
          s.installState.step === "running"
            ? { installState: { ...s.installState, progress: payload } }
            : s
        )
      );
      const outcome = await invoke<DriverInstall>("install_driver");
      installState = { step: "ended", outcome };
    } catch (error) {
      installState = { step: "failed", error: errorText(error) };
    } finally {
      unlisten?.();
    }
    // First, so that the old status doesn't show up again in between.
    const recheck = await check().catch((error) => ({ error: errorText(error) }));
    set({ installState });

    if (installState.step === "ended" && installState.outcome.result === "notTrusted") {
      await get().openLink("peakDrivers");
    }
    if (get().screen !== "setup") {
      useCanStore.getState().setNotice(installNotice(installState, recheck));
    }
  },

  cancelInstall: async () => {
    const setCancelling = (cancelling: boolean) =>
      set((s) =>
        s.installState.step === "running"
          ? { installState: { ...s.installState, cancelling } }
          : s
      );
    setCancelling(true);
    try {
      // False: too late, or too early for the backend to have begun.
      if (!(await invoke<boolean>("cancel_driver_install"))) setCancelling(false);
    } catch (error) {
      console.error("Failed to cancel the driver install:", error);
      setCancelling(false);
    }
  },

  finish: async () => {
    const { status } = get();
    // Whoever leaves with a driver that doesn't work knows about it.
    const works = status && driverWorks(status);
    if (works !== null) rememberDriver(works);
    set((s) => ({
      screen: "main",
      license: null,
      // How an install ended has been seen now.
      installState: s.installState.step === "running" ? s.installState : { step: "idle" },
    }));
    try {
      await invoke("finish_setup");
    } catch (error) {
      useCanStore.getState().setNotice({
        kind: "error",
        text: `Couldn't save that setup is finished, so it will show again next time: ${errorText(error)}`,
      });
    }
  },

  createFirstNet: async (bitrate) => {
    const { addNet, setViewTab } = useCanStore.getState();
    addNet({ assignedDeviceId: get().status?.adapter.interfaceId ?? undefined, bitrate });
    setViewTab("monitor");
    await get().finish();
  },

  openLink: async (link) => {
    const error = await openInBrowser(link);
    if (error) useCanStore.getState().setNotice({ kind: "error", text: error });
  },

  license: null,
  showMacLicense: async () => {
    try {
      set({ license: await invoke<string>("get_bundled_driver_license") });
    } catch (error) {
      // Not on a Mac, for example
      console.error("Failed to read the license:", error);
      await get().openLink("macLicense");
    }
  },
  hideLicense: () => set({ license: null }),
}));

/**
 * Opens the screen when it is chosen in the app's menu, until the returned
 * function is called. The menu also works while a dialog is open. Leaving the
 * main screen would then throw away what was typed into it, so nothing happens.
 */
export function openSetupFromMenu(): () => void {
  const listening = listen("open-setup", () => {
    const { screen, openScreen } = useSetupStore.getState();
    if (screen !== "main" || isDialogOpen()) return;
    // Text fields in the page keep what was typed once they lose the focus.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    openScreen();
  });
  listening.catch((error) => console.error("Failed to listen to the menu:", error));
  return () => {
    listening.then((stop) => stop()).catch(() => {});
  };
}
