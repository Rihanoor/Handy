import React, { useEffect, useState, useCallback } from "react";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import {
  Wand2,
  Briefcase,
  Zap,
  FileText,
  ListCheck,
  Sparkles,
  Pencil,
  Copy,
  Check,
  X,
  ArrowRight,
  ChevronLeft,
  AlertCircle,
} from "lucide-react";
import { commands, WritingToolAction } from "@/bindings";

const ICON_MAP: Record<string, React.ComponentType<{ className?: string }>> = {
  wand: Wand2,
  briefcase: Briefcase,
  zap: Zap,
  "file-text": FileText,
  "list-check": ListCheck,
  sparkles: Sparkles,
  pencil: Pencil,
};

interface ShowPayload {
  text: string;
  x: number;
  y: number;
}

type Mode = "select" | "processing" | "result" | "error";

export const WritingToolsOverlay: React.FC = () => {
  const { t } = useTranslation();
  const [mode, setMode] = useState<Mode>("select");
  const [inputText, setInputText] = useState("");
  const [resultText, setResultText] = useState("");
  const [errorMsg, setErrorMsg] = useState("");
  const [actions, setActions] = useState<WritingToolAction[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [activeAction, setActiveAction] = useState<WritingToolAction | null>(null);
  const [copied, setCopied] = useState(false);

  const loadActions = useCallback(async () => {
    try {
      const res = await commands.getAppSettings();
      if (res.status === "ok") {
        const enabledActions = (res.data.writing_tools_actions || []).filter(
          (a) => a.enabled,
        );
        setActions(enabledActions);
      }
    } catch (err) {
      console.error("Failed to load settings:", err);
    }
  }, []);

  const [canTriggerAction, setCanTriggerAction] = useState(false);

  // Safety net: reset ALL state the instant the window becomes visible or gains
  // focus. This fires BEFORE Tauri events arrive, so the window can never open
  // in a stale "processing" mode or with canTriggerAction=true from a prior run.
  useEffect(() => {
    const resetOnShow = () => {
      setCanTriggerAction(false);
      setMode("select");
      setResultText("");
      setErrorMsg("");
      setSelectedIndex(0);
      setActiveAction(null);
    };

    const handleVisibility = () => {
      if (!document.hidden) resetOnShow();
    };

    document.addEventListener("visibilitychange", handleVisibility);
    window.addEventListener("focus", resetOnShow);

    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
      window.removeEventListener("focus", resetOnShow);
    };
  }, []);

  // Listen to trigger event and captured text event
  useEffect(() => {
    const unlistenShow = listen<ShowPayload>("show-writing-tools", async (event) => {
      // State already reset by focus/visibility handler above; just load data.
      let text = event.payload.text || "";
      if (!text) {
        try {
          text = await commands.getWritingToolsCapturedText();
        } catch (_) {}
      }
      setInputText(text);
      await loadActions();
      // Allow keyboard interaction only after a short debounce so the shortcut
      // key has time to fully release before we start listening.
      setTimeout(() => setCanTriggerAction(true), 300);
    });

    const unlistenCaptured = listen<string>("writing-tools-text-captured", (event) => {
      if (event.payload) {
        setInputText(event.payload);
      }
    });

    // On first mount, pre-load actions.
    loadActions();

    return () => {
      unlistenShow.then((unlisten) => unlisten());
      unlistenCaptured.then((unlisten) => unlisten());
    };
  }, [loadActions]);

  const handleClose = useCallback(() => {
    commands.closeWritingTools();
  }, []);

  const handleActionSelect = useCallback(
    async (action: WritingToolAction) => {
      setActiveAction(action);
      setMode("processing");
      setErrorMsg("");

      try {
        const res = await commands.processWritingTool(action.id, inputText);
        if (res.status === "ok") {
          setResultText(res.data);
          // Reset mode BEFORE hiding so next show always starts at "select".
          setMode("select");
          // Paste result into active text field and close the window.
          commands.applyWritingToolResult(res.data);
        } else {
          setErrorMsg(res.error || "No output received from AI model.");
          setMode("error");
        }
      } catch (err: any) {
        setErrorMsg(
          typeof err === "string"
            ? err
            : err?.message || "Failed to process text with AI model.",
        );
        setMode("error");
      }
    },
    [inputText],
  );

  const handleApply = useCallback(() => {
    commands.applyWritingToolResult(resultText);
  }, [resultText]);

  const handleCopy = useCallback(() => {
    navigator.clipboard.writeText(resultText);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  }, [resultText]);

  // Keyboard navigation & shortcuts
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        handleClose();
        return;
      }

      if (mode === "select" && actions.length > 0) {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          setSelectedIndex((prev) => (prev + 1) % actions.length);
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          setSelectedIndex((prev) => (prev - 1 + actions.length) % actions.length);
        } else if (e.key === "Enter" && canTriggerAction) {
          e.preventDefault();
          if (actions[selectedIndex]) {
            handleActionSelect(actions[selectedIndex]);
          }
        } else if (/^[1-9]$/.test(e.key) && canTriggerAction && !e.altKey && !e.metaKey && !e.ctrlKey) {
          const numIndex = parseInt(e.key, 10) - 1;
          if (numIndex >= 0 && numIndex < actions.length) {
            e.preventDefault();
            handleActionSelect(actions[numIndex]);
          }
        }
      } else if (mode === "result") {
        if (e.key === "Enter" && (e.metaKey || e.ctrlKey || !e.shiftKey)) {
          e.preventDefault();
          handleApply();
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [mode, actions, selectedIndex, canTriggerAction, handleClose, handleActionSelect, handleApply]);

  return (
    <div className="w-full h-full p-2 flex items-center justify-center font-sans antialiased text-white select-none">
      <div className="w-full h-full max-h-[370px] bg-neutral-900/95 backdrop-blur-xl border border-white/10 rounded-2xl shadow-2xl flex flex-col overflow-hidden transition-all duration-200">
        {/* Header */}
        <div className="flex items-center justify-between px-4 py-3 border-b border-white/10 bg-white/5">
          <div className="flex items-center gap-2">
            <div className="p-1.5 rounded-lg bg-indigo-500/20 text-indigo-400">
              <Sparkles className="w-4 h-4 animate-pulse" />
            </div>
            <span className="text-sm font-semibold tracking-wide text-neutral-100">
              {t("settings.writingTools.overlay.title")}
            </span>
          </div>

          <button
            onClick={handleClose}
            className="p-1 text-neutral-400 hover:text-white rounded-lg hover:bg-white/10 transition-colors"
            title={t("settings.writingTools.overlay.closeTooltip")}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Selected Text Preview Snippet (if available) */}
        {inputText.trim() && mode === "select" && (
          <div className="px-4 pt-2.5 pb-1">
            <div className="px-3 py-1.5 bg-white/5 border border-white/5 rounded-lg text-xs text-neutral-400 truncate">
              <span className="text-indigo-400 font-medium mr-1.5">
                {t("settings.writingTools.overlay.selectedPrefix")}
              </span>
              "{inputText.trim().slice(0, 60)}
              {inputText.trim().length > 60 ? "..." : ""}"
            </div>
          </div>
        )}

        {/* Content Area */}
        <div className="flex-1 p-3 overflow-y-auto">
          {mode === "select" && (
            <div className="space-y-1.5">
              {actions.length === 0 ? (
                <div className="p-4 text-center text-sm text-neutral-400">
                  {t("settings.writingTools.overlay.noActions")}
                </div>
              ) : (
                actions.map((action, idx) => {
                  const Icon = ICON_MAP[action.icon] || Sparkles;
                  const isSelected = idx === selectedIndex;

                  return (
                    <div
                      key={action.id}
                      onClick={() => handleActionSelect(action)}
                      onMouseEnter={() => setSelectedIndex(idx)}
                      className={`group flex items-center justify-between px-3 py-2.5 rounded-xl cursor-pointer transition-all duration-150 border ${
                        isSelected
                          ? "bg-indigo-600/20 border-indigo-500/40 text-white shadow-md transform -translate-y-0.5"
                          : "bg-white/5 border-transparent text-neutral-300 hover:bg-white/10 hover:text-white"
                      }`}
                    >
                      <div className="flex items-center gap-3">
                        <div
                          className={`p-1.5 rounded-lg transition-colors ${
                            isSelected
                              ? "bg-indigo-500 text-white"
                              : "bg-white/10 text-neutral-300 group-hover:bg-white/20 group-hover:text-white"
                          }`}
                        >
                          <Icon className="w-4 h-4" />
                        </div>
                        <div>
                          <div className="text-xs font-semibold">{action.name}</div>
                          {action.description && (
                            <div className="text-[11px] text-neutral-400">
                              {action.description}
                            </div>
                          )}
                        </div>
                      </div>

                      <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-white/10 text-neutral-400 group-hover:text-neutral-200">
                        {idx + 1}
                      </span>
                    </div>
                  );
                })
              )}
            </div>
          )}

          {mode === "processing" && (
            <div className="h-full flex flex-col items-center justify-center space-y-3 py-6">
              <div className="relative flex items-center justify-center">
                <div className="w-12 h-12 rounded-full border-2 border-indigo-500/20 border-t-indigo-500 animate-spin" />
                <Sparkles className="w-5 h-5 text-indigo-400 absolute" />
              </div>
              <div className="text-center">
                <p className="text-sm font-semibold text-neutral-200">
                  {activeAction?.name}...
                </p>
                <p className="text-xs text-neutral-400 mt-1">
                  {t("settings.writingTools.overlay.transformingSubtitle")}
                </p>
              </div>
            </div>
          )}

          {mode === "result" && (
            <div className="h-full flex flex-col space-y-3">
              <div className="flex items-center justify-between text-xs text-neutral-400">
                <span className="flex items-center gap-1 font-medium text-indigo-400">
                  <Check className="w-3.5 h-3.5" />{" "}
                  {t("settings.writingTools.overlay.resultTitle", {
                    name: activeAction?.name || "",
                  })}
                </span>
                <button
                  onClick={() => setMode("select")}
                  className="flex items-center gap-1 hover:text-white transition-colors"
                >
                  <ChevronLeft className="w-3.5 h-3.5" />{" "}
                  {t("settings.writingTools.overlay.back")}
                </button>
              </div>

              <div className="flex-1 max-h-[190px] overflow-y-auto p-3 bg-white/5 rounded-xl border border-white/10 text-xs leading-relaxed text-neutral-200 whitespace-pre-wrap select-text">
                {resultText}
              </div>

              <div className="flex items-center gap-2 pt-1">
                <button
                  onClick={handleApply}
                  className="flex-1 py-2 px-3 bg-indigo-600 hover:bg-indigo-500 text-white rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 shadow-lg shadow-indigo-600/30 transition-all hover:scale-[1.02] active:scale-[0.98]"
                >
                  {t("settings.writingTools.overlay.replaceText")}{" "}
                  <ArrowRight className="w-3.5 h-3.5" />
                </button>

                <button
                  onClick={handleCopy}
                  className="py-2 px-3 bg-white/10 hover:bg-white/20 text-white rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 transition-all"
                  title={t("settings.writingTools.overlay.copy")}
                >
                  {copied ? (
                    <>
                      <Check className="w-3.5 h-3.5 text-emerald-400" />{" "}
                      {t("settings.writingTools.overlay.copied")}
                    </>
                  ) : (
                    <>
                      <Copy className="w-3.5 h-3.5" />{" "}
                      {t("settings.writingTools.overlay.copy")}
                    </>
                  )}
                </button>
              </div>
            </div>
          )}

          {mode === "error" && (
            <div className="h-full flex flex-col items-center justify-center text-center p-4 space-y-3">
              <div className="p-3 rounded-full bg-red-500/20 text-red-400">
                <AlertCircle className="w-6 h-6" />
              </div>
              <div>
                <p className="text-sm font-semibold text-neutral-200">
                  {t("settings.writingTools.overlay.processingFailed")}
                </p>
                <p className="text-xs text-neutral-400 mt-1 max-w-[260px] line-clamp-3">
                  {errorMsg}
                </p>
              </div>
              <button
                onClick={() => setMode("select")}
                className="py-1.5 px-4 bg-white/10 hover:bg-white/20 text-xs rounded-xl transition-all"
              >
                {t("settings.writingTools.overlay.tryAgain")}
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

export default WritingToolsOverlay;
