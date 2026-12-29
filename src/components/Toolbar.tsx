import { useEffect, useRef } from "react";
import { useShallow } from "zustand/react/shallow";
import { useCanStore, useAnyConnected, type CanState } from "../stores/canStore";
import { useSetupStore } from "../stores/setupStore";
import { useUpdateStore } from "../stores/updateStore";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  PlayIcon,
  PauseIcon,
  TrashIcon,
  ArrowUpTrayIcon,
  RecordIcon,
  StopIcon,
  FolderOpenIcon,
  CheckCircleIcon,
  SaveIcon,
} from "./icons";

type ExportFormat = CanState["exportFormat"];

const EXPORT_FORMATS: { id: ExportFormat; label: string }[] = [
  { id: "mcap", label: "MCAP" },
  { id: "trc", label: "TRC" },
  { id: "csv", label: "CSV" },
];

export const CHECK_SETUP_ID = "check-setup";

export function Toolbar() {
  const {
    isPaused,
    togglePause,
    clearMessages,
    viewMode,
    setViewMode,
    isRecording,
    toggleRecording,
    exportTrace,
    traceFrameCount,
    playbackFrameCount,
    saveProject,
    loadProject,
    setNotice,
    viewTab,
    setViewTab,
  } = useCanStore(
    useShallow((s) => ({
      isPaused: s.isPaused,
      togglePause: s.togglePause,
      clearMessages: s.clearMessages,
      viewMode: s.viewMode,
      setViewMode: s.setViewMode,
      isRecording: s.isRecording,
      toggleRecording: s.toggleRecording,
      exportTrace: s.exportTrace,
      traceFrameCount: s.traceFrameCount,
      playbackFrameCount: s.playbackFrameCount,
      saveProject: s.saveProject,
      loadProject: s.loadProject,
      setNotice: s.setNotice,
      viewTab: s.viewTab,
      setViewTab: s.setViewTab,
    }))
  );
  const anyConnected = useAnyConnected();
  const openSetup = useSetupStore((s) => s.openScreen);
  const exportFormat = useCanStore((s) => s.exportFormat);
  const setExportFormat = useCanStore((s) => s.setExportFormat);

  const handleExport = async () => {
    if (traceFrameCount === 0 && (isRecording || playbackFrameCount === 0)) return;
    const chosen = EXPORT_FORMATS.find((format) => format.id === exportFormat) ?? EXPORT_FORMATS[0];
    try {
      const filePath = await save({
        title: `Export ${chosen.label}`,
        filters: [{ name: chosen.label, extensions: [chosen.id] }],
        defaultPath: `can_trace_${new Date().toISOString().replace(/[:.]/g, "-")}.${chosen.id}`,
      });
      if (!filePath || typeof filePath !== "string") return;
      const path = filePath.toLowerCase().endsWith(`.${chosen.id}`)
        ? filePath
        : `${filePath}.${chosen.id}`;
      await exportTrace(path, chosen.id);
    } catch (error) {
      console.error("Failed to export trace:", error);
    }
  };

  const handleSaveProject = async () => {
    try {
      const filePath = await save({
        title: "Save Project",
        filters: [
          { name: "bootCAN Project", extensions: ["bootcan", "json"] },
          { name: "JSON Files", extensions: ["json"] },
        ],
        defaultPath: "project.bootcan",
      });

      if (filePath && typeof filePath === "string") {
        await saveProject(filePath);
      }
    } catch (error) {
      setNotice({ kind: "error", text: `Couldn't open the save dialog: ${error}` });
    }
  };

  const handleLoadProject = async () => {
    try {
      const filePath = await open({
        title: "Load Project",
        filters: [
          { name: "bootCAN Project", extensions: ["bootcan", "json"] },
          { name: "JSON Files", extensions: ["json"] },
        ],
        multiple: false,
      });

      if (filePath && typeof filePath === "string") {
        await loadProject(filePath);
      }
    } catch (error) {
      setNotice({ kind: "error", text: `Couldn't open the file dialog: ${error}` });
    }
  };

  const tabButton = (active: boolean) =>
    `px-3 py-1 text-sm rounded transition-colors ${
      active
        ? "bg-can-accent-blue text-white"
        : "text-can-text-secondary hover:text-can-text-primary"
    }`;

  // Labels go as the window gets narrower, so that everything fits down to the
  // smallest window (1000 px), also with "Update available" shown.
  return (
    <header className="h-12 px-3 flex items-center gap-2 min-[1200px]:gap-3 bg-can-bg-secondary border-b border-can-border overflow-hidden">
      {/* Left - Logo & Title */}
      <div className="flex items-center gap-2 shrink-0">
        <img src="/can-icon.svg" alt="CAN" className="w-7 h-7" />
        <h1 className="text-lg font-semibold text-can-text-primary hidden min-[1500px]:block">bootCAN</h1>
      </div>

      <div className="w-px h-6 bg-can-border shrink-0" />

      {/* View Tab Toggle */}
      <div className="flex items-center bg-can-bg-tertiary rounded-md p-0.5 shrink-0">
        <button onClick={() => setViewTab("monitor")} className={tabButton(viewTab === "monitor")}>
          Monitor
        </button>
        <button onClick={() => setViewTab("plot")} className={tabButton(viewTab === "plot")}>
          Plot
        </button>
      </div>

      <div className="w-px h-6 bg-can-border shrink-0" />

      {/* Main Controls */}
      <div className="flex items-center gap-1.5 min-w-0">
        <button
          onClick={togglePause}
          className={`btn ${isPaused ? "btn-success" : "btn-secondary"} flex items-center gap-1.5 shrink-0`}
          title="Pause the display. A background trace keeps recording."
        >
          {isPaused ? <PlayIcon className="w-4 h-4" /> : <PauseIcon className="w-4 h-4" />}
          <span className="hidden min-[1200px]:inline">{isPaused ? "Resume" : "Pause"}</span>
        </button>

        <button
          onClick={() => clearMessages().catch(console.error)}
          className="btn btn-secondary flex items-center gap-1.5 shrink-0"
          title="Clear the receive list and the retained trace"
        >
          <TrashIcon className="w-4 h-4" />
          <span className="hidden min-[1200px]:inline">Clear</span>
        </button>

        <button
          onClick={() => toggleRecording().catch(console.error)}
          className={`btn flex items-center gap-1.5 shrink-0 ${
            isRecording ? "btn-danger" : "btn-success"
          }`}
          disabled={!isRecording && !anyConnected}
          title={
            isRecording
              ? "Stop the background trace. Captured frames are kept."
              : "Record bus traffic in the background. Receive and transmit stay open."
          }
        >
          {isRecording ? <StopIcon className="w-4 h-4" /> : <RecordIcon className="w-4 h-4" />}
          <span className="hidden min-[1200px]:inline">{isRecording ? "Stop" : "Record"}</span>
        </button>

        <select
          value={exportFormat}
          onChange={(e) => setExportFormat(e.target.value as ExportFormat)}
          className="select h-8 w-[5.5rem] py-0 text-xs shrink-0"
          title="Export format"
          aria-label="Export format"
        >
          {EXPORT_FORMATS.map((format) => (
            <option key={format.id} value={format.id}>
              {format.label}
            </option>
          ))}
        </select>
        <button
          onClick={() => handleExport().catch(console.error)}
          className="btn btn-secondary flex items-center gap-1.5 shrink-0"
          disabled={traceFrameCount === 0 && (isRecording || playbackFrameCount === 0)}
          title={
            exportFormat === "mcap"
              ? "Export decoded can/Message topics, or can/0x… for unknown IDs"
              : exportFormat === "trc"
                ? "Export a PEAK TRC 2.1 trace"
                : "Export a CSV trace"
          }
        >
          <ArrowUpTrayIcon className="w-4 h-4" />
          <span className="hidden min-[1400px]:inline">Export</span>
        </button>

        {viewTab === "monitor" && (
          <>
            <div className="w-px h-6 bg-can-border mx-1 shrink-0 hidden min-[1500px]:block" />

            {/* Receive view mode */}
            <div className="flex items-center bg-can-bg-tertiary rounded-md p-0.5 shrink-0">
              <button
                onClick={() => setViewMode("monitor")}
                className={tabButton(viewMode === "monitor")}
                title="Aggregated view: one row per message ID"
              >
                Overview
              </button>
              <button
                onClick={() => setViewMode("trace")}
                className={tabButton(viewMode === "trace")}
                title="Chronological view of every frame"
              >
                Trace
              </button>
            </div>

            <div className="w-px h-6 bg-can-border mx-1 shrink-0 hidden min-[1500px]:block" />

            <button
              onClick={handleSaveProject}
              className="btn btn-secondary flex items-center gap-1.5 shrink-0"
              title="Save project (nets, filters, transmit list)"
            >
              <SaveIcon className="w-4 h-4" />
              <span className="hidden min-[1400px]:inline">Save</span>
            </button>

            <button
              onClick={handleLoadProject}
              className="btn btn-secondary flex items-center gap-1.5 shrink-0"
              title="Open project"
            >
              <FolderOpenIcon className="w-4 h-4" />
              <span className="hidden min-[1400px]:inline">Open</span>
            </button>
          </>
        )}
      </div>

      {/* Right - Setup, update & version */}
      <button
        id={CHECK_SETUP_ID}
        onClick={openSetup}
        className="btn btn-secondary flex items-center gap-1.5 ml-auto shrink-0"
        title="Check setup: the CAN driver and adapter"
        aria-label="Check setup"
      >
        <CheckCircleIcon className="w-4 h-4" />
        <span className="hidden min-[1400px]:inline">Check setup</span>
      </button>
      <UpdateButtons />
    </header>
  );
}

/** "Update available" if there is one, and the version, which looks for one. */
function UpdateButtons() {
  const update = useUpdateStore((s) => s.update);
  const checking = useUpdateStore((s) => s.checking);
  const dialogOpen = useUpdateStore((s) => s.open);
  const openDialog = useUpdateStore((s) => s.openDialog);
  const checkNow = useUpdateStore((s) => s.checkNow);
  const button = useRef<HTMLButtonElement>(null);

  // Closing the dialog brings the keyboard back here.
  const wasOpen = useRef(false);
  useEffect(() => {
    if (wasOpen.current && !dialogOpen) button.current?.focus();
    wasOpen.current = dialogOpen;
  }, [dialogOpen]);

  return (
    <>
      {update && (
        <button
          ref={button}
          onClick={openDialog}
          className="btn btn-primary shrink-0"
          title={`bootCAN ${update.version} is available`}
        >
          Update available
        </button>
      )}
      <button
        onClick={checkNow}
        className="rounded-sm text-xs text-can-text-secondary hover:text-can-text-primary shrink-0 focus:outline-none focus-visible:ring-2 focus-visible:ring-can-accent-blue"
        title="Check for updates"
        aria-label={`v${__APP_VERSION__}, check for updates`}
      >
        {checking ? "Checking…" : `v${__APP_VERSION__}`}
      </button>
      <span role="status" className="sr-only">
        {checking ? "Checking for updates…" : ""}
      </span>
    </>
  );
}

