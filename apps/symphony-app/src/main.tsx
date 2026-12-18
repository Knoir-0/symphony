import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ContextMenuProvider } from "./components/ui/ContextMenu";
import { ToastProvider } from "./components/ui/Toast";
import "./index.css";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ToastProvider>
      <ContextMenuProvider>
        <App />
      </ContextMenuProvider>
    </ToastProvider>
  </React.StrictMode>,
);
