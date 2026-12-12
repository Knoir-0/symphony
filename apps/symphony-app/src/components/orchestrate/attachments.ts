import type { AttachmentKind } from "../../types";

export const MAX_ATTACHMENTS_PER_TURN = 6;
export const MAX_TEXT_ATTACHMENT_BYTES = 256 * 1024;
export const MAX_MEDIA_ATTACHMENT_BYTES = 10 * 1024 * 1024;
export const ATTACHMENT_DATA_URL_CACHE = new Map<string, string>();

export function classifyClientFile(file: File): AttachmentKind {
  const mime = (file.type || "").toLowerCase();
  if (mime.startsWith("image/")) return "image";
  if (mime.startsWith("audio/")) return "audio";
  const name = file.name.toLowerCase();
  if (
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"].some((ext) =>
      name.endsWith(ext),
    )
  ) {
    return "image";
  }
  if (
    [".wav", ".mp3", ".ogg", ".flac", ".m4a", ".webm"].some((ext) =>
      name.endsWith(ext),
    )
  ) {
    return "audio";
  }
  return "text";
}

export function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () =>
      reject(reader.error ?? new Error("failed to read file"));
    reader.readAsDataURL(file);
  });
}
