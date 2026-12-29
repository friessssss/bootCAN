import { useCanStore } from "../stores/canStore";
import { useSetupStore } from "../stores/setupStore";
import { XMarkIcon } from "./icons";

/** Shows the current notice until it is dismissed. */
export function NoticeBar() {
  const notice = useCanStore((s) => s.notice);
  const setNotice = useCanStore((s) => s.setNotice);
  const openScreen = useSetupStore((s) => s.openScreen);
  if (!notice) return null;

  const isError = notice.kind === "error";
  return (
    <div
      role={isError ? "alert" : "status"}
      className={`px-3 py-2 flex items-start gap-3 shrink-0 border-b text-sm text-can-text-primary ${
        isError
          ? "bg-can-accent-red/10 border-can-accent-red/40"
          : "bg-can-accent-blue/10 border-can-accent-blue/40"
      }`}
    >
      <span className="selectable flex-1 min-w-0 max-h-32 overflow-y-auto whitespace-pre-line break-words">
        {notice.text}
      </span>
      {notice.action === "checkSetup" && (
        <button onClick={openScreen} className="btn btn-secondary py-0.5 text-xs shrink-0">
          Check setup
        </button>
      )}
      <button
        onClick={() => setNotice(null)}
        className="p-0.5 shrink-0 text-can-text-secondary hover:text-can-text-primary"
        title="Dismiss"
        aria-label="Dismiss"
      >
        <XMarkIcon className="w-4 h-4" />
      </button>
    </div>
  );
}
