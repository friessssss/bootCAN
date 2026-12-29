import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { DriverInstall, InstallProgress, SetupStatus } from "../types/can";
import tauriConfig from "../../src-tauri/tauri.conf.json";

const { invoke, openUrl, listeners, storage } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  storage: new Map<string, string>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  },
}));
vi.mock("@tauri-apps/plugin-shell", () => ({ open: openUrl }));
vi.stubGlobal("localStorage", {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => storage.set(key, value),
  removeItem: (key: string) => storage.delete(key),
});

import { useCanStore } from "./canStore";
import { driverWorks, LINKS, openSetupFromMenu, setupDetails, setupView, useSetupStore, type InstallState } from "./setupStore";

const IDLE: InstallState = { step: "idle" };
const ended = (outcome: Partial<DriverInstall>): InstallState => ({
  step: "ended",
  outcome: { result: "installed", action: "nothing", message: null, ...outcome },
});
const running = (progress: InstallProgress | null): InstallState => ({
  step: "running",
  progress,
  cancelling: false,
});

interface Overrides {
  platform?: string;
  driver?: Partial<SetupStatus["driver"]>;
  adapter?: Partial<SetupStatus["adapter"]>;
  installAction?: SetupStatus["installAction"];
  showOnLaunch?: boolean;
}

/** Everything ready on a Mac, except for what is given. */
function status({ driver, adapter, ...rest }: Overrides = {}): SetupStatus {
  return {
    platform: "macos",
    installAction: "nothing",
    showOnLaunch: true,
    ...rest,
    driver: { state: "ready", version: "0.13.1", location: "/lib", detail: null, ...driver },
    adapter: {
      state: "ready",
      model: "PCAN-USB FD",
      firstChannelOnly: false,
      interfaceId: "pcan0",
      ...adapter,
    },
  };
}

const NO_ADAPTER = { state: "none", model: null, interfaceId: null } as const;
const macMissing = (rest: Overrides = {}) =>
  status({
    driver: { state: "missing", version: null, location: null },
    adapter: { state: "waitingForDriver", interfaceId: null },
    installAction: "bundled",
    ...rest,
  });
const windowsMissing = (rest: Overrides = {}) =>
  macMissing({ platform: "windows", installAction: "download", ...rest });

const text = (row: { title: string; problem: string | null; lines: string[] }) =>
  [row.title, row.problem, ...row.lines].join("\n");
const actions = (view: ReturnType<typeof setupView>) => view.driverActions.map((a) => a.action);

describe("setupView", () => {
  test("driver missing on a Mac", () => {
    const view = setupView(macMissing(), IDLE, 0);
    expect(view.primary).toBe("install");
    expect(view.driver.title).toBe("Not installed");
    expect(view.driver.lines).toContain("No password or restart needed.");
    expect(view.adapter.title).toBe("PCAN-USB FD found, waiting for the driver");
    expect(view.itHelp).toBe(false);
  });

  test("driver missing on Windows", () => {
    const view = setupView(windowsMissing(), IDLE, 0);
    expect(view.primary).toBe("install");
    const row = text(view.driver);
    expect(row).toContain("PEAK's official driver");
    expect(row).toContain("about 182 MB");
    expect(row).toContain("only for PEAK adapters");
    expect(row).toContain("PCAN-View");
    expect(row).toContain("Windows will ask for permission");
    expect(row).not.toContain("No password");
    expect(view.itHelp).toBe(true);
    expect(view.notes).toEqual([]);
  });

  test("everything ready", () => {
    const view = setupView(status(), IDLE, 0);
    expect(view.primary).toBe("createNet");
    expect(view.driver.tone).toBe("ok");
    expect(view.adapter.tone).toBe("ok");
    expect(view.driverActions).toEqual([]);
    expect(view.notes).toEqual([]);
  });

  test("everything ready with nets defined doesn't offer a first net", () => {
    expect(setupView(status(), IDLE, 0, true).primary).toBe("start");
  });

  test("driver ready without an adapter", () => {
    const view = setupView(status({ adapter: NO_ADAPTER }), IDLE, 0);
    expect(view.primary).toBe("continue");
    expect(view.adapter.title).toBe("No adapter found");
  });

  test("an adapter that doesn't respond gets 15 seconds", () => {
    const silent = (platform: string) =>
      status({ platform, adapter: { state: "notResponding", interfaceId: null } });
    expect(setupView(silent("macos"), IDLE, 14_999).adapter.title).toBe("Checking…");

    const mac = setupView(silent("macos"), IDLE, 15_000);
    expect(mac.adapter.title).not.toContain("Checking");
    expect(text(mac.adapter)).toContain("Unplug the adapter and plug it in again.");
    expect(text(mac.adapter)).not.toContain("restart");
    expect(mac.primary).toBe("continue");

    const windows = setupView(silent("windows"), IDLE, 15_000);
    expect(windows.adapter.lines).toEqual([
      "Unplug the adapter and plug it in again.",
      "If that doesn't help, restart the PC.",
    ]);
  });

  test("an adapter used by another app", () => {
    const view = setupView(status({ adapter: { state: "inUse" } }), IDLE, 0);
    expect(view.adapter.lines).toEqual([
      "Another app is using this adapter. Close it and try again.",
    ]);
    expect(view.primary).toBe("continue");
  });

  test("notes for the Mac", () => {
    const notes = setupView(macMissing(), IDLE, 0).notes.join("\n");
    expect(notes).toContain("click Allow");
    expect(notes).toContain("PCAN-USB FD's light stays off");
    expect(notes).not.toContain("Pro FD");

    const pro = status({ adapter: { model: "PCAN-USB Pro FD", firstChannelOnly: true } });
    expect(setupView(pro, IDLE, 0).notes.join("\n")).toContain("first channel");
  });

  test("an update is offered without standing in the way", () => {
    const old = status({
      platform: "windows",
      driver: { state: "updateRecommended", version: "5.0.0" },
      installAction: "download",
    });
    const view = setupView(old, IDLE, 0);
    expect(view.primary).toBe("createNet");
    expect(view.driverActions).toEqual([{ action: "install", label: "Update driver" }]);
  });

  test("a driver that can't be used shows the reason", () => {
    const broken = macMissing({ driver: { state: "broken", version: null, detail: "wrong architecture" } });
    const view = setupView(broken, IDLE, 0);
    expect(view.driver.detail).toBe("wrong architecture");
    expect(view.primary).toBe("install");
    expect(text(setupView(macMissing({ driver: { state: "tooOld" } }), IDLE, 0).driver)).toContain(
      "won't be changed"
    );
  });

  test("a driver only PEAK's website can fix", () => {
    const view = setupView(
      windowsMissing({ driver: { state: "unsupported" }, installAction: "website" }),
      IDLE,
      0
    );
    expect(view.primary).toBe("website");
    expect(actions(view)).toEqual(["website"]);
  });

  test("a working driver on an unsupported PC doesn't hide the success", () => {
    const works = status({
      platform: "windows",
      driver: { state: "unsupported", version: "5.1.6", detail: "Only x64." },
      installAction: "website",
    });
    const view = setupView(works, IDLE, 0);
    expect(view.primary).toBe("createNet");
    expect(view.leaveLabel).toBe("Start");
    expect(view.driver.tone).toBe("ok");
    expect(view.driver.title).toBe("Working, version 5.1.6, but bootCAN can't update it on this PC");
    expect(actions(view)).toEqual(["website"]);
    expect(setupView(works, IDLE, 0, true).primary).toBe("start");
  });

  test("a needed restart highlights no button", () => {
    const fresh = windowsMissing({
      driver: { state: "restartRequired" },
      installAction: "nothing",
    });
    const stale = setupView(windowsMissing(), ended({ result: "restartRequired" }), 0);
    for (const view of [setupView(fresh, IDLE, 0), stale]) {
      expect(view.driver.title).toBe("Restart needed");
      expect(view.driverActions).toEqual([]);
      expect(view.primary).toBe("restart");
      expect(view.leaveLabel).toBe("Continue without an adapter");
    }
  });

  test("progress of an install on Windows", () => {
    const at = (progress: InstallProgress | null) =>
      setupView(windowsMissing(), running(progress), 0);
    const half = at({ phase: "downloading", received: 91_000_000, total: 182_000_000 });
    expect(half.progress).toEqual({ text: "91 of 182 MB", percent: 50, canCancel: true });
    expect(half.driverActions).toEqual([]);
    expect(half.primary).toBe("install");

    const unknown = at({ phase: "downloading", received: 5_000_000, total: null });
    expect(unknown.progress).toEqual({ text: "5 MB", percent: null, canCancel: true });
    expect(at({ phase: "verifying", received: 0, total: null }).progress!.canCancel).toBe(true);
    // PEAK's installer can only be stopped in its own window.
    for (const phase of ["installing", "checking"] as const) {
      expect(at({ phase, received: 0, total: null }).progress!.canCancel).toBe(false);
    }
  });

  test("an install on a Mac can't be cancelled", () => {
    const view = setupView(macMissing(), running(null), 0);
    expect(view.driver.title).toBe("Installing…");
    expect(view.progress!.canCancel).toBe(false);
  });

  test("an install that didn't work can be tried again", () => {
    const failed = setupView(windowsMissing(), { step: "failed", error: "No internet." }, 0);
    expect(failed.driver.problem).toBe("No internet.");
    expect(failed.driverActions).toEqual([{ action: "install", label: "Try again" }]);

    const cancelled = setupView(windowsMissing(), ended({ result: "cancelled" }), 0);
    expect(cancelled.driver.problem).toBe("The driver was not installed.");
    expect(cancelled.driverActions).toEqual([{ action: "install", label: "Try again" }]);
  });

  test("an installer that isn't trusted leads to PEAK's website", () => {
    const outcome = ended({ result: "notTrusted", action: "website", message: "Not PEAK's." });
    const view = setupView(windowsMissing(), outcome, 0);
    expect(view.driver.problem).toBe("Not PEAK's.");
    expect(view.primary).toBe("website");
    expect(actions(view)).toEqual(["website", "install"]);
  });

  test("an old problem disappears once the driver works", () => {
    const view = setupView(status(), { step: "failed", error: "No internet." }, 0);
    expect(view.driver.problem).toBeNull();
  });

  test.each<[string, Overrides, boolean | null]>([
    ["ready", {}, true],
    ["ready without an adapter", { adapter: NO_ADAPTER }, true],
    ["old but usable", { driver: { state: "updateRecommended" } }, true],
    ["unsupported, listing an adapter", { driver: { state: "unsupported" } }, true],
    [
      "unsupported, listing an adapter in use",
      { driver: { state: "unsupported" }, adapter: { state: "inUse" } },
      true,
    ],
    [
      "unsupported, not listing the adapter",
      { driver: { state: "unsupported" }, adapter: { state: "waitingForDriver" } },
      false,
    ],
    ["unsupported, no adapter", { driver: { state: "unsupported" }, adapter: NO_ADAPTER }, null],
    ["missing", { driver: { state: "missing" } }, false],
    ["broken", { driver: { state: "broken" } }, false],
    ["waiting for a restart", { driver: { state: "restartRequired" } }, false],
  ])("a driver that is %s", (_, facts, works) => {
    expect(driverWorks(status(facts))).toBe(works);
  });

  test("the way out is called by what it does", () => {
    expect(setupView(macMissing(), IDLE, 0).leaveLabel).toBe("Continue without an adapter");
    expect(setupView(status(), IDLE, 0).leaveLabel).toBe("Start");
    expect(setupView(macMissing({ showOnLaunch: false }), IDLE, 0).leaveLabel).toBe("Close");
  });
});

describe("setupStore", () => {
  const initial = useSetupStore.getState();
  const initialCan = useCanStore.getState();
  const store = () => useSetupStore.getState();
  const can = () => useCanStore.getState();
  const callsTo = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
  /** Answers for each command; an Error rejects. */
  let answers: Record<string, unknown>;

  beforeEach(() => {
    vi.useFakeTimers();
    answers = { get_setup_status: status() };
    invoke.mockReset();
    invoke.mockImplementation(async (name) => {
      const answer = await answers[name];
      if (answer instanceof Error) throw answer.message;
      return answer;
    });
    openUrl.mockReset();
    openUrl.mockResolvedValue(undefined);
    listeners.clear();
    storage.clear();
    useSetupStore.setState(initial, true);
    useCanStore.setState(initialCan, true);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  test("the first launch shows the setup screen, later ones don't", async () => {
    expect(store().screen).toBe("starting");
    await store().checkOnLaunch();
    expect(store().screen).toBe("setup");

    useSetupStore.setState(initial, true);
    answers.get_setup_status = status({ showOnLaunch: false });
    await store().checkOnLaunch();
    expect(store().screen).toBe("main");
    expect(can().notice).toBeNull();
  });

  test("a failed check opens the main window", async () => {
    answers.get_setup_status = new Error("no settings folder");
    await store().checkOnLaunch();
    expect(store().screen).toBe("main");
    expect(can().notice).toMatchObject({ action: "checkSetup" });
    expect(can().notice!.text).toContain("no settings folder");
  });

  test("a check that never answers opens the main window", async () => {
    answers.get_setup_status = new Promise(() => {});
    const launching = store().checkOnLaunch();
    await vi.advanceTimersByTimeAsync(5_000);
    await launching;
    expect(store().screen).toBe("main");
    expect(can().notice).toMatchObject({ action: "checkSetup" });
  });

  test("the launch check runs once", async () => {
    await Promise.all([store().checkOnLaunch(), store().checkOnLaunch()]);
    expect(callsTo("get_setup_status")).toHaveLength(1);
  });

  test("a driver that stopped working shows a notice until setup is seen", async () => {
    const relaunch = async (next: SetupStatus) => {
      useSetupStore.setState(initial, true);
      can().setNotice(null);
      answers.get_setup_status = next;
      await store().checkOnLaunch();
      return can().notice;
    };
    const gone = macMissing({ showOnLaunch: false });

    // It never worked, so nothing stopped working.
    expect(await relaunch(gone)).toBeNull();
    expect(await relaunch(status({ showOnLaunch: false }))).toBeNull();
    for (let launch = 0; launch < 2; launch++) {
      expect(await relaunch(gone)).toMatchObject({ kind: "error", action: "checkSetup" });
      expect(store().screen).toBe("main");
    }
    store().openScreen();
    expect(store().screen).toBe("setup");
    expect(can().notice).toBeNull();
    await store().finish();
    expect(await relaunch(gone)).toBeNull();
  });

  test("opening setup keeps the parts of the notice it can't help with", async () => {
    const driver = {
      kind: "error",
      text: "The driver has stopped.",
      action: "checkSetup",
      appWide: true,
    } as const;
    const id = can().addNet();
    can().setNotice(driver);
    answers.load_dbc = new Error("no such file");
    await can().attachSymbolFile(id, async () => "/a.dbc");
    expect(can().notice!.text).toContain("The driver has stopped.\nCouldn't load symbol file");
    expect(can().notice!.action).toBe("checkSetup");

    store().openScreen();
    expect(can().notice!.text).toBe("Couldn't load symbol file a.dbc for Net 1: no such file");
    expect(can().notice!.action).toBeUndefined();
  });

  test("a working driver on an unsupported PC is only missed when it really fails", async () => {
    const unsupported = (adapter: Partial<SetupStatus["adapter"]>) =>
      status({
        platform: "windows",
        driver: { state: "unsupported" },
        adapter,
        installAction: "website",
        showOnLaunch: false,
      });
    const relaunch = async (next: SetupStatus) => {
      useSetupStore.setState(initial, true);
      can().setNotice(null);
      answers.get_setup_status = next;
      await store().checkOnLaunch();
      return can().notice;
    };
    expect(await relaunch(unsupported({}))).toBeNull();
    // Without an adapter nobody can tell, and leaving setup forgets nothing.
    expect(await relaunch(unsupported(NO_ADAPTER))).toBeNull();
    await store().finish();
    const failed = await relaunch(unsupported({ state: "waitingForDriver" }));
    expect(failed).toMatchObject({ action: "checkSetup" });
  });

  test("checks every 2 seconds only while the screen is open", async () => {
    await vi.advanceTimersByTimeAsync(10_000);
    expect(callsTo("get_setup_status")).toHaveLength(0);

    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(4_000);
    expect(callsTo("get_setup_status")).toHaveLength(3);
    stop();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(callsTo("get_setup_status")).toHaveLength(3);
  });

  test("a slow check is not started twice", async () => {
    let answerSlow!: (value: SetupStatus) => void;
    answers.get_setup_status = new Promise((resolve) => (answerSlow = resolve));
    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(4_900);
    expect(callsTo("get_setup_status")).toHaveLength(1);
    answerSlow(status());
    await vi.advanceTimersByTimeAsync(0);
    expect(store().status).not.toBeNull();
    expect(store().checkError).toBeNull();
    stop();
  });

  test("a check that never answers is shown, and the next one still runs", async () => {
    answers.get_setup_status = new Promise(() => {});
    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(store().checkError).toBe("the check took too long");
    answers.get_setup_status = status();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(store().checkError).toBeNull();
    expect(store().status!.driver.state).toBe("ready");
    stop();
  });

  test("an answer that is always late is still used", async () => {
    let answerLate!: (value: SetupStatus) => void;
    answers.get_setup_status = new Promise((resolve) => (answerLate = resolve));
    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(5_500);
    answers.get_setup_status = new Promise(() => {});
    // The second check has taken too long as well.
    await vi.advanceTimersByTimeAsync(6_000);
    answerLate(status());
    await vi.advanceTimersByTimeAsync(0);
    expect(store().status!.driver.state).toBe("ready");
    expect(store().checkError).toBeNull();
    stop();
  });

  test("a failed check is shown until one works", async () => {
    answers.get_setup_status = new Error("no USB");
    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(0);
    expect(store().checkError).toBe("no USB");
    answers.get_setup_status = status();
    await vi.advanceTimersByTimeAsync(2_000);
    expect(store().checkError).toBeNull();
    stop();
  });

  test("measures how long an adapter doesn't respond", async () => {
    const silent = status({ adapter: { state: "notResponding" } });
    answers.get_setup_status = silent;
    const stop = store().watch();
    await vi.advanceTimersByTimeAsync(16_000);
    expect(store().adapterSeenForMs).toBe(16_000);

    answers.get_setup_status = status({ adapter: NO_ADAPTER });
    await vi.advanceTimersByTimeAsync(2_000);
    answers.get_setup_status = silent;
    await vi.advanceTimersByTimeAsync(2_000);
    expect(store().adapterSeenForMs).toBe(0);
    stop();
  });

  test("an answer from before the install doesn't replace a newer one", async () => {
    let answerOld!: (value: SetupStatus) => void;
    answers.get_setup_status = new Promise((resolve) => (answerOld = resolve));
    const stop = store().watch();
    answers.get_setup_status = status();
    answers.install_driver = { result: "installed", action: "nothing", message: null };
    await store().install();
    expect(store().status!.driver.state).toBe("ready");
    expect(store().installState.step).toBe("ended");

    answerOld(macMissing());
    await vi.advanceTimersByTimeAsync(0);
    expect(store().status!.driver.state).toBe("ready");
    stop();
  });

  test("install follows the progress and stops listening afterwards", async () => {
    let finish!: (value: DriverInstall) => void;
    answers.install_driver = new Promise((resolve) => (finish = resolve));
    store().openScreen();
    const installing = store().install();
    await vi.advanceTimersByTimeAsync(0);
    void store().install(); // a second click
    const progress = { phase: "downloading", received: 1, total: 2 };
    listeners.get("driver-install-progress")!({ payload: progress });
    expect(store().installState).toEqual({ step: "running", progress, cancelling: false });

    finish({ result: "cancelled", action: "download", message: null });
    await installing;
    expect(callsTo("install_driver")).toHaveLength(1);
    expect(store().installState).toMatchObject({ step: "ended", outcome: { result: "cancelled" } });
    expect(listeners.size).toBe(0);
    expect(can().notice).toBeNull();
  });

  test("a failed install keeps the reason", async () => {
    answers.install_driver = new Error("No space left.");
    store().openScreen();
    await store().install();
    expect(store().installState).toEqual({ step: "failed", error: "No space left." });
    expect(can().notice).toBeNull();
  });

  test("an install that ends after leaving the screen says so", async () => {
    let fail!: (value: Error) => void;
    answers.install_driver = new Promise((resolve) => (fail = resolve));
    store().openScreen();
    const installing = store().install();
    await store().finish();
    fail(new Error("No internet."));
    await installing;
    expect(can().notice).toMatchObject({ kind: "error", action: "checkSetup" });
    expect(can().notice!.text).toContain("No internet.");
  });

  test("Check setup in the notice shows what went wrong, once", async () => {
    answers.get_setup_status = windowsMissing();
    let end!: (value: DriverInstall) => void;
    answers.install_driver = new Promise((resolve) => (end = resolve));
    store().openScreen();
    const installing = store().install();
    await store().finish();
    end({ result: "notTrusted", action: "website", message: "Not PEAK's." });
    await installing;
    expect(can().notice).toMatchObject({ action: "checkSetup" });

    store().openScreen();
    const view = setupView(store().status!, store().installState, 0);
    expect(view.driver.problem).toBe("Not PEAK's.");
    expect(view.primary).toBe("website");

    await store().finish();
    store().openScreen();
    expect(store().installState).toEqual(IDLE);
  });

  describe("the notice after leaving during an install", () => {
    const leaveDuringInstall = async (
      outcome: Partial<DriverInstall>,
      recheck: SetupStatus | Error | Promise<never>
    ) => {
      let end!: (value: DriverInstall) => void;
      answers.install_driver = new Promise((resolve) => (end = resolve));
      store().openScreen();
      const installing = store().install();
      await store().finish();
      answers.get_setup_status = recheck;
      end({ result: "installed", action: "nothing", message: null, ...outcome });
      await vi.advanceTimersByTimeAsync(5_000);
      await installing;
      return can().notice!;
    };
    const failure = { kind: "error", action: "checkSetup" };

    test("says installed when the check afterwards says it works", async () => {
      const notice = await leaveDuringInstall({}, status());
      expect(notice).toEqual({ kind: "info", text: "The driver is installed." });
    });

    test("is an error when the driver doesn't work", async () => {
      const broken = macMissing({ driver: { state: "broken", detail: "wrong architecture" } });
      const notice = await leaveDuringInstall({}, broken);
      expect(notice).toMatchObject(failure);
      expect(notice.text).toBe("The new driver doesn't work. wrong architecture");
    });

    test.each([
      ["fails", new Error("no USB"), "no USB"],
      ["never answers", new Promise<never>(() => {}), "the check took too long"],
    ])("is an error when the check %s", async (_, recheck, reason) => {
      const notice = await leaveDuringInstall({}, recheck);
      expect(notice).toMatchObject(failure);
      expect(notice.text).toBe(`Couldn't check whether the new driver works: ${reason}`);
    });

    test("asks for a needed restart instead", async () => {
      const notice = await leaveDuringInstall({ result: "restartRequired" }, windowsMissing());
      expect(notice).toEqual({
        kind: "info",
        text: "Restart the PC to finish installing the driver.",
      });
    });
  });

  test("an installer that isn't trusted opens PEAK's website", async () => {
    answers.install_driver = { result: "notTrusted", action: "website", message: "No." };
    await store().install();
    expect(openUrl.mock.calls).toEqual([[LINKS.peakDrivers]]);
  });

  test("a cancel that comes too late is taken back", async () => {
    answers.install_driver = new Promise(() => {});
    void store().install();
    await vi.advanceTimersByTimeAsync(0);
    answers.cancel_driver_install = false;
    await store().cancelInstall();
    expect(store().installState).toMatchObject({ step: "running", cancelling: false });
    answers.cancel_driver_install = true;
    await store().cancelInstall();
    expect(store().installState).toMatchObject({ step: "running", cancelling: true });
  });

  test("the first net has the adapter and bitrate, and is not connected", async () => {
    await store().checkOnLaunch();
    can().setViewTab("plot");
    await store().createFirstNet(250_000);
    expect(can().nets).toMatchObject([
      { assignedDeviceId: "pcan0", bitrate: 250_000, connectionStatus: "disconnected" },
    ]);
    expect(can().viewTab).toBe("monitor");
    expect(store().screen).toBe("main");
    expect(callsTo("finish_setup")).toHaveLength(1);
    expect(callsTo("connect_channel")).toHaveLength(0);
  });

  test("leaving works even if it can't be saved", async () => {
    answers.finish_setup = new Error("disk full");
    store().openScreen();
    await store().finish();
    expect(store().screen).toBe("main");
    expect(can().notice!.text).toContain("disk full");
  });

  test("the Mac driver's license is shown without the internet", async () => {
    answers.get_bundled_driver_license = "EULA";
    await store().showMacLicense();
    expect(store().license).toBe("EULA");
    expect(openUrl).not.toHaveBeenCalled();
    store().hideLicense();
    expect(store().license).toBeNull();
  });

  test("a license that doesn't come with bootCAN opens in the browser", async () => {
    answers.get_bundled_driver_license = new Error("not on this system");
    await store().showMacLicense();
    expect(store().license).toBeNull();
    expect(openUrl.mock.calls).toEqual([[LINKS.macLicense]]);
  });

  describe("Help > Check Setup in the menu", () => {
    const blur = vi.fn();
    let dialog: object | null;
    const choose = () => listeners.get("open-setup")?.({ payload: null });

    beforeEach(() => {
      class Element {
        blur = blur;
      }
      blur.mockReset();
      dialog = null;
      vi.stubGlobal("HTMLElement", Element);
      vi.stubGlobal("document", { activeElement: new Element(), querySelector: () => dialog });
    });
    afterEach(() => {
      vi.stubGlobal("document", undefined);
      vi.stubGlobal("HTMLElement", undefined);
    });

    test("opens the screen, and keeps what was being typed", async () => {
      useSetupStore.setState({ screen: "main" });
      const stop = openSetupFromMenu();
      choose();
      expect(store().screen).toBe("setup");
      expect(blur).toHaveBeenCalledOnce();

      stop();
      await vi.waitFor(() => expect(listeners.has("open-setup")).toBe(false));
    });

    test("does nothing behind a dialog, or before the app has started", () => {
      const stop = openSetupFromMenu();
      choose();
      expect(store().screen).toBe("starting");

      useSetupStore.setState({ screen: "main" });
      dialog = {};
      choose();
      expect(store().screen).toBe("main");
      expect(blur).not.toHaveBeenCalled();
      stop();
    });
  });

  test("a link that can't be opened is shown", async () => {
    openUrl.mockRejectedValue("no browser");
    await store().openLink("peakDrivers");
    expect(can().notice!.text).toContain(LINKS.peakDrivers);
  });
});

test("the app may open these links and nothing else", () => {
  // The shell plugin puts the same ^ and $ around it.
  const allowed = new RegExp(`^${tauriConfig.plugins.shell.open}$`);
  for (const url of Object.values(LINKS)) expect(url).toMatch(allowed);
  for (const url of [
    "https://www.peak-system.com/",
    "https://wwwxpeak-system.com/support/eula/",
    `${LINKS.peakDrivers}x`,
    `x${LINKS.macLicense}`,
    `${LINKS.macLicense}/x`,
    `${LINKS.releases}/x`,
    "https://github.com/friessssss/bootCAN/releases",
    "https://example.com/",
    "mailto:a@example.com",
    "file:///etc/passwd",
  ]) {
    expect(url).not.toMatch(allowed);
  }
});

test("details hold what support needs to know", () => {
  const details = setupDetails(
    macMissing({ driver: { state: "broken", version: null, location: "/lib/x", detail: "bad" } }),
    { step: "failed", error: "No space left." },
    null
  );
  for (const part of ["macos", "broken", "/lib/x", "bad", "PCAN-USB FD", "No space left."]) {
    expect(details).toContain(part);
  }
  expect(setupDetails(null, IDLE, "no USB")).toContain("no USB");
});
