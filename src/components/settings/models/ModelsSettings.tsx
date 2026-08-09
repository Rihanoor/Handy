import React, { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ask } from "@tauri-apps/plugin-dialog";
import {
  AudioLines,
  ChevronDown,
  Globe,
  Languages,
  RefreshCw,
  Search,
} from "lucide-react";
import type { ModelCardStatus } from "@/components/onboarding";
import { ModelCard } from "@/components/onboarding";
import { useModelStore } from "@/stores/modelStore";
import {
  getLanguageLabel,
  MODEL_CAPABILITY_LANGUAGES,
  supportsLanguageCode,
} from "@/lib/constants/languages.ts";
import type { ModelInfo } from "@/bindings";
import { ExternalModelSettings } from "./ExternalModelSettings";

// check if model supports a language based on its supported_languages list
const modelSupportsLanguage = (model: ModelInfo, langCode: string): boolean => {
  return supportsLanguageCode(model.supported_languages, langCode);
};

// Legacy models are the blob (Url-sourced) .bin/ONNX downloads, superseded by
// the catalog GGUFs. They stay runnable when already on disk, but we no longer
// advertise the download.
const isLegacyModel = (model: ModelInfo): boolean =>
  typeof model.source === "object" && "Url" in model.source;

export const ModelsSettings: React.FC = () => {
  const { t } = useTranslation();
  const [activeTab, setActiveTab] = useState<"local" | "external">("local");
  const [switchingModelId, setSwitchingModelId] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [filterStreaming, setFilterStreaming] = useState(false);
  const [filterTranslation, setFilterTranslation] = useState(false);
  const [languageFilter, setLanguageFilter] = useState("all");
  const [languageDropdownOpen, setLanguageDropdownOpen] = useState(false);
  const [languageSearch, setLanguageSearch] = useState("");
  const languageDropdownRef = useRef<HTMLDivElement>(null);
  const languageSearchInputRef = useRef<HTMLInputElement>(null);
  const {
    models,
    currentModel,
    downloadingModels,
    downloadProgress,
    downloadStats,
    verifyingModels,
    extractingModels,
    loading,
    isRescanning,
    downloadModel,
    cancelDownload,
    selectModel,
    deleteModel,
    rescanLocalModels,
  } = useModelStore();

  // click outside handler for language dropdown
  useEffect(() => {
    const handleClickOutside = (event: MouseEvent) => {
      if (
        languageDropdownRef.current &&
        !languageDropdownRef.current.contains(event.target as Node)
      ) {
        setLanguageDropdownOpen(false);
        setLanguageSearch("");
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    return () => document.removeEventListener("mousedown", handleClickOutside);
  }, []);

  // focus search input when dropdown opens
  useEffect(() => {
    if (languageDropdownOpen && languageSearchInputRef.current) {
      languageSearchInputRef.current.focus();
    }
  }, [languageDropdownOpen]);

  // filtered languages for dropdown (exclude "auto")
  const filteredLanguages = useMemo(() => {
    return MODEL_CAPABILITY_LANGUAGES.filter((lang) =>
      lang.label.toLowerCase().includes(languageSearch.toLowerCase()),
    );
  }, [languageSearch]);

  // Get selected language label
  const selectedLanguageLabel = useMemo(() => {
    if (languageFilter === "all") {
      return t("settings.models.filters.allLanguages");
    }
    return getLanguageLabel(languageFilter) || "";
  }, [languageFilter, t]);

  const getModelStatus = (modelId: string): ModelCardStatus => {
    if (modelId in extractingModels) {
      return "extracting";
    }
    if (modelId in verifyingModels) {
      return "verifying";
    }
    if (modelId in downloadingModels) {
      return "downloading";
    }
    if (switchingModelId === modelId) {
      return "switching";
    }
    if (modelId === currentModel) {
      return "active";
    }
    const model = models.find((m: ModelInfo) => m.id === modelId);
    if (model?.is_downloaded) {
      return "available";
    }
    return "downloadable";
  };

  const getDownloadProgress = (modelId: string): number | undefined => {
    const progress = downloadProgress[modelId];
    return progress?.percentage;
  };

  const getDownloadSpeed = (modelId: string): number | undefined => {
    const stats = downloadStats[modelId];
    return stats?.speed;
  };

  const handleModelSelect = async (modelId: string) => {
    setSwitchingModelId(modelId);
    try {
      await selectModel(modelId);
    } finally {
      setSwitchingModelId(null);
    }
  };

  const handleModelDownload = async (modelId: string) => {
    await downloadModel(modelId);
  };

  const handleModelDelete = async (modelId: string) => {
    const model = models.find((m: ModelInfo) => m.id === modelId);
    const modelName = model?.name || modelId;
    const isActive = modelId === currentModel;

    const confirmed = await ask(
      isActive
        ? t("settings.models.deleteActiveConfirm", { modelName })
        : t("settings.models.deleteConfirm", { modelName }),
      {
        title: t("settings.models.deleteTitle"),
        kind: "warning",
      },
    );

    if (confirmed) {
      try {
        await deleteModel(modelId);
      } catch (err) {
        console.error(`Failed to delete model ${modelId}:`, err);
      }
    }
  };

  const handleModelCancel = async (modelId: string) => {
    try {
      await cancelDownload(modelId);
    } catch (err) {
      console.error(`Failed to cancel download for ${modelId}:`, err);
    }
  };

  // Filter models by search query (name + description), language filter, and toggles
  const filteredModels = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return models.filter((model: ModelInfo) => {
      // Hide deprecated legacy (.bin/ONNX) downloads unless already on disk.
      if (isLegacyModel(model) && !model.is_downloaded) return false;
      if (languageFilter !== "all") {
        if (!modelSupportsLanguage(model, languageFilter)) return false;
      }
      if (filterStreaming && !model.supports_streaming) return false;
      if (filterTranslation && !model.supports_translation) return false;

      if (q) {
        const haystack = `${model.name} ${model.description}`.toLowerCase();
        if (!haystack.includes(q)) return false;
      }
      return true;
    });
  }, [models, languageFilter, filterStreaming, filterTranslation, searchQuery]);

  // Split filtered models into downloaded (including custom) and available sections
  const { downloadedModels, availableModels } = useMemo(() => {
    const downloaded: ModelInfo[] = [];
    const available: ModelInfo[] = [];

    for (const model of filteredModels) {
      if (
        model.is_custom ||
        model.is_downloaded ||
        model.id in downloadingModels ||
        model.id in extractingModels
      ) {
        downloaded.push(model);
      } else {
        available.push(model);
      }
    }

    // Sort: active model first, then non-custom, then custom at the bottom
    downloaded.sort((a, b) => {
      if (a.id === currentModel) return -1;
      if (b.id === currentModel) return 1;
      if (a.is_custom !== b.is_custom) return a.is_custom ? 1 : -1;
      return 0;
    });

    return {
      downloadedModels: downloaded,
      availableModels: available,
    };
  }, [filteredModels, downloadingModels, extractingModels, currentModel]);

  if (loading) {
    return (
      <div className="max-w-3xl w-full mx-auto">
        <div className="flex items-center justify-center py-16">
          <div className="w-8 h-8 border-2 border-logo-primary border-t-transparent rounded-full animate-spin" />
        </div>
      </div>
    );
  }

  return (
    <div className="max-w-3xl w-full mx-auto space-y-4">
      <div className="mb-4">
        <h1 className="text-xl font-semibold mb-2">
          {t("settings.models.title")}
        </h1>
        <p className="text-sm text-text/60">
          {t("settings.models.description")}
        </p>
      </div>

      {/* Tabs navigation */}
      <div className="flex border-b border-mid-gray/20 mb-4 space-x-6">
        <button
          type="button"
          onClick={() => setActiveTab("local")}
          className={`pb-2.5 text-sm font-medium transition-colors border-b-2 -mb-px cursor-pointer ${
            activeTab === "local"
              ? "text-logo-primary border-logo-primary font-semibold"
              : "text-text/60 border-transparent hover:text-text"
          }`}
        >
          {t("settings.models.tabs.local", "Local Models")}
        </button>
        <button
          type="button"
          onClick={() => setActiveTab("external")}
          className={`pb-2.5 text-sm font-medium transition-colors border-b-2 -mb-px cursor-pointer ${
            activeTab === "external"
              ? "text-logo-primary border-logo-primary font-semibold"
              : "text-text/60 border-transparent hover:text-text"
          }`}
        >
          {t("settings.models.tabs.external", "External API Model")}
        </button>
      </div>

      {activeTab === "external" ? (
        <ExternalModelSettings />
      ) : (
        <>
          {/* Search bar — filter the catalog by name or description */}
          <div className="relative">
            <Search className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-text/40 pointer-events-none" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t("settings.models.searchPlaceholder")}
              className="w-full pl-9 pr-3 py-2 text-sm bg-mid-gray/10 border border-mid-gray/40 rounded-lg focus:outline-none focus:ring-1 focus:ring-logo-primary placeholder:text-text/40"
            />
          </div>

          <div className="space-y-6">
            {/* Downloaded Models Section */}
            <div className="space-y-3">
              <div className="flex items-center justify-between">
                <h2 className="text-sm font-medium text-text/60">
                  {t("settings.models.yourModels")}
                </h2>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => rescanLocalModels()}
                    disabled={isRescanning}
                    className="flex items-center gap-1.5 px-2.5 py-1 text-xs text-text/70 hover:text-text hover:bg-mid-gray/15 active:bg-mid-gray/25 rounded-md transition-colors disabled:opacity-50 border border-mid-gray/30"
                    title={t(
                      "settings.models.rescanTooltip",
                      "Rescan for models added to the models folder or Hugging Face cache outside Handy",
                    )}
                  >
                    <RefreshCw
                      className={`w-3.5 h-3.5 ${isRescanning ? "animate-spin" : ""}`}
                    />
                    <span>
                      {isRescanning
                        ? t("settings.models.rescanning", "Rescanning...")
                        : t("settings.models.rescanButton", "Rescan")}
                    </span>
                  </button>

                  <div className="relative" ref={languageDropdownRef}>
                    <button
                      type="button"
                      onClick={() =>
                        setLanguageDropdownOpen(!languageDropdownOpen)
                      }
                      className={`flex items-center gap-1.5 px-2.5 py-1 text-xs font-medium rounded-full transition-colors ${
                        languageFilter !== "all"
                          ? "bg-logo-primary/10 text-logo-primary border border-logo-primary/30"
                          : "bg-mid-gray/15 hover:bg-mid-gray/25 text-text/80"
                      }`}
                    >
                      <Globe className="w-3.5 h-3.5" />
                      <span>{selectedLanguageLabel}</span>
                      <ChevronDown className="w-3 h-3 text-text/60" />
                    </button>

                    {languageDropdownOpen && (
                      <div className="absolute right-0 mt-1 w-64 bg-background border border-mid-gray/30 rounded-lg shadow-lg z-50 py-1 text-xs">
                        <div className="px-2 py-1.5 border-b border-mid-gray/20">
                          <div className="relative">
                            <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 w-3.5 h-3.5 text-text/40" />
                            <input
                              ref={languageSearchInputRef}
                              type="text"
                              value={languageSearch}
                              onChange={(e) =>
                                setLanguageSearch(e.target.value)
                              }
                              placeholder={t(
                                "settings.models.filters.searchLanguagePlaceholder",
                                "Search languages...",
                              )}
                              className="w-full pl-8 pr-2 py-1 bg-mid-gray/10 border border-mid-gray/30 rounded text-xs focus:outline-none focus:border-logo-primary"
                            />
                          </div>
                        </div>

                        <div className="max-h-48 overflow-y-auto py-1">
                          <button
                            type="button"
                            onClick={() => {
                              setLanguageFilter("all");
                              setLanguageDropdownOpen(false);
                              setLanguageSearch("");
                            }}
                            className={`w-full text-left px-3 py-1.5 hover:bg-mid-gray/15 transition-colors flex items-center justify-between ${
                              languageFilter === "all"
                                ? "text-logo-primary font-medium bg-logo-primary/5"
                                : "text-text/80"
                            }`}
                          >
                            <span>
                              {t("settings.models.filters.allLanguages")}
                            </span>
                            {languageFilter === "all" && (
                              <div className="w-1.5 h-1.5 rounded-full bg-logo-primary" />
                            )}
                          </button>

                          {filteredLanguages.map((lang) => (
                            <button
                              key={lang.value}
                              type="button"
                              onClick={() => {
                                setLanguageFilter(lang.value);
                                setLanguageDropdownOpen(false);
                                setLanguageSearch("");
                              }}
                              className={`w-full text-left px-3 py-1.5 hover:bg-mid-gray/15 transition-colors flex items-center justify-between ${
                                languageFilter === lang.value
                                  ? "text-logo-primary font-medium bg-logo-primary/5"
                                  : "text-text/80"
                              }`}
                            >
                              <span>{lang.label}</span>
                              {languageFilter === lang.value && (
                                <div className="w-1.5 h-1.5 rounded-full bg-logo-primary" />
                              )}
                            </button>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              </div>
            </div>

            {downloadedModels.map((model: ModelInfo) => (
              <ModelCard
                key={model.id}
                model={model}
                status={getModelStatus(model.id)}
                onSelect={handleModelSelect}
                onDownload={handleModelDownload}
                onDelete={handleModelDelete}
                onCancel={handleModelCancel}
                downloadProgress={getDownloadProgress(model.id)}
                downloadSpeed={getDownloadSpeed(model.id)}
                showRecommended={false}
              />
            ))}
          </div>

          {availableModels.length > 0 && (
            <div className="space-y-3">
              <h2 className="text-sm font-medium text-text/60">
                {t("settings.models.availableModels")}
              </h2>
              {availableModels.map((model: ModelInfo) => (
                <ModelCard
                  key={model.id}
                  model={model}
                  status={getModelStatus(model.id)}
                  onSelect={handleModelSelect}
                  onDownload={handleModelDownload}
                  onDelete={handleModelDelete}
                  onCancel={handleModelCancel}
                  downloadProgress={getDownloadProgress(model.id)}
                  downloadSpeed={getDownloadSpeed(model.id)}
                  showRecommended={true}
                />
              ))}
            </div>
          )}
          {filteredModels.length === 0 && (
            <div className="text-center py-8 text-text/50">
              {t("settings.models.noModelsMatch")}
            </div>
          )}
        </>
      )}
    </div>
  );
};
