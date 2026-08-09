import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { useSettings } from "../../hooks/useSettings";

interface AlwaysPostProcessToggleProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const AlwaysPostProcessToggle: React.FC<AlwaysPostProcessToggleProps> =
  React.memo(({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();

    const enabled = getSetting("post_process_enabled") || false;
    const alwaysApply = getSetting("always_post_process") || false;

    if (!enabled) return null;

    return (
      <ToggleSwitch
        checked={alwaysApply}
        onChange={(val: boolean) => updateSetting("always_post_process", val)}
        isUpdating={isUpdating("always_post_process")}
        label={t("settings.postProcessing.general.alwaysApply.label")}
        description={t(
          "settings.postProcessing.general.alwaysApply.description",
        )}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  });
