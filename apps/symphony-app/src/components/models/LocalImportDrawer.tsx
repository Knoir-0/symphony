import { useEffect, type FormEvent } from "react";
import { Download, FolderOpen, Loader2, X } from "lucide-react";
import { SegmentedControl } from "../ui/SegmentedControl";

export interface LocalImportDrawerProps {
  open: boolean;
  tab: "url" | "file";
  isAndroid: boolean;
  isModelBusy: string | null;
  customUrl: string;
  customName: string;
  customSha256: string;
  localGgufPath: string;
  onSetTab: (tab: "url" | "file") => void;
  onSetCustomUrl: (value: string) => void;
  onSetCustomName: (value: string) => void;
  onSetCustomSha256: (value: string) => void;
  onSetLocalGgufPath: (value: string) => void;
  onCustomDownload: (e: FormEvent) => Promise<boolean>;
  onImportLocal: (e: FormEvent) => Promise<boolean>;
  onPickAndImportLocal: () => Promise<boolean>;
  onClose: () => void;
}

export function LocalImportDrawer({
  open,
  tab,
  isAndroid,
  isModelBusy,
  customUrl,
  customName,
  customSha256,
  localGgufPath,
  onSetTab,
  onSetCustomUrl,
  onSetCustomName,
  onSetCustomSha256,
  onSetLocalGgufPath,
  onCustomDownload,
  onImportLocal,
  onPickAndImportLocal,
  onClose,
}: LocalImportDrawerProps) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="local-import-drawer-title"
      className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="w-full md:max-w-md bg-zinc-900 border-t md:border-t-0 md:border-l border-zinc-800 rounded-t-3xl md:rounded-none max-h-[88dvh] md:max-h-none md:h-full flex flex-col shadow-2xl overflow-hidden safe-bottom">
        {/* Mobile grab handle */}
        <div className="md:hidden pt-2.5 pb-1 flex justify-center shrink-0">
          <div className="w-10 h-1 rounded-full bg-zinc-700" />
        </div>

        <div className="px-5 py-3.5 md:py-4 border-b border-zinc-800/80 flex items-center justify-between gap-3 shrink-0">
          <div>
            <h3
              id="local-import-drawer-title"
              className="text-sm font-semibold text-zinc-100"
            >
              {isAndroid ? "Add Local LiteRT-LM Model" : "Add Local GGUF Model"}
            </h3>
            <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
              Verified by SHA-256 and cached for your LAN mesh.
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close drawer"
            className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 flex items-center justify-center transition"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        <div className="p-5 space-y-4 overflow-y-auto flex-1">
          <SegmentedControl
            ariaLabel="Local model import method"
            value={tab}
            onChange={onSetTab}
            options={[
              { value: "file", label: "Local File" },
              { value: "url", label: "Custom URL" },
            ]}
          />

          {tab === "url" ? (
            <form
              onSubmit={(e) => {
                void onCustomDownload(e).then((ok) => {
                  if (ok) onClose();
                });
              }}
              className="space-y-3"
            >
              <p className="text-xs text-zinc-400">
                {isAndroid
                  ? "Paste any .litertlm or .task URL. Symphony checks paired LAN peers by SHA-256 first."
                  : "Paste any Hugging Face .gguf URL. Symphony checks paired LAN peers by SHA-256 first."}
              </p>

              <div className="space-y-1.5">
                <label
                  htmlFor="custom-model-url"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Download URL
                </label>
                <input
                  id="custom-model-url"
                  type="url"
                  required
                  value={customUrl}
                  onChange={(e) => onSetCustomUrl(e.target.value)}
                  placeholder={
                    isAndroid
                      ? "https://huggingface.co/litert-community/.../resolve/main/model.litertlm"
                      : "https://huggingface.co/.../resolve/main/model.gguf"
                  }
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="custom-model-name"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Display Name (optional)
                </label>
                <input
                  id="custom-model-name"
                  type="text"
                  value={customName}
                  onChange={(e) => onSetCustomName(e.target.value)}
                  placeholder="e.g. Qwen3 14B Q4_K_M"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="custom-model-sha"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Expected SHA-256 (auto if blank)
                </label>
                <input
                  id="custom-model-sha"
                  type="text"
                  value={customSha256}
                  onChange={(e) => onSetCustomSha256(e.target.value)}
                  placeholder="Optional hex digest"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <button
                type="submit"
                disabled={isModelBusy === "__custom_dl__"}
                className="w-full inline-flex items-center justify-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isModelBusy === "__custom_dl__" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <Download className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {isAndroid
                  ? "Verify & Download Model"
                  : "Verify & Download GGUF"}
              </button>
            </form>
          ) : isAndroid ? (
            <div className="space-y-3">
              <p className="text-xs text-zinc-400">
                Pick a <span className="font-mono">.litertlm</span> or{" "}
                <span className="font-mono">.task</span> file from device
                storage. Selected files are copied into app storage and verified
                by SHA-256.
              </p>
              <button
                type="button"
                disabled={isModelBusy === "__import__"}
                onClick={() => {
                  void onPickAndImportLocal().then((ok) => {
                    if (ok) onClose();
                  });
                }}
                className="w-full inline-flex items-center justify-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isModelBusy === "__import__" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {isModelBusy === "__import__"
                  ? "Copying & Hashing…"
                  : "Choose .litertlm / .task File"}
              </button>
            </div>
          ) : (
            <form
              onSubmit={(e) => {
                void onImportLocal(e).then((ok) => {
                  if (ok) onClose();
                });
              }}
              className="space-y-3"
            >
              <p className="text-xs text-zinc-400">
                Register an existing <span className="font-mono">.gguf</span>{" "}
                file on disk and share its SHA-256 with your paired LAN mesh.
              </p>
              <div className="space-y-1.5">
                <label
                  htmlFor="local-gguf-path"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Local GGUF File Path
                </label>
                <input
                  id="local-gguf-path"
                  type="text"
                  required
                  value={localGgufPath}
                  onChange={(e) => onSetLocalGgufPath(e.target.value)}
                  placeholder="/Users/you/Models/qwen2.5-coder-7b-q4_k_m.gguf"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
              <button
                type="submit"
                disabled={isModelBusy === "__import__"}
                className="w-full inline-flex items-center justify-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isModelBusy === "__import__" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                Hash &amp; Register
              </button>
            </form>
          )}
        </div>
      </div>
    </div>
  );
}
