import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { ConnectionStatus, Net, TransmitRow, UpdateState } from "../types/can";

const { invoke, openUrl, listeners } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  },
}));
vi.mock("@tauri-apps/plugin-shell", () => ({ open: openUrl }));

import { cleanupCanStore, useCanStore } from "./canStore";
import { LINKS, useSetupStore } from "./setupStore";
import {
  failureLines,
  mayLoseWork,
  shownStateError,
  updateView,
  useUpdateStore,
  type UpdateStep,
} from "./updateStore";

const UPDATE = { version: "0.4.1", notes: "Fixes" };
const IDLE: UpdateStep = { step: "idle" };
const RECORDING = "Stop the recording before updating.";
const TRACE_LOST = "The recorded trace will be lost. Export it first if you need it.";
const MOVE = "Move bootCAN to your Applications folder first.";

/** Nothing in the way and nothing to lose, except for what is given. */
const state = (changes: Partial<UpdateState> = {}): UpdateState => ({
  recording: false,
  connectedNets: [],
  traceFrames: 0,
  moveToApplications: false,
  ...changes,
});

describe("updateView", () => {
  test("nothing connected", () => {
    expect(updateView(state(), UPDATE, IDLE)).toEqual({
      button: "Update and restart",
      disabled: false,
      warnings: [],
    });
  });

  test("connected nets are named", () => {
    const view = updateView(state({ connectedNets: ["Engine", "Body"] }), UPDATE, IDLE);
    expect(view.button).toBe("Disconnect and update");
    expect(view.disabled).toBe(false);
    expect(view.warnings).toHaveLength(1);
    expect(view.warnings[0]).toContain("Engine");
    expect(view.warnings[0]).toContain("Body");
  });

  test("a recording is in the way", () => {
    const view = updateView(state({ recording: true }), UPDATE, IDLE);
    expect(view.disabled).toBe(true);
    expect(view.warnings).toEqual([RECORDING]);
  });

  test("a retained trace is only a warning", () => {
    const view = updateView(state({ traceFrames: 1 }), UPDATE, IDLE);
    expect(view.disabled).toBe(false);
    expect(view.warnings).toEqual([TRACE_LOST]);
  });

  test("work that may not be saved is only a warning", () => {
    const view = updateView(state(), UPDATE, IDLE, true);
    expect(view.disabled).toBe(false);
    expect(view.warnings).toEqual(["Save your project first. Unsaved changes will be lost."]);
  });

  test("any net or message may not be saved", () => {
    const none = { nets: [], transmitRows: [] };
    expect(mayLoseWork(none)).toBe(false);
    expect(mayLoseWork({ ...none, nets: [{} as Net] })).toBe(true);
    expect(mayLoseWork({ ...none, transmitRows: [{} as TransmitRow] })).toBe(true);
  });

  test("the same error is never shown twice", () => {
    const failed: UpdateStep = { step: "failed", during: "download", error: "No location.", netsLost: false };
    expect(shownStateError("No location.", failed)).toBeNull();
    expect(shownStateError("Something else.", failed)).toBe("Something else.");
    expect(shownStateError("No location.", IDLE)).toBe("No location.");
    expect(shownStateError("No location.", { step: "installing" })).toBeNull();
  });

  test("a disk image is in the way", () => {
    const view = updateView(state({ moveToApplications: true }), UPDATE, IDLE);
    expect(view.disabled).toBe(true);
    expect(view.warnings).toEqual([MOVE]);
  });

  test("nothing can be clicked before the state is known or while working", () => {
    expect(updateView(null, UPDATE, IDLE).disabled).toBe(true);
    expect(updateView(state(), null, IDLE).disabled).toBe(true);
    const downloading: UpdateStep = { step: "downloading", progress: null, thenInstall: true };
    expect(updateView(state(), UPDATE, downloading)).toMatchObject({
      button: "Downloading…",
      disabled: true,
    });
    expect(updateView(state(), UPDATE, { step: "installing" })).toMatchObject({
      button: "Installing…",
      disabled: true,
    });
  });

  test("a failed try can be repeated", () => {
    const failed: UpdateStep = { step: "failed", during: "install", error: "No.", netsLost: false };
    expect(updateView(state(), UPDATE, failed).disabled).toBe(false);
  });
});

describe("failureLines", () => {
  const failed = { step: "failed", error: "failed to unpack", netsLost: false } as const;

  test("a failed install says so plainly before the technical reason", () => {
    expect(failureLines({ ...failed, during: "install" }, "0.4.0")).toEqual([
      "The update couldn't be installed, so you still have version 0.4.0.",
      "Reason: failed to unpack",
    ]);
  });

  test("nets that were disconnected for it are never left out", () => {
    const lines = failureLines({ ...failed, during: "install", netsLost: true }, "0.4.0");
    expect(lines).toHaveLength(3);
    expect(lines[2]).toBe("Your nets were disconnected. Connect them again yourself.");
  });

  test("a failed download already has a plain message", () => {
    const error = "The download failed. Check the internet connection and try again. (timed out)";
    expect(failureLines({ ...failed, during: "download", error }, "0.4.0")).toEqual([
      error,
      "You still have version 0.4.0.",
    ]);
  });
});

describe("store", () => {
  const initial = useUpdateStore.getState();
  const initialCan = useCanStore.getState();
  const initialSetup = useSetupStore.getState();
  const store = () => useUpdateStore.getState();
  const can = () => useCanStore.getState();
  const callsTo = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
  /** An Error is thrown the way the backend does it, as text. A function is called. */
  let answers: Record<string, unknown>;

  const net = (id: string, connectionStatus: ConnectionStatus = "connected"): Net => ({
    id,
    name: `Net ${id}`,
    bitrate: 500000,
    assignedDeviceId: "vcan0",
    symbolFilePath: null,
    connectionStatus,
  });
  /** Lets everything that isn't held run as far as it can. */
  const settle = () => vi.advanceTimersByTimeAsync(0);
  function held() {
    let release!: (value?: unknown) => void;
    const promise = new Promise((resolve) => (release = resolve));
    return { promise, release };
  }
  /** Opens the dialog for an update, with its state read. */
  async function openDialog(changes: Partial<UpdateState> = {}) {
    answers.get_update_state = state(changes);
    useUpdateStore.setState({ update: UPDATE });
    store().openDialog();
    const stop = store().watch();
    await settle();
    return stop;
  }

  beforeEach(() => {
    vi.useFakeTimers();
    answers = {
      check_for_update: null,
      take_update_notice: null,
      get_update_state: state(),
      // A good install ends the app, so there is never an answer.
      install_update: new Promise(() => {}),
      get_interfaces: [],
    };
    invoke.mockReset();
    invoke.mockImplementation(async (name) => {
      const found = answers[name];
      const answer = await (typeof found === "function" ? found() : found);
      if (answer instanceof Error) throw answer.message;
      return answer;
    });
    openUrl.mockReset();
    openUrl.mockResolvedValue(undefined);
    listeners.clear();
    useUpdateStore.setState(initial, true);
    useCanStore.setState(initialCan, true);
    useSetupStore.setState({ ...initialSetup, screen: "main" }, true);
  });
  afterEach(() => {
    cleanupCanStore();
    vi.useRealTimers();
  });

  describe("checking", () => {
    test("a failed launch check says nothing", async () => {
      answers.check_for_update = new Error("Updates aren't set up in this build.");
      await store().checkOnLaunch();
      expect(callsTo("check_for_update")).toHaveLength(1);
      expect(can().notice).toBeNull();
    });

    test("a failed manual check says why, until the next one", async () => {
      answers.check_for_update = new Error("Updates aren't set up in this build.");
      await store().checkNow();
      expect(can().notice).toEqual({
        kind: "error",
        text: "Updates aren't set up in this build.",
      });
      expect(store().checking).toBe(false);

      answers.check_for_update = UPDATE;
      await store().checkNow();
      expect(can().notice).toBeNull();
    });

    test("another notice stays when an update is found", async () => {
      can().setNotice({ kind: "error", text: "Couldn't connect" });
      answers.check_for_update = UPDATE;
      await store().checkNow();
      expect(can().notice!.text).toBe("Couldn't connect");
    });

    test("the launch check waits until setup is finished", async () => {
      useSetupStore.setState({ screen: "starting" });
      const launching = store().checkOnLaunch();
      useSetupStore.setState({ screen: "setup" });
      await settle();
      expect(callsTo("check_for_update")).toHaveLength(0);
      await useSetupStore.getState().finish();
      await launching;
      expect(callsTo("check_for_update")).toHaveLength(1);
    });

    test("the launch check runs once, also when setup is opened again", async () => {
      await Promise.all([store().checkOnLaunch(), store().checkOnLaunch()]);
      useSetupStore.setState({ screen: "setup" });
      useSetupStore.setState({ screen: "main" });
      await settle();
      expect(callsTo("check_for_update")).toHaveLength(1);
      expect(callsTo("take_update_notice")).toHaveLength(1);
    });

    test("an update found at launch only shows the button", async () => {
      answers.check_for_update = UPDATE;
      await store().checkOnLaunch();
      expect(store().update).toEqual(UPDATE);
      expect(store().open).toBe(false);
    });

    test("an update that didn't finish is reported, next to a driver problem", async () => {
      answers.take_update_notice = "The update to 0.4.1 didn't finish.";
      await store().checkOnLaunch();
      expect(can().notice).toMatchObject({
        kind: "error",
        text: "The update to 0.4.1 didn't finish.",
      });

      useUpdateStore.setState(initial, true);
      can().setNotice({ kind: "error", text: "The driver has stopped.", action: "checkSetup" });
      await store().checkOnLaunch();
      expect(can().notice).toMatchObject({
        kind: "error",
        text: "The driver has stopped.\nThe update to 0.4.1 didn't finish.",
        action: "checkSetup",
      });
    });

    const UNFINISHED = "The update to 0.4.1 didn't finish.";

    test("seeing the setup keeps what the notice says about the update", async () => {
      answers.take_update_notice = UNFINISHED;
      can().setNotice({ kind: "error", text: "The driver has stopped.", action: "checkSetup" });
      await store().checkOnLaunch();
      useSetupStore.getState().openScreen();
      expect(can().notice).toEqual({ kind: "error", text: UNFINISHED, appWide: true });
    });

    test("an update that didn't finish stays when the problem above it is gone", async () => {
      answers.take_update_notice = UNFINISHED;
      can().setNotice({ kind: "error", text: "Couldn't save the project: disk full" });
      await store().checkOnLaunch();
      await can().saveProject("/a.bootcan");
      expect(can().notice).toEqual({ kind: "error", text: UNFINISHED, appWide: true });
    });

    test("an update that didn't finish stays with a symbol file that is put right", async () => {
      const failure = "Couldn't load symbol file a.dbc for Net 1: no such file";
      const id = can().addNet();
      answers.load_dbc = new Error("no such file");
      await can().attachSymbolFile(id, async () => "/a.dbc");
      expect(can().notice!.text).toBe(failure);
      answers.take_update_notice = UNFINISHED;
      await store().checkOnLaunch();
      expect(can().notice!.text).toBe(`${failure}\n${UNFINISHED}`);

      Object.assign(answers, { load_dbc: null, get_message_names: {} });
      await can().attachSymbolFile(id, async () => "/a.dbc");
      expect(can().notice).toEqual({ kind: "error", text: UNFINISHED, appWide: true });
    });

    test("a manual check says when bootCAN is current", async () => {
      await store().checkNow();
      expect(can().notice).toEqual({ kind: "info", text: "bootCAN is up to date." });
      expect(store().open).toBe(false);
    });

    test("a manual check opens the dialog, but not over the setup screen", async () => {
      answers.check_for_update = UPDATE;
      await store().checkNow();
      expect(store().open).toBe(true);

      store().closeDialog();
      const { promise, release } = held();
      answers.check_for_update = promise;
      const checking = store().checkNow();
      expect(store().checking).toBe(true);
      useSetupStore.setState({ screen: "setup" });
      release(UPDATE);
      await checking;
      expect(store().open).toBe(false);
    });

    test("a second click doesn't check twice", async () => {
      await Promise.all([store().checkNow(), store().checkNow()]);
      expect(callsTo("check_for_update")).toHaveLength(1);
    });
  });

  describe("dialog", () => {
    test("reads the state when it opens and every 2 seconds", async () => {
      const stop = await openDialog({ recording: true });
      expect(store().state!.recording).toBe(true);
      answers.get_update_state = state();
      await vi.advanceTimersByTimeAsync(2_000);
      expect(store().state!.recording).toBe(false);
      stop();
      await vi.advanceTimersByTimeAsync(10_000);
      expect(callsTo("get_update_state")).toHaveLength(2);

      // What was true last time is not shown again.
      store().closeDialog();
      store().openDialog();
      expect(store().state).toBeNull();
    });

    test("an answer from before it was opened again is ignored", async () => {
      const { promise, release } = held();
      const stop = await openDialog();
      answers.get_update_state = promise;
      await vi.advanceTimersByTimeAsync(2_000);
      stop();
      store().closeDialog();
      store().openDialog();
      release(state());
      await settle();
      expect(store().state).toBeNull();
    });

    test("a state that can't be read is shown and blocks the update", async () => {
      answers.get_update_state = new Error("no location");
      useUpdateStore.setState({ update: UPDATE });
      store().openDialog();
      store().watch()();
      await settle();
      expect(store()).toMatchObject({ state: null, stateError: "no location" });
    });

    test("later keeps the button", async () => {
      await openDialog();
      store().closeDialog();
      expect(store().open).toBe(false);
      expect(store().update).toEqual(UPDATE);
    });
  });

  describe("installing", () => {
    test("downloads with progress, then installs and stays closed to Escape", async () => {
      const { promise, release } = held();
      answers.download_update = promise;
      await openDialog();
      void store().install();
      await settle();
      listeners.get("update-progress")!({ payload: { received: 5, total: 10 } });
      expect(store().step).toMatchObject({
        step: "downloading",
        progress: { received: 5, total: 10 },
      });
      expect(callsTo("install_update")).toHaveLength(0);

      release();
      await settle();
      expect(callsTo("install_update")).toHaveLength(1);
      expect(listeners.has("update-progress")).toBe(false);
      store().closeDialog();
      expect(store()).toMatchObject({ open: true, step: { step: "installing" } });
    });

    test("nothing starts while something is in the way", async () => {
      await openDialog({ recording: true });
      await store().install();
      expect(callsTo("download_update")).toHaveLength(0);
    });

    test("later during the download never installs, even if opened again", async () => {
      const { promise, release } = held();
      answers.download_update = promise;
      await openDialog();
      const installing = store().install();
      await settle();
      store().closeDialog();
      store().openDialog();
      expect(store().step.step).toBe("downloading");
      release();
      await installing;
      expect(callsTo("install_update")).toHaveLength(0);
      expect(store().step).toEqual(IDLE);
    });

    test.each([{ connectedNets: ["a", "b"] }, { connectedNets: ["a"], traceFrames: 3 }])(
      "asks again if meanwhile there is more to lose: %o",
      async (later) => {
        const { promise, release } = held();
        answers.download_update = promise;
        await openDialog({ connectedNets: ["a"] });
        const installing = store().install();
        await settle();
        answers.get_update_state = state(later);
        release();
        await installing;
        expect(callsTo("install_update")).toHaveLength(0);
        expect(store()).toMatchObject({ step: IDLE, state: later });
      }
    );

    test("a failed download can be tried again", async () => {
      answers.download_update = new Error("The download failed.");
      await openDialog();
      await store().install();
      expect(store().step).toEqual({
        step: "failed",
        during: "download",
        error: "The download failed.",
        netsLost: false,
      });
      expect(callsTo("install_update")).toHaveLength(0);

      answers.download_update = null;
      void store().install();
      await settle();
      expect(callsTo("install_update")).toHaveLength(1);
    });

    test("a refused install leaves the nets alone", async () => {
      await can().initializeBackend();
      useCanStore.setState({ nets: [net("a")] });
      await openDialog({ connectedNets: ["a"] });
      answers.install_update = new Error(RECORDING);
      await store().install();
      expect(store().step).toEqual({
        step: "failed",
        during: "install",
        error: RECORDING,
        netsLost: false,
      });
      expect(can().nets[0].connectionStatus).toBe("connected");
    });

    test("after a failed install every net shows as disconnected", async () => {
      await can().initializeBackend();
      useCanStore.setState({ nets: [net("a"), net("b")] });
      await openDialog({ connectedNets: ["a", "b"] });
      answers.install_update = () => {
        answers.get_update_state = state();
        listeners.get("went-offline")!({ payload: null });
        return new Error("failed to unpack: no space");
      };
      await store().install();

      expect(can().nets.map((n) => n.connectionStatus)).toEqual(["disconnected", "disconnected"]);
      expect(store().step).toEqual({
        step: "failed",
        during: "install",
        error: "failed to unpack: no space",
        netsLost: true,
      });
      expect(updateView(store().state, store().update, store().step).button).toBe(
        "Update and restart"
      );
    });

    test("an old failure is gone when the dialog is opened again", async () => {
      answers.download_update = new Error("The download failed.");
      await openDialog();
      await store().install();
      store().closeDialog();
      expect(store().step).toEqual(IDLE);
    });

    test("a failure after closing is shown when the dialog is opened", async () => {
      const { promise, release } = held();
      answers.download_update = promise;
      await openDialog();
      const installing = store().install();
      await settle();
      store().closeDialog();
      release(new Error("The download failed."));
      await installing;
      store().openDialog();
      expect(store().step).toMatchObject({ step: "failed", error: "The download failed." });
    });

    test("lost nets are named even if the state can't be read afterwards", async () => {
      await can().initializeBackend();
      useCanStore.setState({ nets: [net("a")] });
      await openDialog({ connectedNets: ["a"] });
      answers.install_update = () => {
        answers.get_update_state = new Error("no location");
        listeners.get("went-offline")!({ payload: null });
        return new Error("no space");
      };
      await store().install();
      expect(store().step).toEqual({
        step: "failed",
        during: "install",
        error: "no space",
        netsLost: true,
      });
    });

    test("the release page can be opened", async () => {
      expect(LINKS.releases).toBe("https://github.com/friessssss/bootCAN/releases/latest");
      await store().openReleasePage();
      expect(openUrl.mock.calls).toEqual([[LINKS.releases]]);
      expect(store().linkError).toBeNull();
    });

    test("a release page that can't be opened is shown in the dialog", async () => {
      openUrl.mockRejectedValue("no browser");
      await store().openReleasePage();
      expect(store().linkError).toContain(LINKS.releases);
      expect(can().notice).toBeNull();
      // Gone the next time
      store().openDialog();
      expect(store().linkError).toBeNull();
    });
  });
});
