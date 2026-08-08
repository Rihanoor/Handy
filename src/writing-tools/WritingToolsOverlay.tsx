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
  CheckCheck,
} from "lucide-react";
import { commands, WritingToolAction } from "@/bindings";

const ICON_MAP: Record<string, React.ComponentType<{ className?: string }>> = {
  "check-check": CheckCheck,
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
          setSelectedIndex((prev) => Math.min(prev + 2, actions.length - 1));
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          setSelectedIndex((prev) => Math.max(prev - 2, 0));
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          setSelectedIndex((prev) => (prev + 1) % actions.length);
        } else if (e.key === "ArrowLeft") {
          e.preventDefault();
          setSelectedIndex((prev) => (prev - 1 + actions.length) % actions.length);
        } else if (e.key === "Enter") {
          e.preventDefault();
          const targetAction = actions[selectedIndex] || actions[0];
          if (targetAction) {
            handleActionSelect(targetAction);
          }
        } else if (/^[1-9]$/.test(e.key) && !e.altKey && !e.metaKey && !e.ctrlKey) {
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
  }, [mode, actions, selectedIndex, handleClose, handleActionSelect, handleApply]);

  return (
    <div className="w-full h-full p-2 flex items-center justify-center font-sans antialiased text-neutral-900 select-none">
      <div className="w-full h-full max-h-[290px] bg-white/95 backdrop-blur-xl border border-neutral-200/80 rounded-2xl shadow-xl shadow-black/10 flex flex-col overflow-hidden transition-all duration-200">
        {/* Header */}
        <div className="flex items-center justify-between px-3.5 py-2.5 border-b border-neutral-200/70 bg-neutral-50/60">
          <div className="flex items-center gap-2">
            <div className="p-1 rounded-md bg-pink-100 text-[#da5893]">
              <Sparkles className="w-3.5 h-3.5 animate-pulse" />
            </div>
            <span className="text-xs font-semibold tracking-wide text-neutral-800">
              {t("settings.writingTools.overlay.title")}
            </span>
          </div>

          <button
            onClick={handleClose}
            className="p-1 text-neutral-400 hover:text-neutral-700 hover:bg-neutral-200/60 rounded-lg transition-colors"
            title={t("settings.writingTools.overlay.closeTooltip")}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>

        {/* Selected Text Preview Snippet (if available) */}
        {inputText.trim() && mode === "select" && (
          <div className="px-3.5 pt-2 pb-0.5">
            <div className="px-2.5 py-1 bg-neutral-100/90 border border-neutral-200/70 rounded-lg text-[11px] text-neutral-600 truncate">
              <span className="text-[#da5893] font-medium mr-1.5">
                {t("settings.writingTools.overlay.selectedPrefix")}
              </span>
              "{inputText.trim().slice(0, 50)}
              {inputText.trim().length > 50 ? "..." : ""}"
            </div>
          </div>
        )}

        {/* Content Area */}
        <div className="flex-1 p-2.5 overflow-y-auto">
          {mode === "select" && (
            <div className="grid grid-cols-2 gap-1.5">
              {actions.length === 0 ? (
                <div className="col-span-2 p-4 text-center text-xs text-neutral-400">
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
                      className={`group flex items-center gap-2.5 px-3 py-2 rounded-xl cursor-pointer transition-all duration-150 border text-xs ${
                        isSelected
                          ? "bg-pink-50/90 border-pink-400 text-neutral-900 shadow-sm ring-1 ring-pink-400/20 translate-y-[-1px]"
                          : "bg-white border-neutral-200/80 text-neutral-700 hover:bg-neutral-50 hover:border-neutral-300 hover:text-neutral-900"
                      }`}
                    >
                      <div
                        className={`p-1.5 rounded-lg shrink-0 transition-colors ${
                          isSelected
                            ? "bg-[#faa2ca] text-neutral-900"
                            : "bg-neutral-100 text-neutral-500 group-hover:bg-neutral-200 group-hover:text-neutral-800"
                        }`}
                      >
                        <Icon className="w-3.5 h-3.5" />
                      </div>
                      <span className="font-medium text-neutral-900 truncate">
                        {action.name}
                      </span>
                    </div>
                  );
                })
              )}
            </div>
          )}

          {mode === "processing" && (
            <div className="h-full flex flex-col items-center justify-center space-y-2.5 py-6">
              <div className="relative flex items-center justify-center">
                <div className="w-10 h-10 rounded-full border-2 border-pink-200 border-t-[#da5893] animate-spin" />
                <Sparkles className="w-4 h-4 text-[#da5893] absolute" />
              </div>
              <div className="text-center">
                <p className="text-xs font-semibold text-neutral-900">
                  {activeAction?.name}...
                </p>
                <p className="text-[11px] text-neutral-500 mt-0.5">
                  {t("settings.writingTools.overlay.transformingSubtitle")}
                </p>
              </div>
            </div>
          )}

          {mode === "result" && (
            <div className="h-full flex flex-col space-y-2">
              <div className="flex items-center justify-between text-xs text-neutral-500">
                <span className="flex items-center gap-1 font-medium text-[#da5893]">
                  <Check className="w-3.5 h-3.5" />{" "}
                  {t("settings.writingTools.overlay.resultTitle", {
                    name: activeAction?.name || "",
                  })}
                </span>
                <button
                  onClick={() => setMode("select")}
                  className="flex items-center gap-1 hover:text-neutral-900 transition-colors text-[11px]"
                >
                  <ChevronLeft className="w-3 h-3" />{" "}
                  {t("settings.writingTools.overlay.back")}
                </button>
              </div>

              <div className="flex-1 max-h-[160px] overflow-y-auto p-2.5 bg-neutral-50 rounded-xl border border-neutral-200 text-xs leading-relaxed text-neutral-800 whitespace-pre-wrap select-text font-sans">
                {resultText}
              </div>

              <div className="flex items-center gap-2 pt-0.5">
                <button
                  onClick={handleApply}
                  className="flex-1 py-1.5 px-3 bg-[#da5893] hover:bg-[#c44980] text-white rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 shadow-md shadow-pink-500/20 transition-all hover:scale-[1.01] active:scale-[0.99]"
                >
                  {t("settings.writingTools.overlay.replaceText")}{" "}
                  <ArrowRight className="w-3.5 h-3.5" />
                </button>

                <button
                  onClick={handleCopy}
                  className="py-1.5 px-3 bg-neutral-100 hover:bg-neutral-200 text-neutral-700 border border-neutral-200 rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 transition-all"
                  title={t("settings.writingTools.overlay.copy")}
                >
                  {copied ? (
                    <>
                      <Check className="w-3.5 h-3.5 text-emerald-600" />{" "}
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
            <div className="h-full flex flex-col items-center justify-center text-center p-3 space-y-2">
              <div className="p-2.5 rounded-full bg-red-50 text-red-500 border border-red-100">
                <AlertCircle className="w-5 h-5" />
              </div>
              <div>
                <p className="text-xs font-semibold text-neutral-900">
                  {t("settings.writingTools.overlay.processingFailed")}
                </p>
                <p className="text-[11px] text-neutral-500 mt-0.5 max-w-[240px] line-clamp-3">
                  {errorMsg}
                </p>
              </div>
              <button
                onClick={() => setMode("select")}
                className="py-1 px-3 bg-neutral-100 hover:bg-neutral-200 text-neutral-700 text-xs rounded-lg border border-neutral-200 transition-all"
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
