import React, { useEffect, useState, useCallback, useRef } from "react";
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
  Send,
  BookOpen,
  Languages,
} from "lucide-react";
import { commands, WritingToolAction } from "@/bindings";
import ReactMarkdown from "react-markdown";

const ICON_MAP: Record<string, React.ComponentType<{ className?: string }>> = {
  "check-check": CheckCheck,
  wand: Wand2,
  briefcase: Briefcase,
  zap: Zap,
  "file-text": FileText,
  "list-check": ListCheck,
  sparkles: Sparkles,
  pencil: Pencil,
  book: BookOpen,
  languages: Languages,
};

interface ShowPayload {
  text: string;
  x: number;
  y: number;
}

type Mode = "select" | "quick_type" | "processing" | "result" | "error";

export const WritingToolsOverlay: React.FC = () => {
  const { t } = useTranslation();
  const [mode, setMode] = useState<Mode>("select");
  const [inputText, setInputText] = useState("");
  const [quickText, setQuickText] = useState("");
  const [resultText, setResultText] = useState("");
  const [errorMsg, setErrorMsg] = useState("");
  const [actions, setActions] = useState<WritingToolAction[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [activeAction, setActiveAction] = useState<WritingToolAction | null>(
    null,
  );
  const [copied, setCopied] = useState(false);
  const [customInstruction, setCustomInstruction] = useState("");
  const quickInputRef = useRef<HTMLInputElement>(null);
  const customInstructionInputRef = useRef<HTMLInputElement>(null);
  const resultContainerRef = useRef<HTMLDivElement>(null);

  const loadActions = useCallback(async () => {
    try {
      const res = await commands.getAppSettings();
      if (res.status === "ok") {
        const enabledActions = (res.data.writing_tools_actions || []).filter(
          (a) => a.enabled,
        );
        setActions(enabledActions);

        // Dynamically adjust window height based on active actions count
        const numRows = Math.max(
          1,
          Math.ceil((enabledActions.length || 1) / 2),
        );
        const snippetHeight = inputText.trim() ? 32 : 0;
        const gridHeight = numRows * 56 - 8;
        const calcHeight = Math.min(
          560,
          Math.max(200, 164 + snippetHeight + gridHeight),
        );

        try {
          await commands.resizeWritingToolsOverlay(calcHeight);
        } catch (e) {
          console.error("Failed to resize writing tools overlay:", e);
        }
      }
    } catch (err) {
      console.error("Failed to load settings:", err);
    }
  }, [inputText]);

  const [canTriggerAction, setCanTriggerAction] = useState(false);

  // Dynamically resize overlay window height whenever resultText changes in result mode
  useEffect(() => {
    if (mode === "result" && resultContainerRef.current) {
      const textHeight = resultContainerRef.current.scrollHeight;
      const chromeHeight = 240;
      const targetHeight = Math.min(
        750,
        Math.max(220, textHeight + chromeHeight),
      );
      void commands.resizeWritingToolsOverlay(targetHeight);
    }
  }, [mode, resultText]);

  // While text capture is in progress (up to ~500ms after open) we must not close
  // on blur — the Cmd+A / Cmd+C simulation temporarily brings the original app to
  // front which fires a spurious tauri://blur on our overlay.
  const isCapturePhase = useRef(false);

  // Safety net: reset ALL state the instant the window becomes visible or gains focus.
  useEffect(() => {
    const resetOnShow = () => {
      setCanTriggerAction(false);
      setMode("select");
      setQuickText("");
      setResultText("");
      setErrorMsg("");
      setSelectedIndex(0);
      setActiveAction(null);
      setCustomInstruction("");
      void loadActions();
      setTimeout(() => setCanTriggerAction(true), 100);
    };

    const handleVisibility = () => {
      if (!document.hidden) resetOnShow();
    };

    const handleBlur = () => {
      // Ignore spurious blur events during the text capture phase.
      if (isCapturePhase.current) return;
      commands.closeWritingTools();
    };

    document.addEventListener("visibilitychange", handleVisibility);
    window.addEventListener("focus", resetOnShow);
    window.addEventListener("blur", handleBlur);
    const unlistenBlur = listen("tauri://blur", handleBlur);

    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
      window.removeEventListener("focus", resetOnShow);
      window.removeEventListener("blur", handleBlur);
      unlistenBlur.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    if (mode === "quick_type") {
      setTimeout(() => {
        if (quickInputRef.current) {
          quickInputRef.current.focus();
          const len = quickInputRef.current.value.length;
          quickInputRef.current.setSelectionRange(len, len);
        }
      }, 50);
    }
  }, [mode]);

  // Listen to trigger event and captured text event
  useEffect(() => {
    const unlistenShow = listen<ShowPayload>(
      "show-writing-tools",
      async (event) => {
        // Enter capture phase: suppress blur-close while clipboard simulation runs.
        isCapturePhase.current = true;
        // Safety timeout — exit capture phase even if text-captured never fires.
        setTimeout(() => {
          isCapturePhase.current = false;
        }, 700);

        // The backend shows the overlay before text capture is done.
        // Render immediately with whatever text is provided (may be empty),
        // then "writing-tools-text-captured" fills in the real text.
        const text = event.payload.text || "";
        setInputText(text);
        await loadActions();
        // Allow keyboard actions after a short guard window to absorb hotkey release.
        setTimeout(() => setCanTriggerAction(true), 150);
      },
    );

    const unlistenCaptured = listen<string>(
      "writing-tools-text-captured",
      async (event) => {
        // Text has arrived — exit capture phase so blur works normally again.
        isCapturePhase.current = false;
        if (event.payload) {
          setInputText(event.payload);
          // Re-run loadActions so the overlay height accounts for the text snippet.
          await loadActions();
        }
      },
    );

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
        await commands.resizeWritingToolsOverlay(330);
      } catch (_) {}

      try {
        const res = await commands.processWritingTool(action.id, inputText);
        if (res.status === "ok") {
          setResultText(res.data);
          setMode("result");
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

  const handleDictionarySubmit = useCallback(async (query: string) => {
    if (!query.trim()) return;

    const dictAction: WritingToolAction = {
      id: "dictionary",
      name: `Meaning of "${query.trim()}"`,
      description: "Bilingual English <-> Bangla Meaning",
      prompt: "",
      enabled: true,
      is_default: false,
      icon: "book",
    };

    setActiveAction(dictAction);
    setMode("processing");
    setErrorMsg("");
    try {
      await commands.resizeWritingToolsOverlay(330);
    } catch (_) {}

    try {
      const res = await commands.processDictionaryLookup(query.trim());
      if (res.status === "ok") {
        setResultText(res.data);
        setMode("result");
      } else {
        setErrorMsg(res.error || "No output received from AI model.");
        setMode("error");
      }
    } catch (err: any) {
      setErrorMsg(
        typeof err === "string"
          ? err
          : err?.message || "Failed to process dictionary lookup.",
      );
      setMode("error");
    }
  }, []);

  const handleCustomSubmit = useCallback(
    async (instruction: string, isFollowUp = false) => {
      if (!instruction.trim()) return;

      const action: WritingToolAction = {
        id: "custom",
        name: isFollowUp ? `Follow-up: "${instruction}"` : instruction,
        description: "Custom instruction",
        prompt: instruction,
        enabled: true,
        is_default: false,
        icon: "sparkles",
      };

      setActiveAction(action);
      setMode("processing");
      setErrorMsg("");
      try {
        await commands.resizeWritingToolsOverlay(330);
      } catch (_) {}

      try {
        const res = await commands.processCustomWritingTool(
          instruction,
          inputText,
          isFollowUp ? resultText : null,
        );
        if (res.status === "ok") {
          setResultText(res.data);
          setMode("result");
          setCustomInstruction("");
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
    [inputText, resultText],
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
      const target = e.target as HTMLElement;
      const isInputFocused =
        target?.tagName === "INPUT" || target?.tagName === "TEXTAREA";

      if (e.key === "Escape") {
        e.preventDefault();
        handleClose();
        return;
      }

      if (!canTriggerAction) return;

      if (mode === "select" && actions.length > 0 && !isInputFocused) {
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
          setSelectedIndex(
            (prev) => (prev - 1 + actions.length) % actions.length,
          );
        } else if (e.key === "Enter") {
          e.preventDefault();
          const targetAction = actions[selectedIndex] || actions[0];
          if (targetAction) {
            handleActionSelect(targetAction);
          }
        } else if (
          /^[1-9]$/.test(e.key) &&
          !e.altKey &&
          !e.metaKey &&
          !e.ctrlKey
        ) {
          const numIndex = parseInt(e.key, 10) - 1;
          if (numIndex >= 0 && numIndex < actions.length) {
            e.preventDefault();
            handleActionSelect(actions[numIndex]);
          }
        } else if (
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          (e.key.length === 1 || e.key === "Backspace")
        ) {
          // Direct typing started! Switch to compact 1-line view.
          e.preventDefault();
          setMode("quick_type");
          setQuickText(e.key === "Backspace" ? "" : e.key);
          void commands.resizeWritingToolsOverlay(64);
          void commands.undoWritingToolsFullFieldSelection();
        }
      } else if (mode === "result" && !isInputFocused) {
        if (e.key === "Enter" && (e.metaKey || e.ctrlKey || !e.shiftKey)) {
          e.preventDefault();
          handleApply();
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    mode,
    actions,
    selectedIndex,
    canTriggerAction,
    handleClose,
    handleActionSelect,
    handleApply,
  ]);

  if (mode === "quick_type") {
    return (
      <div className="w-full h-full p-1.5 flex items-center justify-center font-sans antialiased text-neutral-900 select-none bg-transparent">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            handleDictionarySubmit(quickText);
          }}
          className="w-full h-full flex items-center gap-2 px-3 py-1.5 bg-white border border-[#F472B6] rounded-2xl shadow-lg ring-2 ring-[#F472B6]/20 transition-all"
        >
          <div className="w-6 h-6 rounded-lg bg-pink-100/80 text-pink-500 flex items-center justify-center shrink-0">
            <Sparkles className="w-3.5 h-3.5" />
          </div>
          <input
            ref={quickInputRef}
            type="text"
            value={quickText}
            onChange={(e) => setQuickText(e.target.value)}
            placeholder={t(
              "settings.writingTools.overlay.quickTypePlaceholder",
              "Type word or text for meaning...",
            )}
            className="flex-1 bg-transparent border-none text-xs text-neutral-800 placeholder-neutral-400 focus:outline-none"
            autoFocus
          />
          <button
            type="submit"
            disabled={!quickText.trim()}
            className="w-6 h-6 rounded-lg bg-[#F472B6] hover:bg-[#E8559E] disabled:opacity-30 text-white flex items-center justify-center transition-all shrink-0 shadow-sm"
            title="Lookup meaning"
          >
            <Send className="w-3 h-3" />
          </button>
          <button
            type="button"
            onClick={() => {
              setMode("select");
              void loadActions();
            }}
            className="w-5 h-5 rounded-full bg-neutral-100 text-neutral-400 hover:bg-neutral-200 hover:text-neutral-700 flex items-center justify-center transition-colors shrink-0"
            title="Back"
          >
            <X className="w-3 h-3" />
          </button>
        </form>
      </div>
    );
  }

  return (
    <div className="w-full h-full p-4 flex items-center justify-center font-sans antialiased text-neutral-900 select-none bg-transparent">
      <div className="w-full h-full bg-white border border-neutral-200/80 rounded-[24px] shadow-lg shadow-black/8 flex flex-col overflow-hidden transition-all duration-200">
        {/* Header */}
        <div className="flex items-center justify-between px-4 pt-3.5 pb-1">
          <div className="flex items-center gap-2.5">
            <div className="w-7 h-7 rounded-xl bg-pink-100/70 text-pink-500 flex items-center justify-center">
              <Sparkles className="w-4 h-4" />
            </div>
            <span className="text-sm font-semibold tracking-tight text-neutral-800">
              {t("settings.writingTools.overlay.title")}
            </span>
          </div>

          <button
            onClick={handleClose}
            className="w-6 h-6 rounded-full bg-neutral-100/80 text-neutral-500 hover:bg-neutral-200 hover:text-neutral-800 flex items-center justify-center transition-colors"
            title={t("settings.writingTools.overlay.closeTooltip")}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>

        {/* Selected Text Preview Snippet (if available) */}
        {inputText.trim() && mode === "select" && (
          <div className="px-4 pt-1 pb-0.5">
            <div className="px-2.5 py-1 bg-neutral-50 border border-neutral-200/60 rounded-xl text-[11px] text-neutral-500 truncate">
              <span className="text-pink-500 font-medium mr-1.5">
                {t("settings.writingTools.overlay.selectedPrefix")}
              </span>
              "{inputText.trim().slice(0, 50)}
              {inputText.trim().length > 50 ? "..." : ""}"
            </div>
          </div>
        )}

        {/* Content Area */}
        <div className="flex-1 p-4 overflow-y-auto">
          {mode === "select" && (
            <div className="flex flex-col h-full justify-between gap-3">
              <div className="grid grid-cols-2 gap-2 overflow-y-auto">
                {actions.length === 0 ? (
                  <div className="col-span-2 p-4 text-center text-xs text-neutral-400">
                    {t("settings.writingTools.overlay.noActions")}
                  </div>
                ) : (
                  actions.map((action, idx) => {
                    const isSelected = idx === selectedIndex;
                    const isFullWidth =
                      action.id === "meaning_translate" ||
                      (idx === actions.length - 1 && actions.length % 2 !== 0);

                    let displayName = action.name;
                    let DisplayIcon = ICON_MAP[action.icon] || Sparkles;

                    if (action.id === "meaning_translate") {
                      const trimmed = inputText.trim();
                      const wordCount = trimmed
                        ? trimmed.split(/\s+/).filter(Boolean).length
                        : 0;
                      if (wordCount === 1) {
                        displayName = "Meaning & Example";
                        DisplayIcon = ICON_MAP["book"] || BookOpen;
                      } else if (wordCount > 1) {
                        displayName = "Translate";
                        DisplayIcon = ICON_MAP["languages"] || Languages;
                      } else {
                        displayName = "Meaning / Translate";
                        DisplayIcon = ICON_MAP["book"] || BookOpen;
                      }
                    }

                    return (
                      <div
                        key={action.id}
                        onClick={() =>
                          handleActionSelect({
                            ...action,
                            name: displayName,
                          })
                        }
                        onMouseEnter={() => setSelectedIndex(idx)}
                        className={`group flex items-center gap-2.5 px-3 py-2.5 rounded-2xl cursor-pointer transition-all duration-150 border text-xs ${
                          isFullWidth ? "col-span-2 justify-center" : ""
                        } ${
                          isSelected
                            ? "bg-[#FFF0F5] border-[#F472B6] text-neutral-900 shadow-sm ring-1 ring-[#F472B6]/30"
                            : "bg-white border-neutral-200/80 text-neutral-800 hover:bg-neutral-50/80 hover:border-neutral-300"
                        }`}
                      >
                        <div
                          className={`w-7 h-7 rounded-xl shrink-0 flex items-center justify-center transition-colors ${
                            isSelected
                              ? "bg-[#F472B6] text-white shadow-sm"
                              : "bg-neutral-100/90 text-neutral-600 group-hover:bg-neutral-200/80 group-hover:text-neutral-800"
                          }`}
                        >
                          <DisplayIcon className="w-3.5 h-3.5" />
                        </div>
                        <span className="font-medium text-neutral-800 truncate">
                          {displayName}
                        </span>
                      </div>
                    );
                  })
                )}
              </div>

              {/* Custom Prompt Input */}
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  handleCustomSubmit(customInstruction, false);
                }}
                className="flex items-center gap-2 px-3.5 py-2 bg-neutral-50 border border-neutral-200/80 rounded-full focus-within:bg-white focus-within:border-[#F472B6] focus-within:ring-2 focus-within:ring-[#F472B6]/20 transition-all shrink-0"
              >
                <Sparkles className="w-4 h-4 text-pink-500 shrink-0" />
                <input
                  type="text"
                  value={customInstruction}
                  onChange={(e) => setCustomInstruction(e.target.value)}
                  placeholder="Describe change or ask AI..."
                  className="flex-1 bg-transparent border-none text-xs text-neutral-800 placeholder-neutral-400 focus:outline-none"
                />
                <button
                  type="submit"
                  disabled={!customInstruction.trim()}
                  className="w-6 h-6 rounded-full bg-[#F472B6] hover:bg-[#E8559E] disabled:opacity-30 text-white flex items-center justify-center transition-all shrink-0 shadow-sm"
                  title="Send instruction"
                >
                  <Send className="w-3 h-3" />
                </button>
              </form>
            </div>
          )}

          {mode === "processing" && (
            <div className="h-full flex flex-col items-center justify-center space-y-2.5 py-6">
              <div className="relative flex items-center justify-center">
                <div className="w-10 h-10 rounded-full border-2 border-pink-200 border-t-[#F472B6] animate-spin" />
                <Sparkles className="w-4 h-4 text-[#F472B6] absolute" />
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
            <div className="h-full flex flex-col space-y-2.5">
              <div className="flex items-center justify-between text-xs text-neutral-500">
                <span className="flex items-center gap-1 font-medium text-[#F472B6]">
                  <Check className="w-3.5 h-3.5" />{" "}
                  {t("settings.writingTools.overlay.resultTitle", {
                    name: activeAction?.name || "",
                  })}
                </span>
                <button
                  onClick={() => {
                    setMode("select");
                    void loadActions();
                  }}
                  className="flex items-center gap-1 hover:text-neutral-900 transition-colors text-[11px]"
                >
                  <ChevronLeft className="w-3 h-3" />{" "}
                  {t("settings.writingTools.overlay.back")}
                </button>
              </div>

              <div
                ref={resultContainerRef}
                className="flex-1 max-h-[550px] overflow-y-auto no-scrollbar p-3 bg-neutral-50 rounded-2xl border border-neutral-200/80 text-xs leading-relaxed text-neutral-800 select-text font-sans"
              >
                <ReactMarkdown
                  components={{
                    h1: ({ children }) => (
                      <h1 className="text-sm font-bold text-neutral-900 mb-1">
                        {children}
                      </h1>
                    ),
                    h2: ({ children }) => (
                      <h2 className="text-sm font-bold text-neutral-900 mb-1">
                        {children}
                      </h2>
                    ),
                    h3: ({ children }) => (
                      <h3 className="text-sm font-bold text-neutral-900 mb-1.5">
                        {children}
                      </h3>
                    ),
                    p: ({ children }) => (
                      <p className="mb-1.5 last:mb-0">{children}</p>
                    ),
                    strong: ({ children }) => (
                      <strong className="font-semibold text-pink-600 mr-1">
                        {children}
                      </strong>
                    ),
                  }}
                >
                  {resultText}
                </ReactMarkdown>
              </div>

              {/* Follow-up Chat Input */}
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  handleCustomSubmit(customInstruction, true);
                }}
                className="flex items-center gap-2 px-3.5 py-2 bg-neutral-50 border border-neutral-200/80 rounded-full focus-within:bg-white focus-within:border-[#F472B6] focus-within:ring-2 focus-within:ring-[#F472B6]/20 transition-all shrink-0"
              >
                <Sparkles className="w-4 h-4 text-pink-500 shrink-0" />
                <input
                  type="text"
                  value={customInstruction}
                  onChange={(e) => setCustomInstruction(e.target.value)}
                  placeholder="Ask follow-up (e.g. 'Make it shorter')..."
                  className="flex-1 bg-transparent border-none text-xs text-neutral-800 placeholder-neutral-400 focus:outline-none"
                />
                <button
                  type="submit"
                  disabled={!customInstruction.trim()}
                  className="w-6 h-6 rounded-full bg-[#F472B6] hover:bg-[#E8559E] disabled:opacity-30 text-white flex items-center justify-center transition-all shrink-0 shadow-sm"
                  title="Send follow-up"
                >
                  <Send className="w-3 h-3" />
                </button>
              </form>

              <div className="flex items-center gap-2 pt-0.5">
                <button
                  onClick={handleApply}
                  className="flex-1 py-2 px-3 bg-[#F472B6] hover:bg-[#E8559E] text-white rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 shadow-md shadow-pink-500/20 transition-all hover:scale-[1.01] active:scale-[0.99]"
                >
                  {t("settings.writingTools.overlay.replaceText")}{" "}
                  <ArrowRight className="w-3.5 h-3.5" />
                </button>

                <button
                  onClick={handleCopy}
                  className="py-2 px-3 bg-neutral-100 hover:bg-neutral-200 text-neutral-700 border border-neutral-200 rounded-xl font-medium text-xs flex items-center justify-center gap-1.5 transition-all"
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
                onClick={() => {
                  setMode("select");
                  void loadActions();
                }}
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
