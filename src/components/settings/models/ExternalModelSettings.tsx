import React, { useState, useEffect } from "react";
import { useTranslation } from "react-i18next";
import { SettingContainer, ToggleSwitch } from "@/components/ui";
import { SettingsGroup } from "@/components/ui/SettingsGroup";
import { Input } from "@/components/ui/Input";
import { ShortcutInput } from "../ShortcutInput";
import { ApiKeyField } from "../PostProcessingSettingsApi/ApiKeyField";
import { useSettings } from "@/hooks/useSettings";

export const ExternalModelSettings: React.FC = () => {
  const { t } = useTranslation();
  const { settings, updateSetting } = useSettings();

  const [apiUrl, setApiUrl] = useState(
    settings?.external_api_url ??
      "https://api.openai.com/v1/audio/transcriptions",
  );
  const [apiKey, setApiKey] = useState(settings?.external_api_key ?? "");
  const [model, setModel] = useState(
    settings?.external_api_model ?? "whisper-large-v3",
  );
  const [language, setLanguage] = useState(
    settings?.external_api_language ?? "bn,en",
  );
  const [prompt, setPrompt] = useState(
    settings?.external_api_prompt ??
      "এটি বাংলা ও ইংরেজি মিশ্র technical dictation। বাংলা শব্দ বাংলা হরফে লিখুন এবং উচ্চারিত English product names ও technical terms তাদের standard Latin spelling এবং capitalization-এ রাখুন।",
  );

  useEffect(() => {
    if (settings) {
      if (settings.external_api_url !== undefined)
        setApiUrl(settings.external_api_url);
      if (settings.external_api_key !== undefined)
        setApiKey(settings.external_api_key);
      if (settings.external_api_model !== undefined)
        setModel(settings.external_api_model);
      if (settings.external_api_language !== undefined)
        setLanguage(settings.external_api_language);
      if (settings.external_api_prompt !== undefined)
        setPrompt(settings.external_api_prompt);
    }
  }, [settings]);

  const handleUrlBlur = () => {
    if (settings && apiUrl !== settings.external_api_url) {
      updateSetting("external_api_url", apiUrl);
    }
  };

  const handleKeyBlur = (val: string) => {
    setApiKey(val);
    if (settings && val !== settings.external_api_key) {
      updateSetting("external_api_key", val);
    }
  };

  const handleModelBlur = () => {
    if (settings && model !== settings.external_api_model) {
      updateSetting("external_api_model", model);
    }
  };

  const handleLanguageBlur = () => {
    if (settings && language !== settings.external_api_language) {
      updateSetting("external_api_language", language);
    }
  };

  const handlePromptBlur = () => {
    if (settings && prompt !== settings.external_api_prompt) {
      updateSetting("external_api_prompt", prompt);
    }
  };

  return (
    <SettingsGroup
      title={t(
        "settings.externalModel.title",
        "Secondary / External Model (API)",
      )}
      description={t(
        "settings.externalModel.description",
        "Configure an external API model (e.g. Whisper-large-v3) triggered via a dedicated shortcut.",
      )}
    >
      <ShortcutInput shortcutId="transcribe_with_external_api" grouped={true} />

      <SettingContainer
        title={t("settings.externalModel.url.title", "API Endpoint / Base URL")}
        description={t(
          "settings.externalModel.url.description",
          "OpenAI-compatible audio transcription API URL (e.g. https://api.openai.com/v1 or https://api.groq.com/openai/v1).",
        )}
        descriptionMode="tooltip"
        layout="horizontal"
        grouped={true}
      >
        <div className="flex items-center gap-2">
          <Input
            value={apiUrl}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
              setApiUrl(e.target.value)
            }
            onBlur={handleUrlBlur}
            placeholder="https://api.openai.com/v1/audio/transcriptions"
            className="min-w-[320px]"
          />
        </div>
      </SettingContainer>

      <SettingContainer
        title={t("settings.externalModel.key.title", "API Key")}
        description={t(
          "settings.externalModel.key.description",
          "API Authentication token / Bearer key for the external model service.",
        )}
        descriptionMode="tooltip"
        layout="horizontal"
        grouped={true}
      >
        <div className="flex items-center gap-2">
          <ApiKeyField
            value={apiKey}
            disabled={false}
            onBlur={handleKeyBlur}
            placeholder="sk-..."
            className="min-w-[320px]"
          />
        </div>
      </SettingContainer>

      <SettingContainer
        title={t("settings.externalModel.model.title", "Model Name")}
        description={t(
          "settings.externalModel.model.description",
          "Name of the model to request (e.g., whisper-large-v3, whisper-1).",
        )}
        descriptionMode="tooltip"
        layout="horizontal"
        grouped={true}
      >
        <div className="flex items-center gap-2">
          <Input
            value={model}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
              setModel(e.target.value)
            }
            onBlur={handleModelBlur}
            placeholder="whisper-large-v3"
            className="min-w-[240px]"
          />
        </div>
      </SettingContainer>

      <SettingContainer
        title={t("settings.externalModel.language.title", "Language Code")}
        description={t(
          "settings.externalModel.language.description",
          "Comma-separated expected language codes (e.g. 'bn,en') or 'auto'. GPT Transcribe uses all listed languages for code-switching.",
        )}
        descriptionMode="tooltip"
        layout="horizontal"
        grouped={true}
      >
        <div className="flex items-center gap-2">
          <Input
            value={language}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
              setLanguage(e.target.value)
            }
            onBlur={handleLanguageBlur}
            placeholder="bn,en"
            className="min-w-[140px]"
          />
        </div>
      </SettingContainer>

      <SettingContainer
        title={t("settings.externalModel.prompt.title", "Steering Prompt")}
        description={t(
          "settings.externalModel.prompt.description",
          "Context and writing-style guidance for transcription. Custom Words and common developer terms are sent separately as GPT Transcribe keyword hints.",
        )}
        descriptionMode="tooltip"
        layout="horizontal"
        grouped={true}
      >
        <div className="flex items-center gap-2">
          <Input
            value={prompt}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
              setPrompt(e.target.value)
            }
            onBlur={handlePromptBlur}
            placeholder="বাংলা শব্দ বাংলা হরফে এবং English technical terms Latin spelling-এ লিখুন।"
            className="min-w-[320px]"
          />
        </div>
      </SettingContainer>

      <ToggleSwitch
        checked={settings?.external_api_bypass_post_process ?? true}
        onChange={(val) =>
          updateSetting("external_api_bypass_post_process", val)
        }
        label={t(
          "settings.externalModel.bypassPostProcess.title",
          "Bypass Post-Processing",
        )}
        description={t(
          "settings.externalModel.bypassPostProcess.description",
          "When enabled, external API transcriptions will output directly without running AI post-processing.",
        )}
        descriptionMode="tooltip"
        grouped={true}
      />
    </SettingsGroup>
  );
};
