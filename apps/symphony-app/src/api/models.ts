import { invoke } from "@tauri-apps/api/core";
import type {
  CustomModelDownloadRequest,
  DownloadProgress,
  InferenceEngineConfig,
  InstalledModel,
  KvCacheQuant,
  LlamaServerSource,
  ModelInferenceOverride,
  ModelsInventorySnapshot,
  SupervisorStatus,
} from "../types";
import { isTauriRuntime } from "./core";
import { FALLBACK_INVENTORY } from "./mocks";

export async function fetchModelsInventory(): Promise<ModelsInventorySnapshot> {
  if (!isTauriRuntime()) return FALLBACK_INVENTORY;
  return invoke<ModelsInventorySnapshot>("get_models_inventory");
}

export async function startCatalogDownload(
  modelId: string,
): Promise<DownloadProgress> {
  return invoke<DownloadProgress>("start_catalog_model_download", {
    modelId,
  });
}

export async function startCustomDownload(
  req: CustomModelDownloadRequest,
): Promise<DownloadProgress> {
  return invoke<DownloadProgress>("start_custom_model_download", { req });
}

export async function startCustomCatalogDownload(
  entryId: string,
): Promise<DownloadProgress> {
  return invoke<DownloadProgress>("start_custom_catalog_download", {
    entryId,
  });
}

export async function deleteCustomCatalogEntry(
  entryId: string,
): Promise<boolean> {
  return invoke<boolean>("delete_custom_catalog_entry", { entryId });
}

export async function cancelModelDownload(modelId: string): Promise<boolean> {
  return invoke<boolean>("cancel_model_download", { modelId });
}

export async function importLocalGguf(
  path: string,
  displayName?: string,
): Promise<InstalledModel> {
  return invoke<InstalledModel>("import_local_gguf", {
    path,
    displayName: displayName || null,
  });
}

export async function pickLocalModelFile(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_local_model_file");
}

export async function deleteInstalledModel(modelId: string): Promise<boolean> {
  return invoke<boolean>("delete_installed_model", { modelId });
}

export async function loadLocalModel(
  modelId: string,
  contextLength?: number,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("load_local_model", {
    modelId,
    contextLength: contextLength ?? null,
  });
}

export async function unloadLocalModel(): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("unload_local_model");
}

export async function updateInferenceSettings(
  contextLengthOverride: number | null,
  kvCacheQuant: KvCacheQuant,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("update_inference_settings", {
    contextLengthOverride,
    kvCacheQuant,
  });
}

export async function setModelContextOverride(
  modelId: string,
  contextLength: number | null,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("set_model_context_override", {
    modelId,
    contextLength,
  });
}

export async function updateEngineConfig(
  engine: InferenceEngineConfig,
  llamaServerSource?: LlamaServerSource | null,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("update_engine_config", {
    engine,
    llamaServerSource: llamaServerSource ?? null,
  });
}

export async function setModelInferenceOverride(
  modelId: string,
  overrideCfg: ModelInferenceOverride | null,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("set_model_inference_override", {
    modelId,
    overrideCfg,
  });
}

