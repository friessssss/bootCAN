import { Component, type ErrorInfo, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../stores/canStore";

type Stopping = "stopping" | "stopped" | { failure: string };

interface State {
  error: unknown;
  failed: boolean;
  stopping: Stopping;
}

/**
 * Shown instead of a page that can't be drawn. Without the page, nobody could
 * stop the cyclic messages, so everything goes offline at once.
 */
export class ErrorBoundary extends Component<{ children: ReactNode }, State> {
  state: State = { error: null, failed: false, stopping: "stopping" };

  static getDerivedStateFromError(error: unknown): State {
    return { error, failed: true, stopping: "stopping" };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    console.error("The page failed:", error, info.componentStack);
    invoke("go_offline").then(
      () => this.setState({ stopping: "stopped" }),
      (failure) => this.setState({ stopping: { failure: errorText(failure) } })
    );
  }

  render() {
    const { error, failed, stopping } = this.state;
    if (!failed) return this.props.children;
    return (
      <main
        role="alert"
        className="h-screen flex flex-col items-center justify-center gap-4 p-8 bg-can-bg-primary text-sm text-can-text-primary"
      >
        <h1 className="text-xl font-semibold">Something went wrong</h1>
        <p>
          {stopping === "stopping" && "Disconnecting your nets…"}
          {stopping === "stopped" &&
            "bootCAN stopped sending and disconnected your nets. Nothing you defined is lost."}
          {typeof stopping === "object" &&
            `Your nets may still be connected and sending. Unplug the adapter or close bootCAN. (${stopping.failure})`}
        </p>
        <p className="selectable max-w-2xl max-h-32 overflow-y-auto break-words text-can-text-secondary">
          {errorText(error)}
        </p>
        <button
          onClick={() => this.setState({ failed: false, error: null })}
          disabled={stopping === "stopping"}
          className="btn btn-primary"
        >
          Try again
        </button>
      </main>
    );
  }
}
