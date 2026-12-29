import { useEffect, useRef } from "react";
import { useCanStore, useNetName } from "../stores/canStore";
import { downloadProgress } from "../stores/setupStore";
import { mayLoseWork, shownStateError, updateView, useUpdateStore } from "../stores/updateStore";
import { Link } from "./SetupScreen";

/** Offers the update that was found. Shown while the update store says so. */
export function UpdateDialog() {
  const update = useUpdateStore((s) => s.update);
  const state = useUpdateStore((s) => s.state);
  const step = useUpdateStore((s) => s.step);
  const stateError = useUpdateStore((s) => shownStateError(s.stateError, s.step));
  const linkError = useUpdateStore((s) => s.linkError);
  const openReleasePage = useUpdateStore((s) => s.openReleasePage);
  const unsaved = useCanStore(mayLoseWork);
  const watch = useUpdateStore((s) => s.watch);
  const install = useUpdateStore((s) => s.install);
  const closeDialog = useUpdateStore((s) => s.closeDialog);
  const netName = useNetName();
  const dialog = useRef<HTMLDivElement>(null);

  useEffect(() => watch(), [watch]);

  // On the window, because a button that gets disabled loses the focus.
  useEffect(() => {
    dialog.current?.focus();
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        closeDialog();
      } else if (e.key === "Tab" && dialog.current) {
        e.preventDefault();
        moveFocus(dialog.current, e.shiftKey ? -1 : 1);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [closeDialog]);

  if (!update) return null;

  const { button, disabled, warnings } = updateView(
    state && { ...state, connectedNets: state.connectedNets.map(netName) },
    update,
    step,
    unsaved
  );
  const installing = step.step === "installing";
  const progress =
    step.step === "downloading" && step.progress ? downloadProgress(step.progress) : null;

  let status = "";
  if (installing) status = "Installing… bootCAN closes and starts again by itself.";
  else if (step.step === "downloading") {
    status = step.thenInstall
      ? "Downloading… bootCAN then installs the update and restarts."
      : "Downloading… Nothing is installed until you click the button again.";
  } else if (!state && !stateError) status = "Checking…";

  return (
    <div className="fixed inset-0 z-50 bg-black/60 flex items-center justify-center">
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby="update-title"
        tabIndex={-1}
        className="bg-can-bg-secondary border border-can-border rounded-lg shadow-2xl w-[520px] max-h-[85vh] flex flex-col text-sm text-can-text-secondary focus:outline-none"
      >
        <div className="p-4 space-y-3 overflow-y-auto">
          <h2 id="update-title" className="text-base font-semibold text-can-text-primary">
            bootCAN {update.version} is available
          </h2>
          <p>You have version {__APP_VERSION__}.</p>

          {update.notes && (
            <div
              role="region"
              aria-label="Release notes"
              tabIndex={0}
              className="selectable max-h-48 overflow-y-auto p-3 rounded-md bg-can-bg-primary whitespace-pre-line break-words focus:outline-none focus-visible:ring-2 focus-visible:ring-can-accent-blue"
            >
              {update.notes}
            </div>
          )}

          <div role="status" className="space-y-1.5">
            {warnings.map((warning) => (
              <p key={warning} className="flex gap-2 text-can-text-primary">
                <span aria-hidden className="font-bold text-can-accent-yellow">
                  !
                </span>
                <span className="min-w-0 break-words">{warning}</span>
              </p>
            ))}
            {status && <p>{status}</p>}
          </div>

          {step.step === "downloading" && (
            <div className="flex items-center gap-3">
              <div
                role="progressbar"
                aria-label="Update download"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={progress?.percent ?? undefined}
                className="flex-1 h-1.5 rounded overflow-hidden bg-can-bg-primary"
              >
                <div
                  className={`h-full bg-can-accent-blue ${progress?.percent == null ? "animate-pulse" : ""}`}
                  style={{ width: `${progress?.percent ?? 100}%` }}
                />
              </div>
              {progress && <span className="tabular-nums shrink-0">{progress.text}</span>}
            </div>
          )}

          {stateError && (
            <p role="alert" className="selectable break-words text-can-text-primary">
              Couldn't check whether bootCAN can be updated now: {stateError}
            </p>
          )}
          {step.step === "failed" && (
            <div className="space-y-1.5">
              <div role="alert" className="selectable break-words text-can-text-primary">
                <p>{step.error}</p>
                {step.netsLost && <p>Your nets were disconnected. Connect them again yourself.</p>}
              </div>
              <p>
                You still have version {__APP_VERSION__}. You can also get the new one from the{" "}
                <Link to="releases" open={openReleasePage}>
                  release page
                </Link>
                .
              </p>
              {linkError && (
                <p role="alert" className="selectable break-words text-can-text-primary">
                  {linkError}
                </p>
              )}
            </div>
          )}
        </div>

        <div className="px-4 py-3 flex justify-end gap-3 border-t border-can-border shrink-0">
          <button onClick={closeDialog} disabled={installing} className="btn btn-secondary">
            Later
          </button>
          <button
            onClick={() => {
              dialog.current?.focus();
              install();
            }}
            disabled={disabled}
            className="btn btn-primary"
          >
            {button}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Moves to the next control in the dialog, and around at its ends. Not left to
 * the browser, because on a Mac Tab can skip buttons and leave the dialog.
 */
function moveFocus(dialog: HTMLElement, direction: 1 | -1) {
  const controls = [
    ...dialog.querySelectorAll<HTMLElement>('button:not([disabled]), [tabindex="0"]'),
  ];
  const current = controls.indexOf(document.activeElement as HTMLElement);
  const next = current === -1 && direction === -1 ? controls.length - 1 : current + direction;
  controls[(next + controls.length) % controls.length]?.focus();
}
