import { useEffect, useRef, useState } from "react";
import { useCanStore } from "../stores/canStore";
import {
  LINKS,
  setupDetails,
  setupView,
  useSetupStore,
  type RowView,
  type SetupView,
} from "../stores/setupStore";
import { BITRATES } from "./NetManager";

const HEADINGS: Record<string, string> = {
  macos: "Set up this Mac for CAN",
  windows: "Set up this PC for CAN",
};
const DEFAULT_BITRATE = 500_000;
const WINGET_COMMAND = "winget install PEAKSystem.PEAKDrivers";

/** Checks the driver and adapter live, and fixes what bootCAN can fix. */
export function SetupScreen() {
  const status = useSetupStore((s) => s.status);
  const checkError = useSetupStore((s) => s.checkError);
  const installState = useSetupStore((s) => s.installState);
  const adapterSeenForMs = useSetupStore((s) => s.adapterSeenForMs);
  const watch = useSetupStore((s) => s.watch);
  const finish = useSetupStore((s) => s.finish);
  const createFirstNet = useSetupStore((s) => s.createFirstNet);
  const license = useSetupStore((s) => s.license);
  const hasNets = useCanStore((s) => s.nets.length > 0);
  const [bitrate, setBitrate] = useState(DEFAULT_BITRATE);
  const heading = useRef<HTMLHeadingElement>(null);

  useEffect(() => watch(), [watch]);
  // Keyboard and screen reader begin here
  useEffect(() => heading.current?.focus(), []);

  const view = status && setupView(status, installState, adapterSeenForMs, hasNets);
  const canCreateNet = view?.primary === "createNet";
  const leaveIsPrimary = view?.primary === "start" || view?.primary === "continue";

  return (
    <main className="flex-1 overflow-y-auto">
      <div className="max-w-2xl mx-auto px-6 py-8 space-y-5">
        <h1
          ref={heading}
          tabIndex={-1}
          className="text-xl font-semibold text-can-text-primary focus:outline-none"
        >
          {HEADINGS[status?.platform ?? ""] ?? "Set up this computer for CAN"}
        </h1>

        {checkError && (
          <p role="alert" className="selectable text-sm text-can-text-primary break-words">
            <span className="text-can-accent-red font-semibold">Couldn't check the setup: </span>
            {checkError}
            <span className="block text-can-text-secondary">
              bootCAN keeps trying. You can also continue without it.
            </span>
          </p>
        )}

        {view ? (
          <div className="panel divide-y divide-can-border">
            <DriverRow view={view} />
            <Row name="Adapter" row={view.adapter} />
          </div>
        ) : (
          !checkError && (
            <p role="status" className="text-sm text-can-text-secondary">
              Checking…
            </p>
          )
        )}

        {view && view.notes.length > 0 && (
          <ul className="list-disc pl-5 space-y-1 text-sm text-can-text-secondary">
            {view.notes.map((note) => (
              <li key={note}>{note}</li>
            ))}
          </ul>
        )}

        {canCreateNet && (
          <p className="text-sm text-can-text-secondary">
            A net is a CAN bus you work with. Choose the bitrate that bus uses. bootCAN connects only
            when you click Connect.
          </p>
        )}

        <div className="flex flex-wrap items-center gap-3">
          {canCreateNet && (
            <>
              <label className="flex items-center gap-2 text-sm text-can-text-secondary">
                Bitrate
                <select
                  value={bitrate}
                  onChange={(e) => setBitrate(Number(e.target.value))}
                  className="select"
                >
                  {BITRATES.map(({ value, label }) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
              <button onClick={() => createFirstNet(bitrate)} className="btn btn-primary">
                Create your first net
              </button>
            </>
          )}
          <button
            onClick={() => finish()}
            className={`btn ${leaveIsPrimary ? "btn-primary" : "btn-secondary"}`}
          >
            {view?.leaveLabel ?? "Continue"}
          </button>
        </div>

        {license && <License text={license} />}

        <footer className="pt-4 border-t border-can-border space-y-2 text-xs text-can-text-secondary">
          <p>
            Driver licenses: <MacLicenseLink>UV Software (Mac)</MacLicenseLink>,{" "}
            <Link to="peakLicense">PEAK-System (Windows)</Link>. bootCAN is not affiliated with
            PEAK-System, UV Software or MacCAN.
          </p>
          <CopyButton
            label="Copy details"
            text={() => setupDetails(status, installState, checkError)}
          />
        </footer>
      </div>
    </main>
  );
}

const SYMBOLS: Record<RowView["tone"], { symbol: string; color: string }> = {
  ok: { symbol: "✓", color: "text-can-accent-green" },
  attention: { symbol: "!", color: "text-can-accent-yellow" },
  busy: { symbol: "…", color: "text-can-accent-blue" },
  none: { symbol: "–", color: "text-can-text-secondary" },
};

interface RowProps {
  name: string;
  row: RowView;
  sectionRef?: React.Ref<HTMLElement>;
  children?: React.ReactNode;
}

function Row({ name, row, sectionRef, children }: RowProps) {
  const { symbol, color } = SYMBOLS[row.tone];
  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-label={name}
      className="flex gap-3 p-4 text-sm focus:outline-none"
    >
      <span aria-hidden className={`w-4 shrink-0 text-center font-bold ${color}`}>
        {symbol}
      </span>
      <h2 className="w-16 shrink-0 font-semibold text-can-text-primary">{name}</h2>
      <div className="flex-1 min-w-0 space-y-1.5 text-can-text-secondary">
        <p role="status" className="font-medium text-can-text-primary">
          {row.title}
        </p>
        {row.problem && (
          <p role="alert" className="selectable break-words text-can-text-primary">
            {row.problem}
          </p>
        )}
        {row.lines.map((line) => (
          <p key={line}>{line}</p>
        ))}
        {row.detail && (
          <p className="selectable max-h-24 overflow-y-auto break-words text-xs">
            Reason: {row.detail}
          </p>
        )}
        {children}
      </div>
    </section>
  );
}

function DriverRow({ view }: { view: SetupView }) {
  const status = useSetupStore((s) => s.status);
  const install = useSetupStore((s) => s.installState);
  const startInstall = useSetupStore((s) => s.install);
  const cancelInstall = useSetupStore((s) => s.cancelInstall);
  const openLink = useSetupStore((s) => s.openLink);
  const { progress, driverActions } = view;
  const canInstall = driverActions.some(({ action }) => action === "install");
  const cancelling = install.step === "running" && install.cancelling;

  // The buttons here come and go. Keeping the focus in the row makes the next
  // one a single Tab away.
  const section = useRef<HTMLElement>(null);
  const keepFocus = (action: () => void) => {
    section.current?.focus();
    action();
  };

  return (
    <Row name="Driver" row={view.driver} sectionRef={section}>
      {progress && (
        <div className="flex items-center gap-3 pt-1">
          <div
            role="progressbar"
            aria-label="Driver install"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={progress.percent ?? undefined}
            className="flex-1 h-1.5 rounded overflow-hidden bg-can-bg-primary"
          >
            <div
              className={`h-full bg-can-accent-blue ${progress.percent === null ? "animate-pulse" : ""}`}
              style={{ width: `${progress.percent ?? 100}%` }}
            />
          </div>
          {progress.text && <span className="tabular-nums shrink-0">{progress.text}</span>}
          {(progress.canCancel || cancelling) && (
            <button
              onClick={() => keepFocus(cancelInstall)}
              disabled={cancelling}
              className="btn btn-secondary"
            >
              {cancelling ? "Cancelling…" : "Cancel"}
            </button>
          )}
        </div>
      )}
      {driverActions.length > 0 && (
        <div className="flex flex-wrap items-center gap-3 pt-1">
          {driverActions.map(({ action, label }) => (
            <button
              key={action}
              onClick={() =>
                action === "install" ? keepFocus(startInstall) : openLink("peakDrivers")
              }
              className={`btn ${action === view.primary ? "btn-primary" : "btn-secondary"}`}
            >
              {label}
            </button>
          ))}
          {canInstall && (
            <span className="text-xs">
              Installing means you accept{" "}
              {status?.platform === "macos" ? (
                <MacLicenseLink>this license</MacLicenseLink>
              ) : (
                <Link to="peakLicense">this license</Link>
              )}
              .
            </span>
          )}
        </div>
      )}
      {view.itHelp && (
        <div className="pt-2 text-xs space-y-1.5">
          <p>
            On a company PC, your IT department may have to do this. Send them{" "}
            <Link to="peakDrivers">PEAK's download page</Link> or this command:
          </p>
          <p className="flex flex-wrap items-center gap-2">
            <code className="selectable px-2 py-1 rounded bg-can-bg-primary font-mono text-can-text-primary">
              {WINGET_COMMAND}
            </code>
            <CopyButton label="Copy command" text={() => WINGET_COMMAND} />
          </p>
        </div>
      )}
    </Row>
  );
}

const LINK_STYLE =
  "rounded-sm text-can-accent-blue underline focus:outline-none focus-visible:ring-2 focus-visible:ring-can-accent-blue";

interface LinkProps {
  to: keyof typeof LINKS;
  /** Opens it instead, for a place that shows a failure itself. */
  open?: () => void;
  children: React.ReactNode;
}

/** Opens in the browser. A normal link would replace the app's own window. */
export function Link({ to, open, children }: LinkProps) {
  const openLink = useSetupStore((s) => s.openLink);
  return (
    <button
      role="link"
      onClick={open ?? (() => openLink(to))}
      title={LINKS[to]}
      className={LINK_STYLE}
    >
      {children}
    </button>
  );
}

function MacLicenseLink({ children }: { children: React.ReactNode }) {
  const showMacLicense = useSetupStore((s) => s.showMacLicense);
  return (
    <button onClick={showMacLicense} className={LINK_STYLE}>
      {children}
    </button>
  );
}

function License({ text }: { text: string }) {
  const hideLicense = useSetupStore((s) => s.hideLicense);
  const region = useRef<HTMLElement>(null);
  useEffect(() => region.current?.focus(), []);
  return (
    <section
      ref={region}
      tabIndex={-1}
      aria-label="License of the Mac driver"
      className="panel p-4 space-y-3 focus:outline-none"
    >
      <pre
        tabIndex={0}
        className="selectable max-h-72 overflow-y-auto whitespace-pre-wrap break-words font-mono text-xs text-can-text-primary"
      >
        {text}
      </pre>
      <button onClick={hideLicense} className="btn btn-secondary">
        Close license
      </button>
    </section>
  );
}

async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Not every webview has or allows the clipboard API.
    const focused = document.activeElement;
    const field = document.createElement("textarea");
    field.value = text;
    field.className = "selectable fixed opacity-0";
    document.body.append(field);
    field.select();
    const copied = document.execCommand("copy");
    field.remove();
    if (focused instanceof HTMLElement) focused.focus();
    if (!copied) throw new Error("the clipboard can't be used");
  }
}

function CopyButton({ label, text }: { label: string; text: () => string }) {
  const [result, setResult] = useState("");
  const copy = async () => {
    try {
      await copyText(text());
      setResult("Copied");
    } catch (error) {
      console.error("Failed to copy:", error);
      setResult("Couldn't copy");
    }
  };
  return (
    <span className="inline-flex items-center gap-2">
      <button onClick={copy} className="btn btn-secondary py-1 text-xs">
        {label}
      </button>
      <span role="status">{result}</span>
    </span>
  );
}
