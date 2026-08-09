#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::apple_intelligence;
use crate::audio_feedback::{play_feedback_sound, play_feedback_sound_blocking, SoundType};
use crate::audio_toolkit::{is_microphone_access_denied, is_no_input_device_error, VadPolicy};
use crate::managers::audio::AudioRecordingManager;
use crate::managers::history::HistoryManager;
use crate::managers::model::ModelManager;
use crate::managers::transcription::StreamWorkKind;
use crate::managers::transcription::TranscriptionManager;
use crate::settings::{get_settings, AppSettings, OverlayStyle, APPLE_INTELLIGENCE_PROVIDER_ID};
use crate::shortcut;
use crate::tray::{change_tray_icon, TrayIconState};
use crate::utils::{
    self, show_processing_overlay, show_recording_overlay, show_transcribing_overlay,
};
use crate::TranscriptionCoordinator;
use ferrous_opencc::{config::BuiltinConfig, OpenCC};
use log::{debug, error, warn};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::Manager;
use tauri::{AppHandle, Emitter};
use tauri_plugin_clipboard_manager::ClipboardExt;

const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, serde::Serialize)]
struct RecordingErrorEvent {
    error_type: String,
    detail: Option<String>,
}

/// Drop guard that notifies the [`TranscriptionCoordinator`] when the
/// transcription pipeline finishes — whether it completes normally or panics.
struct FinishGuard(AppHandle);
impl Drop for FinishGuard {
    fn drop(&mut self) {
        if let Some(c) = self.0.try_state::<TranscriptionCoordinator>() {
            c.notify_processing_finished();
        }
        // The pipeline just freed its large transient buffers (captured PCM,
        // WAV copy, engine scratch); hand the cached pages back to the OS so
        // they don't sit in malloc arenas until they get swapped out (#1792).
        crate::memory::trim_freed_memory();
    }
}

// Shortcut Action Trait
pub trait ShortcutAction: Send + Sync {
    fn start(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str);
    fn stop(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str);
}

// Transcribe Action
struct TranscribeAction {
    post_process: bool,
}

/// Field name for structured output JSON schema
const TRANSCRIPTION_FIELD: &str = "transcription";

/// Strip invisible Unicode characters that some LLMs may insert
fn strip_invisible_chars(s: &str) -> String {
    s.replace(['\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}'], "")
}

/// Strip a leading `<think>...</think>` block. Some endpoints can't disable
/// reasoning, and some local servers put the reasoning text into `content`
/// instead of a separate field — without this the user would get the model's
/// chain of thought pasted along with the cleaned transcription.
fn strip_think_block(s: &str) -> &str {
    if let Some(rest) = s.trim_start().strip_prefix("<think>") {
        if let Some(end) = rest.find("</think>") {
            return rest[end + "</think>".len()..].trim_start();
        }
    }
    s
}

/// Strip system prompt instructions or headers if a local model echoes them in its output.
fn strip_system_prompt_echo(s: &str) -> Result<String, String> {
    let trimmed = s.trim();

    let header_marker = "Custom Words / Proper Nouns:";
    let instruction_marker = "Instruction: Standardize any phonetically similar words";

    if trimmed.starts_with(header_marker) || trimmed.contains(instruction_marker) {
        let mut rest = trimmed;
        if let Some(pos) = rest.find(instruction_marker) {
            let after_instruction = &rest[pos + instruction_marker.len()..];
            if let Some(newline_pos) = after_instruction.find('\n') {
                rest = after_instruction[newline_pos..].trim();
            } else if let Some(period_pos) = after_instruction.find("listed above.") {
                rest = after_instruction[period_pos + "listed above.".len()..].trim();
            } else {
                rest = "";
            }
        } else if let Some(pos) = rest.find(header_marker) {
            if let Some(newline_pos) = rest[pos..].find("\n\n") {
                rest = rest[pos + newline_pos + 2..].trim();
            } else {
                rest = "";
            }
        }

        if rest.is_empty() {
            return Err(
                "The AI model returned system prompt instructions instead of processing the text."
                    .to_string(),
            );
        }
        return Ok(rest.to_string());
    }

    Ok(trimmed.to_string())
}

/// Build a system prompt from the user's prompt template.
/// Removes `${output}` placeholder since the text is sent as the user message.
/// Injects custom words instructions if custom_words are configured in settings and requested.
fn build_system_prompt(
    prompt_template: &str,
    custom_words: &[String],
    include_custom_words_instruction: bool,
) -> String {
    let mut base_prompt = prompt_template.replace("${output}", "").trim().to_string();
    if !custom_words.is_empty() {
        if base_prompt.contains("${custom_words}") {
            base_prompt = base_prompt.replace("${custom_words}", &custom_words.join(", "));
        } else if include_custom_words_instruction {
            base_prompt.push_str("\n\nCustom Words / Proper Nouns:\n");
            base_prompt.push_str(&custom_words.join(", "));
            base_prompt.push_str("\nInstruction: Standardize any phonetically similar words, typos, misspellings, or split words (e.g., 'drop flow' or 'dropflow') to match the exact spelling and capitalization of the Custom Words listed above.");
        }
    } else {
        base_prompt = base_prompt.replace("${custom_words}", "");
    }
    base_prompt.trim().to_string()
}

/// Returns `true` when a transcription has no meaningful content to
/// post-process (empty or whitespace-only). Used to skip the post-processing
/// LLM call when nothing was actually transcribed, which would otherwise make
/// the model reply with an error message such as "you need to provide the
/// transcription".
fn is_blank_transcription(transcription: &str) -> bool {
    transcription.trim().is_empty()
}

async fn complete_unless_cancelled<F, C>(operation: F, is_cancelled: C) -> Option<F::Output>
where
    F: Future,
    C: Fn() -> bool,
{
    tokio::pin!(operation);

    loop {
        if is_cancelled() {
            return None;
        }

        if let Ok(result) =
            tokio::time::timeout(CANCELLATION_POLL_INTERVAL, operation.as_mut()).await
        {
            return Some(result);
        }
    }
}

fn should_use_streaming_overlay(style: OverlayStyle, is_streaming: bool) -> bool {
    style == OverlayStyle::Live && is_streaming
}

async fn post_process_transcription(settings: &AppSettings, transcription: &str) -> Option<String> {
    let selected_prompt = settings
        .post_process_selected_prompt_id
        .as_ref()
        .and_then(|id| {
            settings
                .post_process_prompts
                .iter()
                .find(|prompt| &prompt.id == id)
        })
        .or_else(|| settings.post_process_prompts.first());

    let prompt = match selected_prompt {
        Some(prompt) => prompt.prompt.clone(),
        None => return None,
    };

    post_process_with_custom_prompt(settings, transcription, &prompt)
        .await
        .ok()
}

pub async fn post_process_with_custom_prompt(
    settings: &AppSettings,
    transcription: &str,
    prompt: &str,
) -> Result<String, String> {
    post_process_with_custom_prompt_internal(settings, transcription, prompt, true).await
}

pub async fn execute_writing_tool_prompt(
    settings: &AppSettings,
    text: &str,
    prompt: &str,
) -> Result<String, String> {
    post_process_with_custom_prompt_internal(settings, text, prompt, false).await
}

async fn post_process_with_custom_prompt_internal(
    settings: &AppSettings,
    transcription: &str,
    prompt: &str,
    is_transcription_post_process: bool,
) -> Result<String, String> {
    if is_blank_transcription(transcription) {
        debug!("Post-processing skipped because the input text is empty");
        return Err(
            "No text was selected. Please highlight text before using Writing Tools.".to_string(),
        );
    }

    let provider = match settings.active_post_process_provider().cloned() {
        Some(provider) => provider,
        None => {
            debug!("Post-processing enabled but no provider is selected");
            return Err("No AI provider is selected. Please select an AI provider in Settings -> Post Process.".to_string());
        }
    };

    let model = settings
        .post_process_models
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();

    if model.trim().is_empty() {
        debug!(
            "Post-processing skipped because provider '{}' has no model configured",
            provider.id
        );
        return Err(format!(
            "No AI model configured for provider '{}'. Please select or enter a model in Settings -> Post Process.",
            provider.label
        ));
    }

    if prompt.trim().is_empty() {
        debug!("Post-processing skipped because prompt is empty");
        return Err("The prompt for this action is empty.".to_string());
    }

    let api_key = settings
        .post_process_api_keys
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();

    if api_key.trim().is_empty()
        && provider.id != "custom"
        && provider.id != APPLE_INTELLIGENCE_PROVIDER_ID
    {
        return Err(format!(
            "API Key missing for '{}'. Please enter your API Key in Settings -> Post Process.",
            provider.label
        ));
    }

    debug!(
        "Starting LLM request with provider '{}' (model: {}, is_transcription: {})",
        provider.id, model, is_transcription_post_process
    );

    let disable_reasoning = matches!(provider.id.as_str(), "custom" | "openrouter");

    if is_transcription_post_process && provider.supports_structured_output {
        debug!("Using structured outputs for provider '{}'", provider.id);

        let system_prompt = build_system_prompt(prompt, &settings.custom_words, true);
        let user_content = transcription.to_string();

        // Handle Apple Intelligence separately since it uses native Swift APIs
        if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                if !apple_intelligence::check_apple_intelligence_availability() {
                    debug!(
                        "Apple Intelligence selected but not currently available on this device"
                    );
                    return Err(
                        "Apple Intelligence is not currently available on this device.".to_string(),
                    );
                }

                let token_limit = model.trim().parse::<i32>().unwrap_or(0);
                return match apple_intelligence::process_text_with_system_prompt(
                    &system_prompt,
                    &user_content,
                    token_limit,
                ) {
                    Ok(result) => {
                        if result.trim().is_empty() {
                            debug!("Apple Intelligence returned an empty response");
                            Err("Apple Intelligence returned an empty response.".to_string())
                        } else {
                            let result = strip_invisible_chars(&result);
                            debug!(
                                "Apple Intelligence post-processing succeeded. Output length: {} chars",
                                result.len()
                            );
                            Ok(result)
                        }
                    }
                    Err(err) => {
                        error!("Apple Intelligence post-processing failed: {}", err);
                        Err(format!("Apple Intelligence processing failed: {}", err))
                    }
                };
            }

            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            {
                debug!("Apple Intelligence provider selected on unsupported platform");
                return Err(
                    "Apple Intelligence is only supported on Apple Silicon Macs (M1/M2/M3/M4)."
                        .to_string(),
                );
            }
        }

        // Define JSON schema for transcription output
        let json_schema = serde_json::json!({
            "type": "object",
            "properties": {
                (TRANSCRIPTION_FIELD): {
                    "type": "string",
                    "description": "The cleaned and processed transcription text"
                }
            },
            "required": [TRANSCRIPTION_FIELD],
            "additionalProperties": false
        });

        match crate::llm_client::send_chat_completion_with_schema(
            &provider,
            api_key.clone(),
            &model,
            user_content,
            Some(system_prompt),
            Some(json_schema),
            disable_reasoning,
        )
        .await
        {
            Ok(Some(content)) => {
                // Parse the JSON response to extract the transcription field
                let content = strip_think_block(&content);
                match serde_json::from_str::<serde_json::Value>(content) {
                    Ok(json) => {
                        if let Some(transcription_value) =
                            json.get(TRANSCRIPTION_FIELD).and_then(|t| t.as_str())
                        {
                            let result = strip_invisible_chars(transcription_value);
                            debug!(
                                "Structured output post-processing succeeded for provider '{}'. Output length: {} chars",
                                provider.id,
                                result.len()
                            );
                            return Ok(result);
                        } else {
                            error!("Structured output response missing 'transcription' field");
                            return strip_system_prompt_echo(&strip_invisible_chars(content));
                        }
                    }
                    Err(e) => {
                        error!(
                            "Failed to parse structured output JSON: {}. Returning raw content.",
                            e
                        );
                        return strip_system_prompt_echo(&strip_invisible_chars(content));
                    }
                }
            }
            Ok(None) => {
                error!("LLM API response has no content");
                return Err(format!("AI model '{}' returned an empty response.", model));
            }
            Err(e) => {
                warn!(
                    "Structured output failed for provider '{}': {}. Falling back to legacy mode.",
                    provider.id, e
                );
                // Fall through to legacy mode below
            }
        }
    }

    // Non-structured output mode (Writing Tools actions or providers without structured outputs)
    let system_prompt = build_system_prompt(
        prompt,
        &settings.custom_words,
        is_transcription_post_process,
    );
    let user_content = transcription.to_string();

    debug!("Sending chat completion with system prompt (length: {} chars) and user content (length: {} chars)", system_prompt.len(), user_content.len());

    match crate::llm_client::send_chat_completion_with_schema(
        &provider,
        api_key,
        &model,
        user_content,
        Some(system_prompt),
        None,
        disable_reasoning,
    )
    .await
    {
        Ok(Some(content)) => {
            let content = strip_invisible_chars(strip_think_block(&content));
            let content = strip_system_prompt_echo(&content)?;
            debug!(
                "LLM execution succeeded for provider '{}'. Output length: {} chars",
                provider.id,
                content.len()
            );
            Ok(content)
        }
        Ok(None) => {
            error!("LLM API response has no content");
            Err(format!("AI model '{}' returned an empty response.", model))
        }
        Err(e) => {
            error!("LLM execution failed for provider '{}': {}", provider.id, e);
            Err(format!(
                "AI processing failed for '{}': {}",
                provider.label, e
            ))
        }
    }
}

async fn maybe_convert_chinese_variant(
    effective_language: &str,
    transcription: &str,
) -> Option<String> {
    // Gate on the language the model actually transcribed in (the effective
    // language), not the persisted intent. A leftover zh-Hans/zh-Hant intent
    // from a previously selected model must not run OpenCC S2T/T2S over output a
    // non-Chinese model produced — that would silently rewrite any shared CJK
    // characters (e.g. Japanese kanji) in the result.
    let is_simplified = effective_language == "zh-Hans";
    let is_traditional = effective_language == "zh-Hant";

    if !is_simplified && !is_traditional {
        debug!("effective language is not Simplified or Traditional Chinese; skipping conversion");
        return None;
    }

    debug!(
        "Starting Chinese variant conversion using OpenCC for language: {}",
        effective_language
    );

    // Use OpenCC to convert based on selected language
    let config = if is_simplified {
        // Convert Traditional Chinese to Simplified Chinese
        BuiltinConfig::Tw2sp
    } else {
        // Convert Simplified Chinese to Traditional Chinese
        BuiltinConfig::S2tw
    };

    match OpenCC::from_config(config) {
        Ok(converter) => {
            let converted = converter.convert(transcription);
            debug!(
                "OpenCC translation completed. Input length: {}, Output length: {}",
                transcription.len(),
                converted.len()
            );
            Some(converted)
        }
        Err(e) => {
            error!("Failed to initialize OpenCC converter: {}. Falling back to original transcription.", e);
            None
        }
    }
}

pub(crate) struct ProcessedTranscription {
    pub final_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
}

/// Resolve the persisted language *intent* into the language the currently-loaded
/// model will actually use — the same capability-aware coercion the transcription
/// paths apply (see [`crate::managers::model::effective_language`]). Post-processing
/// resolves it independently so it agrees with the language the transcription ran
/// in, without threading a value through the pipeline.
fn resolve_effective_language(app: &AppHandle, settings: &AppSettings) -> String {
    let tm = app.state::<Arc<TranscriptionManager>>();
    let model_manager = app.state::<Arc<ModelManager>>();
    let active_model = tm
        .get_current_model()
        .unwrap_or_else(|| settings.selected_model.clone());
    match model_manager.get_model_info(&active_model) {
        Some(info) => crate::managers::model::effective_language(
            &settings.selected_language,
            &info.supported_languages,
            info.supports_language_detection,
        ),
        None => settings.selected_language.clone(),
    }
}

pub(crate) async fn process_transcription_output(
    app: &AppHandle,
    transcription: &str,
    post_process: bool,
) -> ProcessedTranscription {
    let settings = get_settings(app);
    let mut final_text = transcription.to_string();
    let mut post_processed_text: Option<String> = None;
    let mut post_process_prompt: Option<String> = None;

    // Resolve the language the transcription actually ran in (the persisted
    // intent coerced against the loaded model's capabilities) so OpenCC keys off
    // the effective language rather than a possibly-stale intent.
    let effective_language = resolve_effective_language(app, &settings);
    if let Some(converted_text) =
        maybe_convert_chinese_variant(&effective_language, transcription).await
    {
        final_text = converted_text;
    }

    if post_process {
        if let Some(processed_text) = post_process_transcription(&settings, &final_text).await {
            post_processed_text = Some(processed_text.clone());
            final_text = processed_text;

            if let Some(prompt_id) = &settings.post_process_selected_prompt_id {
                if let Some(prompt) = settings
                    .post_process_prompts
                    .iter()
                    .find(|prompt| &prompt.id == prompt_id)
                {
                    post_process_prompt = Some(prompt.prompt.clone());
                }
            }
        }
    } else if final_text != transcription {
        post_processed_text = Some(final_text.clone());
    }

    ProcessedTranscription {
        final_text,
        post_processed_text,
        post_process_prompt,
    }
}

impl ShortcutAction for TranscribeAction {
    fn start(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        let start_time = Instant::now();
        debug!("TranscribeAction::start called for binding: {}", binding_id);

        // Load model in the background
        let tm = app.state::<Arc<TranscriptionManager>>();
        let rm = app.state::<Arc<AudioRecordingManager>>();

        // Load ASR model and VAD model in parallel
        let kickoff_started = Instant::now();
        tm.initiate_model_load();
        let rm_clone = Arc::clone(&rm);
        std::thread::spawn(move || {
            if let Err(e) = rm_clone.preload_vad() {
                debug!("VAD pre-load failed: {}", e);
            }
        });
        let kickoff_elapsed = kickoff_started.elapsed();

        let binding_id = binding_id.to_string();
        let tray_started = Instant::now();
        change_tray_icon(app, TrayIconState::Recording);
        let tray_elapsed = tray_started.elapsed();

        // Get the microphone mode to determine audio feedback timing
        let plan_started = Instant::now();
        let settings = get_settings(app);
        let is_always_on = settings.always_on_microphone;

        let selected_model_info = app
            .state::<Arc<ModelManager>>()
            .get_model_info(&settings.selected_model);

        // Use the app-facing model capability as the single pre-recording source
        // for live streaming decisions. Unknown support is represented as false
        // until the model registry is updated by discovery or runtime load.
        let model_supports_streaming = selected_model_info
            .as_ref()
            .map(|m| m.supports_streaming)
            .unwrap_or(false);
        let vad_policy = if !settings.vad_enabled {
            VadPolicy::Disabled
        } else if model_supports_streaming {
            VadPolicy::Streaming
        } else {
            VadPolicy::Offline
        };
        if model_supports_streaming {
            tm.start_stream();
        }
        let plan_elapsed = plan_started.elapsed();

        // Sizing the overlay follows the same advertised capability. A model that
        // doesn't stream (or whose capability is not known yet) gets the compact
        // pill instead of an oversized transparent live window.
        let overlay_started = Instant::now();
        match settings.overlay_style {
            OverlayStyle::Live if model_supports_streaming => utils::show_streaming_overlay(app),
            OverlayStyle::Live | OverlayStyle::Minimal => show_recording_overlay(app),
            OverlayStyle::None => {} // show_overlay_state no-ops on None anyway
        }
        // Everything above runs before capture can begin, so each span here is
        // added keypress->capture latency.
        debug!(
            "start-path pre-recording steps: model_kickoff={:?} tray={:?} settings+stream_plan={:?} overlay={:?}",
            kickoff_elapsed,
            tray_elapsed,
            plan_elapsed,
            overlay_started.elapsed()
        );
        debug!("Microphone mode - always_on: {}", is_always_on);

        let mut recording_error: Option<String> = None;
        if is_always_on {
            // Always-on mode: Play audio feedback immediately, then apply mute after sound finishes
            debug!("Always-on mode: Playing audio feedback immediately");
            let rm_clone = Arc::clone(&rm);
            let app_clone = app.clone();
            // The blocking helper exits immediately if audio feedback is disabled,
            // so we can always reuse this thread to ensure mute happens right after playback.
            std::thread::spawn(move || {
                play_feedback_sound_blocking(&app_clone, SoundType::Start);
                rm_clone.apply_mute();
            });

            if let Err(e) = rm.try_start_recording(&binding_id, vad_policy) {
                debug!("Recording failed: {}", e);
                recording_error = Some(e);
            }
        } else {
            // On-demand mode: Start recording first, then play audio feedback, then apply mute
            // This allows the microphone to be activated before playing the sound
            debug!("On-demand mode: Starting recording first, then audio feedback");
            let recording_start_time = Instant::now();
            match rm.try_start_recording(&binding_id, vad_policy) {
                Ok(()) => {
                    debug!("Recording started in {:?}", recording_start_time.elapsed());
                    // Small delay to ensure microphone stream is active
                    let app_clone = app.clone();
                    let rm_clone = Arc::clone(&rm);
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        debug!("Handling delayed audio feedback/mute sequence");
                        // Helper handles disabled audio feedback by returning early, so we reuse it
                        // to keep mute sequencing consistent in every mode.
                        play_feedback_sound_blocking(&app_clone, SoundType::Start);
                        rm_clone.apply_mute();
                    });
                }
                Err(e) => {
                    debug!("Failed to start recording: {}", e);
                    recording_error = Some(e);
                }
            }
        }

        if recording_error.is_none() {
            // Dynamically register the cancel shortcut in a separate task to avoid deadlock
            shortcut::register_cancel_shortcut(app);
        } else {
            // Starting failed (for example due to blocked microphone permissions).
            // Revert UI state so we don't stay stuck in the recording overlay.
            tm.cancel_stream();
            utils::hide_recording_overlay(app);
            change_tray_icon(app, TrayIconState::Idle);
            if let Some(err) = recording_error {
                let error_type = if is_microphone_access_denied(&err) {
                    "microphone_permission_denied"
                } else if is_no_input_device_error(&err) {
                    "no_input_device"
                } else {
                    "unknown"
                };
                let _ = app.emit(
                    "recording-error",
                    RecordingErrorEvent {
                        error_type: error_type.to_string(),
                        detail: Some(err),
                    },
                );
            }
        }

        debug!(
            "TranscribeAction::start completed in {:?}",
            start_time.elapsed()
        );
    }

    fn stop(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        // Unregister the cancel shortcut when transcription stops
        shortcut::unregister_cancel_shortcut(app);

        let stop_time = Instant::now();
        debug!("TranscribeAction::stop called for binding: {}", binding_id);

        let ah = app.clone();
        let rm = Arc::clone(&app.state::<Arc<AudioRecordingManager>>());
        let tm = Arc::clone(&app.state::<Arc<TranscriptionManager>>());
        let hm = Arc::clone(&app.state::<Arc<HistoryManager>>());

        change_tray_icon(app, TrayIconState::Transcribing);
        // Stop should give immediate visual feedback. Live streaming can keep
        // the larger panel, but it still switches from listening to a working
        // spinner while the stream finalizes. Non-streaming paths use the
        // compact transcribing pill (None no-ops in show_*).
        let style = get_settings(app).overlay_style;
        // Capture this before finalizing the stream so every later working state
        // targets the same overlay that was shown for this transcription.
        let use_streaming_overlay = should_use_streaming_overlay(style, tm.is_streaming());
        if use_streaming_overlay {
            tm.emit_stream_working(StreamWorkKind::Transcribing);
        } else {
            show_transcribing_overlay(app);
        }

        // Unmute before playing audio feedback so the stop sound is audible
        rm.remove_mute();

        // Play audio feedback for recording stop
        play_feedback_sound(app, SoundType::Stop);

        let binding_id = binding_id.to_string(); // Clone binding_id for the async task
        let settings = get_settings(app);
        let post_process = if settings.post_process_enabled {
            if settings.always_post_process {
                !self.post_process
            } else {
                self.post_process
            }
        } else {
            false
        };
        let cancel_generation = rm.cancel_generation();

        tauri::async_runtime::spawn(async move {
            let _guard = FinishGuard(ah.clone());
            debug!(
                "Starting async transcription task for binding: {}",
                binding_id
            );

            let stop_recording_time = Instant::now();
            if let Some(samples) = rm.stop_recording(&binding_id, cancel_generation) {
                debug!(
                    "Recording stopped and samples retrieved in {:?}, sample count: {}",
                    stop_recording_time.elapsed(),
                    samples.len()
                );

                if rm.was_cancelled_since(cancel_generation) {
                    debug!("Transcription operation cancelled after recording stop");
                    tm.cancel_stream();
                    utils::hide_recording_overlay(&ah);
                    change_tray_icon(&ah, TrayIconState::Idle);
                    return;
                }

                if samples.is_empty() {
                    debug!("Recording produced no audio samples; skipping persistence");
                    // Tear down any streaming worker so its channel doesn't leak
                    // and block the next start_stream.
                    tm.cancel_stream();
                    utils::hide_recording_overlay(&ah);
                    change_tray_icon(&ah, TrayIconState::Idle);
                } else {
                    // Save WAV concurrently with transcription
                    let sample_count = samples.len();
                    let file_name = format!("handy-{}.wav", chrono::Utc::now().timestamp());
                    let wav_path = hm.recordings_dir().join(&file_name);
                    let wav_path_for_verify = wav_path.clone();
                    let samples_for_wav = samples.clone();
                    let wav_handle = tauri::async_runtime::spawn_blocking(move || {
                        crate::audio_toolkit::save_wav_file(&wav_path, &samples_for_wav)
                    });

                    // Transcribe concurrently with WAV save. If a live stream was
                    // running, finalize it and use its text (all audio was already
                    // fed to the stream); otherwise batch-transcribe the samples.
                    let transcription_time = Instant::now();
                    let transcription_result = match tm.finalize_stream() {
                        // A finalized stream with usable text wins. An empty result
                        // (no active stream, produced nothing, or a finalize error
                        // after the engine was returned) falls back to a full batch
                        // transcription of the same audio. A finalize timeout is
                        // surfaced instead — the worker may still hold the engine,
                        // so a batch fallback would contend with it.
                        Ok(Some(text)) if !text.trim().is_empty() => Ok(text),
                        Ok(_) => tm.transcribe(samples),
                        Err(err) => Err(err),
                    };

                    // Await WAV save and verify
                    let wav_saved = match wav_handle.await {
                        Ok(Ok(())) => {
                            match crate::audio_toolkit::verify_wav_file(
                                &wav_path_for_verify,
                                sample_count,
                            ) {
                                Ok(()) => true,
                                Err(e) => {
                                    error!("WAV verification failed: {}", e);
                                    false
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            error!("Failed to save WAV file: {}", e);
                            false
                        }
                        Err(e) => {
                            error!("WAV save task panicked: {}", e);
                            false
                        }
                    };

                    if rm.was_cancelled_since(cancel_generation) {
                        debug!("Transcription operation cancelled before output handling");
                        utils::hide_recording_overlay(&ah);
                        change_tray_icon(&ah, TrayIconState::Idle);
                        return;
                    }

                    match transcription_result {
                        Ok(transcription) => {
                            debug!(
                                "Transcription completed in {:?}: '{}'",
                                transcription_time.elapsed(),
                                transcription
                            );

                            if post_process {
                                if use_streaming_overlay {
                                    tm.emit_stream_working(StreamWorkKind::Polishing);
                                } else {
                                    show_processing_overlay(&ah);
                                }
                            }
                            let Some(processed) = complete_unless_cancelled(
                                process_transcription_output(&ah, &transcription, post_process),
                                || rm.was_cancelled_since(cancel_generation),
                            )
                            .await
                            else {
                                debug!("Transcription operation cancelled during output handling");
                                utils::hide_recording_overlay(&ah);
                                change_tray_icon(&ah, TrayIconState::Idle);
                                return;
                            };

                            if rm.was_cancelled_since(cancel_generation) {
                                debug!("Transcription operation cancelled before paste");
                                utils::hide_recording_overlay(&ah);
                                change_tray_icon(&ah, TrayIconState::Idle);
                                return;
                            }

                            // Save to history if WAV was saved
                            if wav_saved {
                                if let Err(err) = hm.save_entry(
                                    file_name,
                                    transcription,
                                    post_process,
                                    processed.post_processed_text.clone(),
                                    processed.post_process_prompt.clone(),
                                ) {
                                    error!("Failed to save history entry: {}", err);
                                }
                            }

                            if processed.final_text.is_empty() {
                                utils::hide_recording_overlay(&ah);
                                change_tray_icon(&ah, TrayIconState::Idle);
                            } else {
                                let ah_clone = ah.clone();
                                let paste_time = Instant::now();
                                let final_text = processed.final_text;
                                let rm_for_paste = Arc::clone(&rm);
                                ah.run_on_main_thread(move || {
                                    if rm_for_paste.was_cancelled_since(cancel_generation) {
                                        debug!("Transcription operation cancelled before paste");
                                        utils::hide_recording_overlay(&ah_clone);
                                        change_tray_icon(&ah_clone, TrayIconState::Idle);
                                        return;
                                    }

                                    match utils::paste(final_text, ah_clone.clone()) {
                                        Ok(()) => debug!(
                                            "Text pasted successfully in {:?}",
                                            paste_time.elapsed()
                                        ),
                                        Err(e) => {
                                            error!("Failed to paste transcription: {}", e);
                                            let _ = ah_clone.emit("paste-error", ());
                                        }
                                    }
                                    utils::hide_recording_overlay(&ah_clone);
                                    change_tray_icon(&ah_clone, TrayIconState::Idle);
                                })
                                .unwrap_or_else(|e| {
                                    error!("Failed to run paste on main thread: {:?}", e);
                                    utils::hide_recording_overlay(&ah);
                                    change_tray_icon(&ah, TrayIconState::Idle);
                                });
                            }
                        }
                        Err(err) => {
                            if rm.was_cancelled_since(cancel_generation) {
                                debug!(
                                    "Transcription operation cancelled after transcription error"
                                );
                                utils::hide_recording_overlay(&ah);
                                change_tray_icon(&ah, TrayIconState::Idle);
                                return;
                            }

                            error!("Transcription failed: {}", err);
                            // Surface the failure to the UI (toast). The full
                            // message is also in handy.log via the line above.
                            let _ = ah.emit("transcription-error", err.to_string());
                            // Save entry with empty text so user can retry
                            if wav_saved {
                                if let Err(save_err) = hm.save_entry(
                                    file_name,
                                    String::new(),
                                    post_process,
                                    None,
                                    None,
                                ) {
                                    error!("Failed to save failed history entry: {}", save_err);
                                }
                            }
                            utils::hide_recording_overlay(&ah);
                            change_tray_icon(&ah, TrayIconState::Idle);
                        }
                    }
                }
            } else {
                debug!("No samples retrieved from recording stop");
                // Tear down any streaming worker so its channel doesn't leak.
                tm.cancel_stream();
                utils::hide_recording_overlay(&ah);
                change_tray_icon(&ah, TrayIconState::Idle);
            }
        });

        debug!(
            "TranscribeAction::stop completed in {:?}",
            stop_time.elapsed()
        );
    }
}

// Cancel Action
struct CancelAction;

impl ShortcutAction for CancelAction {
    fn start(&self, app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        utils::cancel_current_operation(app);
    }

    fn stop(&self, _app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        // Nothing to do on stop for cancel
    }
}

// Test Action
struct TestAction;

impl ShortcutAction for TestAction {
    fn start(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str) {
        log::info!(
            "Shortcut ID '{}': Started - {} (App: {})", // Changed "Pressed" to "Started" for consistency
            binding_id,
            shortcut_str,
            app.package_info().name
        );
    }

    fn stop(&self, app: &AppHandle, binding_id: &str, shortcut_str: &str) {
        log::info!(
            "Shortcut ID '{}': Stopped - {} (App: {})",
            binding_id,
            shortcut_str,
            app.package_info().name
        );
    }
}

struct WritingToolsAction {
    allow_auto_select: bool,
}

impl ShortcutAction for WritingToolsAction {
    fn start(&self, app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        log::info!(
            "WritingToolsAction::start called (allow_auto_select: {})",
            self.allow_auto_select
        );
        let app_handle = app.clone();
        let allow_auto_select_action = self.allow_auto_select;

        tauri::async_runtime::spawn(async move {
            let clipboard = app_handle.clipboard();
            let previous_text = clipboard.read_text().ok();
            let sentinel = "__HANDY_WT_MARKER_9981__";
            let mut captured_text = String::new();
            let mut is_full_field_capture = false;

            let settings = crate::settings::get_settings(&app_handle);
            let allow_auto_select =
                allow_auto_select_action && settings.writing_tools_auto_select_full_field;

            // Step 1: Query AX text selection FIRST, before showing the overlay.
            let ax_result = crate::input::get_selected_text_ax();
            log::info!("[WritingTools] AX query result: {:?}", ax_result);

            let mouse_pos = crate::input::get_cursor_position(&app_handle).unwrap_or((400, 300));
            utils::show_writing_tools_overlay_loading(&app_handle, mouse_pos.0, mouse_pos.1);

            match ax_result {
                crate::input::AxTextResult::Selection(text) => {
                    captured_text = text;
                    log::info!(
                        "[WritingTools] AX captured highlighted text: {} chars",
                        captured_text.len()
                    );
                    let _ = app_handle.emit("writing-tools-text-captured", captured_text.clone());
                    utils::focus_writing_tools_overlay(&app_handle);
                }
                crate::input::AxTextResult::NoSelection => {
                    // Focused UI element was found, but NO text is highlighted (selection range length is 0).
                    if allow_auto_select {
                        log::info!(
                            "[WritingTools] No text highlighted; auto-select enabled, trying Select All (Cmd+A + Cmd+C)..."
                        );
                        let _ = clipboard.write_text(sentinel.to_string());
                        tokio::time::sleep(Duration::from_millis(40)).await;

                        if let Some(enigo_state) = app_handle.try_state::<crate::input::EnigoState>() {
                            if let Ok(mut enigo) = enigo_state.0.lock() {
                                let _ = crate::input::send_select_all_ctrl_a(&mut enigo, 50);
                            }
                            tokio::time::sleep(Duration::from_millis(60)).await;
                            if let Ok(mut enigo) = enigo_state.0.lock() {
                                let _ = crate::input::send_copy_ctrl_c(&mut enigo, 50);
                            }
                        }

                        tokio::time::sleep(Duration::from_millis(60)).await;
                        let clip_read = clipboard.read_text().ok().unwrap_or_default();
                        if clip_read != sentinel && !clip_read.trim().is_empty() {
                            captured_text = clip_read;
                            is_full_field_capture = true;
                            log::info!(
                                "[WritingTools] Select All captured full field: {} chars",
                                captured_text.len()
                            );
                            let _ = app_handle.emit("writing-tools-text-captured", captured_text.clone());
                        } else {
                            let _ = app_handle.emit("writing-tools-text-captured", String::new());
                        }
                    } else {
                        log::info!(
                            "[WritingTools] No text highlighted; auto-select full field skipped (action_allows: {}, setting_enabled: {}).",
                            allow_auto_select_action,
                            settings.writing_tools_auto_select_full_field
                        );
                        let _ = app_handle.emit("writing-tools-text-captured", String::new());
                    }
                    utils::focus_writing_tools_overlay(&app_handle);
                }
                crate::input::AxTextResult::NotSupported => {
                    // Non-AX application or AX failed: fallback to Cmd+C
                    log::info!("[WritingTools] AX not supported - trying Cmd+C fallback on focused app...");
                    let _ = clipboard.write_text(sentinel.to_string());
                    tokio::time::sleep(Duration::from_millis(60)).await;

                    if let Some(enigo_state) = app_handle.try_state::<crate::input::EnigoState>() {
                        if let Ok(mut enigo) = enigo_state.0.lock() {
                            let _ = crate::input::send_copy_ctrl_c(&mut enigo, 50);
                        }
                    }

                    tokio::time::sleep(Duration::from_millis(60)).await;
                    let clip_read = clipboard.read_text().ok().unwrap_or_default();

                    if clip_read != sentinel && !clip_read.trim().is_empty() {
                        captured_text = clip_read;
                        log::info!(
                            "[WritingTools] Cmd+C captured highlighted text: {} chars",
                            captured_text.len()
                        );
                        let _ = app_handle.emit("writing-tools-text-captured", captured_text.clone());
                    } else if allow_auto_select {
                        log::info!(
                            "[WritingTools] Cmd+C empty; auto-select enabled, trying Select All (Cmd+A + Cmd+C)..."
                        );
                        let _ = clipboard.write_text(sentinel.to_string());
                        tokio::time::sleep(Duration::from_millis(40)).await;

                        if let Some(enigo_state) = app_handle.try_state::<crate::input::EnigoState>() {
                            if let Ok(mut enigo) = enigo_state.0.lock() {
                                let _ = crate::input::send_select_all_ctrl_a(&mut enigo, 50);
                            }
                            tokio::time::sleep(Duration::from_millis(60)).await;
                            if let Ok(mut enigo) = enigo_state.0.lock() {
                                let _ = crate::input::send_copy_ctrl_c(&mut enigo, 50);
                            }
                        }

                        tokio::time::sleep(Duration::from_millis(60)).await;
                        let clip_read = clipboard.read_text().ok().unwrap_or_default();
                        if clip_read != sentinel && !clip_read.trim().is_empty() {
                            captured_text = clip_read;
                            is_full_field_capture = true;
                            log::info!(
                                "[WritingTools] Select All captured full field: {} chars",
                                captured_text.len()
                            );
                            let _ = app_handle.emit("writing-tools-text-captured", captured_text.clone());
                        } else {
                            let _ = app_handle.emit("writing-tools-text-captured", String::new());
                        }
                    } else {
                        log::info!(
                            "[WritingTools] Nothing captured; auto-select full field skipped."
                        );
                        let _ = app_handle.emit("writing-tools-text-captured", String::new());
                    }
                    utils::focus_writing_tools_overlay(&app_handle);
                }
            }

            // Step 6: Store final captured text and full-field flag in state
            if let Some(state) =
                app_handle.try_state::<crate::commands::writing_tools::WritingToolsState>()
            {
                if let Ok(mut text_guard) = state.text.lock() {
                    *text_guard = captured_text.clone();
                }
                if let Ok(mut ff_guard) = state.is_full_field.lock() {
                    *ff_guard = is_full_field_capture;
                }
            }

            // Step 7: Restore previous clipboard if no full-field capture was done
            if captured_text.trim().is_empty() || !is_full_field_capture {
                if let Some(ref old) = previous_text {
                    let _ = clipboard.write_text(old.clone());
                }
            }

            log::info!(
                "[WritingTools] Capture complete: {} chars (full_field: {})",
                captured_text.len(),
                is_full_field_capture
            );
        });
    }

    fn stop(&self, _app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {}
}

// Transcribe with External API Action
struct TranscribeExternalApiAction;

impl ShortcutAction for TranscribeExternalApiAction {
    fn start(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        let start_time = Instant::now();
        debug!(
            "TranscribeExternalApiAction::start called for binding: {}",
            binding_id
        );

        let rm = app.state::<Arc<AudioRecordingManager>>();
        let rm_clone = Arc::clone(&rm);
        std::thread::spawn(move || {
            if let Err(e) = rm_clone.preload_vad() {
                debug!("VAD pre-load failed: {}", e);
            }
        });

        let binding_id = binding_id.to_string();
        change_tray_icon(app, TrayIconState::Recording);

        let settings = get_settings(app);
        let is_always_on = settings.always_on_microphone;

        let vad_policy = if !settings.vad_enabled {
            VadPolicy::Disabled
        } else {
            VadPolicy::Offline
        };

        match settings.overlay_style {
            OverlayStyle::Live | OverlayStyle::Minimal => show_recording_overlay(app),
            OverlayStyle::None => {}
        }

        let mut recording_error: Option<String> = None;
        if is_always_on {
            let rm_clone = Arc::clone(&rm);
            let app_clone = app.clone();
            std::thread::spawn(move || {
                play_feedback_sound_blocking(&app_clone, SoundType::Start);
                rm_clone.apply_mute();
            });

            if let Err(e) = rm.try_start_recording(&binding_id, vad_policy) {
                debug!("Recording failed: {}", e);
                recording_error = Some(e);
            }
        } else {
            match rm.try_start_recording(&binding_id, vad_policy) {
                Ok(()) => {
                    let app_clone = app.clone();
                    let rm_clone = Arc::clone(&rm);
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        play_feedback_sound_blocking(&app_clone, SoundType::Start);
                        rm_clone.apply_mute();
                    });
                }
                Err(e) => {
                    debug!("Failed to start recording: {}", e);
                    recording_error = Some(e);
                }
            }
        }

        if recording_error.is_none() {
            shortcut::register_cancel_shortcut(app);
        } else {
            utils::hide_recording_overlay(app);
            change_tray_icon(app, TrayIconState::Idle);
            if let Some(err) = recording_error {
                let error_type = if is_microphone_access_denied(&err) {
                    "microphone_permission_denied"
                } else if is_no_input_device_error(&err) {
                    "no_input_device"
                } else {
                    "unknown"
                };
                let _ = app.emit(
                    "recording-error",
                    RecordingErrorEvent {
                        error_type: error_type.to_string(),
                        detail: Some(err),
                    },
                );
            }
        }

        debug!(
            "TranscribeExternalApiAction::start completed in {:?}",
            start_time.elapsed()
        );
    }

    fn stop(&self, app: &AppHandle, binding_id: &str, _shortcut_str: &str) {
        shortcut::unregister_cancel_shortcut(app);
        let stop_time = Instant::now();
        debug!(
            "TranscribeExternalApiAction::stop called for binding: {}",
            binding_id
        );

        let ah = app.clone();
        let rm = Arc::clone(&app.state::<Arc<AudioRecordingManager>>());
        let hm = Arc::clone(&app.state::<Arc<HistoryManager>>());

        change_tray_icon(app, TrayIconState::Transcribing);
        show_transcribing_overlay(app);

        rm.remove_mute();
        play_feedback_sound(app, SoundType::Stop);

        let binding_id = binding_id.to_string();
        let settings = get_settings(app);
        let cancel_generation = rm.cancel_generation();

        tauri::async_runtime::spawn(async move {
            let _guard = FinishGuard(ah.clone());
            if let Some(samples) = rm.stop_recording(&binding_id, cancel_generation) {
                if rm.was_cancelled_since(cancel_generation) || samples.is_empty() {
                    utils::hide_recording_overlay(&ah);
                    change_tray_icon(&ah, TrayIconState::Idle);
                    return;
                }

                let sample_count = samples.len();
                let file_name = format!("handy-{}.wav", chrono::Utc::now().timestamp());
                let wav_path = hm.recordings_dir().join(&file_name);
                let wav_path_verify = wav_path.clone();
                let samples_wav = samples.clone();
                let wav_handle = tauri::async_runtime::spawn_blocking(move || {
                    crate::audio_toolkit::save_wav_file(&wav_path, &samples_wav)
                });

                let transcription_result =
                    crate::external_audio_client::transcribe_audio_via_external_api(
                        &settings.external_api_url,
                        &settings.external_api_key,
                        &settings.external_api_model,
                        &settings.external_api_language,
                        &settings.external_api_prompt,
                        &settings.custom_words,
                        &samples,
                    )
                    .await;

                let wav_saved = match wav_handle.await {
                    Ok(Ok(())) => {
                        crate::audio_toolkit::verify_wav_file(&wav_path_verify, sample_count)
                            .is_ok()
                    }
                    _ => false,
                };

                if rm.was_cancelled_since(cancel_generation) {
                    utils::hide_recording_overlay(&ah);
                    change_tray_icon(&ah, TrayIconState::Idle);
                    return;
                }

                match transcription_result {
                    Ok(transcription) => {
                        debug!("External API Transcription success: '{}'", transcription);

                        let post_process = if settings.external_api_bypass_post_process {
                            false
                        } else {
                            settings.post_process_enabled
                        };

                        if post_process {
                            show_processing_overlay(&ah);
                        }

                        let Some(processed) = complete_unless_cancelled(
                            process_transcription_output(&ah, &transcription, post_process),
                            || rm.was_cancelled_since(cancel_generation),
                        )
                        .await
                        else {
                            debug!("External API transcription cancelled during output handling");
                            utils::hide_recording_overlay(&ah);
                            change_tray_icon(&ah, TrayIconState::Idle);
                            return;
                        };

                        if wav_saved {
                            let _ = hm.save_entry(
                                file_name,
                                transcription,
                                post_process,
                                processed.post_processed_text.clone(),
                                processed.post_process_prompt.clone(),
                            );
                        }

                        if processed.final_text.is_empty() {
                            utils::hide_recording_overlay(&ah);
                            change_tray_icon(&ah, TrayIconState::Idle);
                        } else {
                            let ah_clone = ah.clone();
                            let rm_paste = Arc::clone(&rm);
                            let final_text = processed.final_text;
                            ah.run_on_main_thread(move || {
                                if rm_paste.was_cancelled_since(cancel_generation) {
                                    utils::hide_recording_overlay(&ah_clone);
                                    change_tray_icon(&ah_clone, TrayIconState::Idle);
                                    return;
                                }
                                match utils::paste(final_text, ah_clone.clone()) {
                                    Ok(()) => {
                                        debug!("External API transcription pasted successfully")
                                    }
                                    Err(e) => {
                                        error!("Failed to paste transcription: {}", e);
                                        let _ = ah_clone.emit("paste-error", ());
                                    }
                                }
                                utils::hide_recording_overlay(&ah_clone);
                                change_tray_icon(&ah_clone, TrayIconState::Idle);
                            })
                            .unwrap_or_else(|e| {
                                error!("Failed main thread paste: {:?}", e);
                                utils::hide_recording_overlay(&ah);
                                change_tray_icon(&ah, TrayIconState::Idle);
                            });
                        }
                    }
                    Err(err) => {
                        error!("External API transcription failed: {}", err);
                        let _ = ah.emit("transcription-error", err.to_string());
                        if wav_saved {
                            let _ = hm.save_entry(file_name, String::new(), false, None, None);
                        }
                        utils::hide_recording_overlay(&ah);
                        change_tray_icon(&ah, TrayIconState::Idle);
                    }
                }
            } else {
                utils::hide_recording_overlay(&ah);
                change_tray_icon(&ah, TrayIconState::Idle);
            }
        });

        debug!(
            "TranscribeExternalApiAction::stop completed in {:?}",
            stop_time.elapsed()
        );
    }
}

// Static Action Map
pub static ACTION_MAP: Lazy<HashMap<String, Arc<dyn ShortcutAction>>> = Lazy::new(|| {
    let mut map = HashMap::new();
    map.insert(
        "transcribe".to_string(),
        Arc::new(TranscribeAction {
            post_process: false,
        }) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "transcribe_with_post_process".to_string(),
        Arc::new(TranscribeAction { post_process: true }) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "transcribe_with_external_api".to_string(),
        Arc::new(TranscribeExternalApiAction) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "cancel".to_string(),
        Arc::new(CancelAction) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "writing_tools".to_string(),
        Arc::new(WritingToolsAction {
            allow_auto_select: true,
        }) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "writing_tools_no_auto_select".to_string(),
        Arc::new(WritingToolsAction {
            allow_auto_select: false,
        }) as Arc<dyn ShortcutAction>,
    );
    map.insert(
        "test".to_string(),
        Arc::new(TestAction) as Arc<dyn ShortcutAction>,
    );
    map
});

#[cfg(test)]
mod tests {
    use super::{
        complete_unless_cancelled, is_blank_transcription, should_use_streaming_overlay,
        strip_think_block,
    };
    use crate::settings::OverlayStyle;
    use std::future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn blank_transcription_is_detected() {
        assert!(is_blank_transcription(""));
        assert!(is_blank_transcription("   "));
        assert!(is_blank_transcription("\t\n  \r\n"));
    }

    #[test]
    fn non_blank_transcription_is_kept() {
        assert!(!is_blank_transcription("hello"));
        assert!(!is_blank_transcription("  hello  "));
    }

    #[test]
    fn completed_operation_returns_its_output() {
        let result = tauri::async_runtime::block_on(complete_unless_cancelled(
            future::ready("done"),
            || false,
        ));

        assert_eq!(result, Some("done"));
    }

    #[test]
    fn pending_operation_stops_after_cancellation() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_thread = Arc::clone(&cancelled);
        let cancel_thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            cancelled_for_thread.store(true, Ordering::Release);
        });

        let result = tauri::async_runtime::block_on(complete_unless_cancelled(
            future::pending::<()>(),
            || cancelled.load(Ordering::Acquire),
        ));

        cancel_thread.join().unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn leading_think_block_is_stripped() {
        assert_eq!(
            strip_think_block("<think>pondering...</think>Cleaned text."),
            "Cleaned text."
        );
        assert_eq!(
            strip_think_block("  \n<think>multi\nline</think>\n  Cleaned text."),
            "Cleaned text."
        );
    }

    #[test]
    fn content_without_think_block_is_unchanged() {
        assert_eq!(strip_think_block("Cleaned text."), "Cleaned text.");
        assert_eq!(
            strip_think_block("Mentions <think> mid-sentence."),
            "Mentions <think> mid-sentence."
        );
        // Unclosed block: leave untouched rather than guess
        assert_eq!(
            strip_think_block("<think>never closed"),
            "<think>never closed"
        );
    }

    #[test]
    fn live_overlay_uses_streaming_states_only_for_streaming_models() {
        assert!(should_use_streaming_overlay(OverlayStyle::Live, true));
        assert!(!should_use_streaming_overlay(OverlayStyle::Live, false));
        assert!(!should_use_streaming_overlay(OverlayStyle::Minimal, true));
        assert!(!should_use_streaming_overlay(OverlayStyle::None, true));
    }

    #[test]
    fn build_system_prompt_with_custom_words() {
        let custom_words = vec!["DropFlow".to_string(), "Handy".to_string()];

        // Implicit injection
        let prompt = "Proofread text: ${output}";
        let result = super::build_system_prompt(prompt, &custom_words, true);
        assert!(result.contains("Custom Words / Proper Nouns:\nDropFlow, Handy"));
        assert!(result.contains("Standardize any phonetically similar words"));
        assert!(!result.contains("${output}"));

        // Explicit placeholder replacement
        let prompt_with_var = "Vocabulary: ${custom_words}\nProofread: ${output}";
        let result_var = super::build_system_prompt(prompt_with_var, &custom_words, true);
        assert_eq!(result_var, "Vocabulary: DropFlow, Handy\nProofread:");

        // Empty custom words
        let empty_words: Vec<String> = vec![];
        let result_empty = super::build_system_prompt(prompt_with_var, &empty_words, true);
        assert_eq!(result_empty, "Vocabulary: \nProofread:");
    }

    #[test]
    fn strip_system_prompt_echo_strips_instructions() {
        let echoed_only = "Custom Words / Proper Nouns:\nRihanoor, CartConverta, DropFlow, Protik\nInstruction: Standardize any phonetically similar words, typos, misspellings, or split words (e.g., 'drop flow' or 'dropflow') to match the exact spelling and capitalization of the Custom Words listed above.";
        assert!(super::strip_system_prompt_echo(echoed_only).is_err());

        let echoed_with_content = "Custom Words / Proper Nouns:\nRihanoor, CartConverta, DropFlow, Protik\nInstruction: Standardize any phonetically similar words, typos, misspellings, or split words (e.g., 'drop flow' or 'dropflow') to match the exact spelling and capitalization of the Custom Words listed above.\n\nTranslated text here.";
        assert_eq!(
            super::strip_system_prompt_echo(echoed_with_content).unwrap(),
            "Translated text here."
        );

        let clean_text = "This is a normal translation output.";
        assert_eq!(
            super::strip_system_prompt_echo(clean_text).unwrap(),
            "This is a normal translation output."
        );
    }
}
