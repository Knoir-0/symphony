import { useState, type FormEvent } from "react";
import {
  deleteCustomCatalogEntry,
  deleteInstalledModel,
  importLocalGguf,
  loadLocalModel,
  pickLocalModelFile,
  setModelContextOverride,
  setModelInferenceOverride,
  startCatalogDownload,
  startCustomCatalogDownload,
  startCustomDownload,
  unloadLocalModel,
  updateEngineConfig,
  updateInferenceSettings,
} from "../api";
import type {
  InferenceEngineConfig,
  KvCacheQuant,
  LlamaServerSource,
  ModelInferenceOverride,
} from "../types";

export interface UseModelsControlParams {
  selectedModelId: string;
  setSelectedModelId: (modelId: string) => void;
  setBannerError: (err: string | null) => void;
  refreshAll: () => Promise<void>;
}

export function useModelsControl({
  selectedModelId,
  setSelectedModelId,
  setBannerError,
  refreshAll,
}: UseModelsControlParams) {
  const [isModelBusy, setIsModelBusy] = useState<string | null>(null);
  const [customUrl, setCustomUrl] = useState("");
  const [customName, setCustomName] = useState("");
  const [customSha256, setCustomSha256] = useState("");
  const [localGgufPath, setLocalGgufPath] = useState("");

  async function handleLoadModel(modelId: string) {
    setBannerError(null);
    setIsModelBusy(modelId);
    try {
      await loadLocalModel(modelId);
      setSelectedModelId(modelId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleUnloadModel() {
    setBannerError(null);
    setIsModelBusy("__unload__");
    try {
      await unloadLocalModel();
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleUpdateInferenceSettings(
    contextLengthOverride: number | null,
    kvCacheQuant: KvCacheQuant,
  ) {
    setBannerError(null);
    setIsModelBusy("__settings__");
    try {
      await updateInferenceSettings(contextLengthOverride, kvCacheQuant);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleSetModelContextOverride(
    modelId: string,
    contextLength: number | null,
  ) {
    setBannerError(null);
    setIsModelBusy(`__ctx__:${modelId}`);
    try {
      await setModelContextOverride(modelId, contextLength);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleUpdateEngineConfig(
    engine: InferenceEngineConfig,
    llamaServerSource?: LlamaServerSource | null,
  ): Promise<boolean> {
    setBannerError(null);
    setIsModelBusy("__engine__");
    try {
      await updateEngineConfig(engine, llamaServerSource);
      await refreshAll();
      return true;
    } catch (err) {
      setBannerError(String(err));
      return false;
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleSetModelInferenceOverride(
    modelId: string,
    overrideCfg: ModelInferenceOverride | null,
  ) {
    setBannerError(null);
    setIsModelBusy(`__override__:${modelId}`);
    try {
      await setModelInferenceOverride(modelId, overrideCfg);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleCatalogDownload(modelId: string) {
    setBannerError(null);
    try {
      await startCatalogDownload(modelId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleCustomCatalogDownload(entryId: string) {
    setBannerError(null);
    try {
      await startCustomCatalogDownload(entryId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleDeleteCustomCatalogEntry(entryId: string) {
    setBannerError(null);
    setIsModelBusy(`__delete_custom__:${entryId}`);
    try {
      await deleteCustomCatalogEntry(entryId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleCustomDownload(e: FormEvent): Promise<boolean> {
    e.preventDefault();
    if (!customUrl.trim()) return false;
    setBannerError(null);
    setIsModelBusy("__custom_dl__");
    try {
      await startCustomDownload({
        url: customUrl.trim(),
        display_name: customName.trim() || null,
        expected_sha256: customSha256.trim() || null,
      });
      setCustomUrl("");
      setCustomName("");
      setCustomSha256("");
      await refreshAll();
      return true;
    } catch (err) {
      setBannerError(String(err));
      return false;
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleImportLocal(e: FormEvent): Promise<boolean> {
    e.preventDefault();
    if (!localGgufPath.trim()) return false;
    setBannerError(null);
    setIsModelBusy("__import__");
    try {
      const imported = await importLocalGguf(localGgufPath.trim());
      setLocalGgufPath("");
      setSelectedModelId(imported.model_id);
      await refreshAll();
      return true;
    } catch (err) {
      setBannerError(String(err));
      return false;
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handlePickAndImportLocal(): Promise<boolean> {
    setBannerError(null);
    setIsModelBusy("__import__");
    try {
      const pickedPath = await pickLocalModelFile();
      if (!pickedPath || !pickedPath.trim()) {
        return false;
      }
      const imported = await importLocalGguf(pickedPath.trim());
      setSelectedModelId(imported.model_id);
      await refreshAll();
      return true;
    } catch (err) {
      setBannerError(String(err));
      return false;
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleDeleteModel(modelId: string) {
    setBannerError(null);
    setIsModelBusy(`__delete__:${modelId}`);
    try {
      await deleteInstalledModel(modelId);
      if (selectedModelId === modelId) {
        setSelectedModelId("");
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  return {
    isModelBusy,
    customUrl,
    setCustomUrl,
    customName,
    setCustomName,
    customSha256,
    setCustomSha256,
    localGgufPath,
    setLocalGgufPath,
    handleLoadModel,
    handleUnloadModel,
    handleUpdateInferenceSettings,
    handleSetModelContextOverride,
    handleUpdateEngineConfig,
    handleSetModelInferenceOverride,
    handleCatalogDownload,
    handleCustomCatalogDownload,
    handleDeleteCustomCatalogEntry,
    handleCustomDownload,
    handleImportLocal,
    handlePickAndImportLocal,
    handleDeleteModel,
  };
}
