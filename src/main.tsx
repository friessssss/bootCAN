import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { isReloadKey, isTextField } from "./keyboard";
import "./index.css";

// Reloading disconnects every net and loses what isn't saved, so in a release
// it can't happen by accident. While developing it is useful.
if (import.meta.env.PROD) {
  window.addEventListener("keydown", (e) => isReloadKey(e) && e.preventDefault(), true);
  // Its menu has Reload.
  window.addEventListener("contextmenu", (e) => {
    if (!(e.target instanceof HTMLElement && isTextField(e.target))) e.preventDefault();
  });
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>
);
