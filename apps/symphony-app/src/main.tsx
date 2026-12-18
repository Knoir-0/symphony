import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ToastProvider } from "./components/ui/Toast";
import "./index.css";

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

document.addEventListener("contextmenu", (event) => {
  const target = event.target;
  const element =
    target instanceof Element
      ? target
      : target instanceof Node
        ? target.parentElement
        : null;

  if (
    element instanceof HTMLTextAreaElement ||
    (element instanceof HTMLInputElement &&
      !NON_TEXT_INPUT_TYPES.has(element.type)) ||
    (element instanceof HTMLElement && element.isContentEditable)
  ) {
    return;
  }

  const selection = window.getSelection();
  if (
    selection &&
    !selection.isCollapsed &&
    selection.toString().length > 0 &&
    target instanceof Node &&
    selection.containsNode(target, true)
  ) {
    return;
  }

  event.preventDefault();
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ToastProvider>
      <App />
    </ToastProvider>
  </React.StrictMode>,
);
