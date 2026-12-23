import { useEffect, useState } from "react";
import { FileAudio, FileText, Image as ImageIcon } from "lucide-react";
import type { ChatAttachment } from "../../types";
import { formatBytes, getAttachmentBlob } from "../../api";
import { ATTACHMENT_DATA_URL_CACHE } from "./attachments";

export function PersistedAttachmentChip({
  attachment,
}: {
  attachment: ChatAttachment;
}) {
  const [dataUrl, setDataUrl] = useState<string | null>(() =>
    attachment.sha256
      ? (ATTACHMENT_DATA_URL_CACHE.get(attachment.sha256) ?? null)
      : null,
  );

  useEffect(() => {
    if (attachment.kind !== "image" || !attachment.sha256 || dataUrl) return;
    let cancelled = false;
    void getAttachmentBlob(attachment.sha256).then((b64) => {
      if (cancelled || !b64) return;
      const url = `data:${attachment.mime_type || "image/png"};base64,${b64}`;
      ATTACHMENT_DATA_URL_CACHE.set(attachment.sha256, url);
      setDataUrl(url);
    });
    return () => {
      cancelled = true;
    };
  }, [attachment.kind, attachment.mime_type, attachment.sha256, dataUrl]);

  if (attachment.kind === "image") {
    return (
      <div
        title={`${attachment.filename} (${formatBytes(attachment.size_bytes)})`}
        className="relative rounded-lg overflow-hidden border border-zinc-800 bg-zinc-900/85 flex items-center gap-1.5"
      >
        {dataUrl ? (
          <img
            src={dataUrl}
            alt={attachment.filename}
            className="h-16 w-16 object-cover"
          />
        ) : (
          <div className="px-2 py-1.5 inline-flex items-center gap-1.5 text-[0.6875rem] text-zinc-200">
            <ImageIcon className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
            <span className="truncate max-w-[140px]">{attachment.filename}</span>
          </div>
        )}
      </div>
    );
  }

  return (
    <div
      title={`${attachment.filename} (${formatBytes(attachment.size_bytes)})`}
      className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900/85 text-[0.6875rem] text-zinc-200 max-w-[200px]"
    >
      {attachment.kind === "audio" ? (
        <FileAudio className="h-3.5 w-3.5 text-emerald-300 shrink-0" aria-hidden="true" />
      ) : (
        <FileText className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
      )}
      <span className="truncate">{attachment.filename}</span>
      <span className="text-[0.625rem] text-zinc-400 font-mono shrink-0">
        {formatBytes(attachment.size_bytes)}
      </span>
    </div>
  );
}
