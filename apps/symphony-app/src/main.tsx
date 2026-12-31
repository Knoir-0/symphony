import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ContextMenuProvider } from "./components/ui/ContextMenu";
import { ToastProvider } from "./components/ui/Toast";
import "./index.css";

function dismissLaunchSplash(): void {
  const splash = document.getElementById("symphony-launch-splash");
  if (!splash) return;

  const prefersReducedMotion =
    document.documentElement.dataset.reducedMotion === "true" ||
    window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

  const remove = () => {
    splash.remove();
  };

  if (prefersReducedMotion) {
    requestAnimationFrame(remove);
    return;
  }

  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      splash.classList.add("is-fading");
      splash.addEventListener("transitionend", remove, { once: true });
      window.setTimeout(remove, 320);
    });
  });
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ToastProvider>
      <ContextMenuProvider>
        <App />
      </ContextMenuProvider>
    </ToastProvider>
  </React.StrictMode>,
);

dismissLaunchSplash();
