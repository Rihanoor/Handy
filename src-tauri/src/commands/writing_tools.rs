use crate::actions::execute_writing_tool_prompt;
use crate::settings::{get_settings, write_settings, WritingToolAction};
use crate::utils::{hide_writing_tools_overlay, paste};
use log::{debug, error, warn};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Holds the captured selected text and metadata so the frontend can always retrieve it.
pub struct WritingToolsState {
    pub text: Mutex<String>,
    pub is_full_field: Mutex<bool>,
}

/// Stores the PID of the app that was frontmost when Writing Tools was invoked.
/// On macOS we re-activate this app before pasting so Cmd+V goes to the right place.
pub struct WritingToolsPreviousApp(pub Mutex<i32>);

/// Called from overlay.rs inside run_on_main_thread, before window.show(),
/// so the macOS frontmost app PID is reliably captured on the main thread.
#[cfg(target_os = "macos")]
pub fn save_frontmost_app(app: &AppHandle) {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;

    let pid: i32 = autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let frontmost = workspace.frontmostApplication();
        frontmost
            .map(|a| a.processIdentifier())
            .unwrap_or(0)
    });

    if pid != 0 {
        if let Some(state) = app.try_state::<WritingToolsPreviousApp>() {
            if let Ok(mut guard) = state.0.lock() {
                *guard = pid;
                debug!("WritingTools: saved frontmost app PID={}", pid);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn save_frontmost_app(_app: &AppHandle) {}

/// Re-activates the previously saved frontmost app so focus returns there before pasting.
/// Returns the delay (ms) the caller should sleep before the OS finishes the focus switch.
#[cfg(target_os = "macos")]
fn restore_previous_app(app: &AppHandle) -> u64 {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

    let pid = if let Some(state) = app.try_state::<WritingToolsPreviousApp>() {
        state.0.lock().map(|g| *g).unwrap_or(0)
    } else {
        0
    };

    if pid == 0 {
        warn!("WritingTools: no previous app PID saved, skipping focus restore");
        return 200;
    }

    autoreleasepool(|_| {
        let running_app =
            NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
        if let Some(app_ref) = running_app {
            #[allow(deprecated)]
            let _ = app_ref.activateWithOptions(
                NSApplicationActivationOptions::ActivateIgnoringOtherApps,
            );
            debug!("WritingTools: restored focus to PID={}", pid);
        } else {
            warn!("WritingTools: could not find running app with PID={}", pid);
        }
    });

    150 // ms to wait for the OS to complete the focus switch
}

#[cfg(not(target_os = "macos"))]
fn restore_previous_app(_app: &AppHandle) -> u64 {
    50
}

#[tauri::command]
#[specta::specta]
pub fn get_writing_tools_captured_text(app: AppHandle) -> String {
    if let Some(state) = app.try_state::<WritingToolsState>() {
        state.text.lock().map(|g| g.clone()).unwrap_or_default()
    } else {
        String::new()
    }
}

#[tauri::command]
#[specta::specta]
pub async fn process_writing_tool(
    app: AppHandle,
    action_id: String,
    text: String,
) -> Result<String, String> {
    let effective_text = if text.trim().is_empty() {
        if let Some(state) = app.try_state::<WritingToolsState>() {
            state.text.lock().map(|g| g.clone()).unwrap_or_default()
        } else {
            text
        }
    } else {
        text
    };

    debug!(
        "process_writing_tool called with action_id: {}, effective_text len: {}",
        action_id,
        effective_text.len()
    );

    let settings = get_settings(&app);
    let prompt = settings
        .writing_tools_actions
        .iter()
        .find(|a| a.id == action_id)
        .map(|a| a.prompt.clone())
        .ok_or_else(|| format!("Writing tool action '{}' not found", action_id))?;

    execute_writing_tool_prompt(&settings, &effective_text, &prompt).await
}

#[tauri::command]
#[specta::specta]
pub async fn process_custom_writing_tool(
    app: AppHandle,
    instruction: String,
    text: String,
    current_result: Option<String>,
) -> Result<String, String> {
    let mut effective_text = if text.trim().is_empty() {
        if let Some(state) = app.try_state::<WritingToolsState>() {
            state.text.lock().map(|g| g.clone()).unwrap_or_default()
        } else {
            text
        }
    } else {
        text
    };

    if effective_text.trim().is_empty() {
        if let Some(ref prev) = current_result {
            if !prev.trim().is_empty() {
                effective_text = prev.clone();
            }
        }
    }

    debug!(
        "process_custom_writing_tool called with instruction: '{}', effective_text len: {}",
        instruction,
        effective_text.len()
    );

    let prompt = if let Some(prev) = current_result.filter(|p| !p.trim().is_empty()) {
        format!(
            "You are an AI writing assistant. The user previously transformed their text into the following draft:\n\n---\n{}\n---\n\nUser follow-up instruction: {}\n\nRules:\n1. Apply the user's requested change to the draft.\n2. If the user requests a translation or explanation into a target language (such as Hindi, Japanese, Spanish, French, etc.), provide ALL translated words and example sentences in that target language, BUT ALWAYS TYPED IN ENGLISH / LATIN SCRIPT (phonetic transliteration / Romanized alphabet). NEVER use native non-Latin scripts (like Devanagari 'धन्यवाद', Kanji/Kana, Cyrillic, or Arabic).\n3. For any foreign language example sentence, ALWAYS include a line right below it titled '**অর্থ**:' providing the clear Bangla translation (Bengali script) of that example sentence (e.g.:\n**Example**: Usne museebat ke saamne bahut sahas dikhaya.\n**অর্থ**: সে বিপদের সামনে অনেক সাহস দেখিয়েছে।).\n4. Output ONLY the modified text or response. No explanations, no preamble, no commentary.\n5. Preserve formatting as appropriate.",
            prev, instruction
        )
    } else {
        format!(
            "You are an AI writing assistant. Transform or respond to the user's text according to their instruction.\n\nInstruction: {}\n\nRules:\n1. If the user requests a translation or explanation into a target language (such as Hindi, Japanese, Spanish, French, etc.), provide ALL translated words and example sentences in that target language, BUT ALWAYS TYPED IN ENGLISH / LATIN SCRIPT (phonetic transliteration / Romanized alphabet). NEVER use native non-Latin scripts (like Devanagari 'धन्यवाद', Kanji/Kana, Cyrillic, or Arabic).\n2. For any foreign language example sentence, ALWAYS include a line right below it titled '**অর্থ**:' providing the clear Bangla translation (Bengali script) of that example sentence (e.g.:\n**Example**: Usne museebat ke saamne bahut sahas dikhaya.\n**অর্থ**: সে বিপদের সামনে অনেক সাহস দেখিয়েছে।).\n3. Output ONLY the modified text or response. No explanations, no preamble, no commentary.\n\n${{custom_words}}",
            instruction
        )
    };

    let settings = get_settings(&app);
    execute_writing_tool_prompt(&settings, &effective_text, &prompt).await
}

#[tauri::command]
#[specta::specta]
pub fn apply_writing_tool_result(app: AppHandle, text: String) -> Result<(), String> {
    // 1. Hide our overlay window immediately.
    hide_writing_tools_overlay(&app);
    crate::memory::trim_freed_memory();

    // 2. Re-activate the app that had focus before Writing Tools appeared,
    //    wait for the OS to complete the focus switch, then paste.
    //    This mirrors the WritingTools macOS app's "previousApplication.activate()" pattern.
    let focus_delay_ms = restore_previous_app(&app);

    let is_full_field = if let Some(state) = app.try_state::<WritingToolsState>() {
        state.is_full_field.lock().map(|g| *g).unwrap_or(false)
    } else {
        false
    };

    let app_clone = app.clone();
    app.run_on_main_thread(move || {
        std::thread::sleep(std::time::Duration::from_millis(focus_delay_ms));

        if is_full_field {
            debug!("WritingTools: full field capture detected, selecting all (Cmd+A) before paste");
            if let Some(enigo_state) = app_clone.try_state::<crate::input::EnigoState>() {
                if let Ok(mut enigo) = enigo_state.0.lock() {
                    let _ = crate::input::send_select_all_ctrl_a(&mut enigo, 30);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }

        if let Err(e) = paste(text, app_clone) {
            error!("Failed to paste writing tools result: {}", e);
        }
    })
    .map_err(|e| format!("Failed to run paste on main thread: {:?}", e))?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn close_writing_tools(app: AppHandle) -> Result<(), String> {
    hide_writing_tools_overlay(&app);
    crate::memory::trim_freed_memory();
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn update_writing_tools_actions(
    app: AppHandle,
    actions: Vec<WritingToolAction>,
) -> Result<(), String> {
    let mut settings = get_settings(&app);
    settings.writing_tools_actions = actions;
    write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn resize_writing_tools_overlay(app: AppHandle, height: f64) -> Result<(), String> {
    crate::overlay::resize_writing_tools_overlay(&app, height);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn undo_writing_tools_full_field_selection(app: AppHandle) -> Result<(), String> {
    let was_full_field = if let Some(state) = app.try_state::<WritingToolsState>() {
        if let Ok(mut guard) = state.is_full_field.lock() {
            let prev = *guard;
            *guard = false;
            prev
        } else {
            false
        }
    } else {
        false
    };

    if was_full_field {
        debug!("WritingTools: direct typing detected, un-selecting full field in external application");
        let focus_delay_ms = restore_previous_app(&app);
        let app_clone = app.clone();
        app.run_on_main_thread(move || {
            std::thread::sleep(std::time::Duration::from_millis(focus_delay_ms));
            if let Some(enigo_state) = app_clone.try_state::<crate::input::EnigoState>() {
                if let Ok(mut enigo) = enigo_state.0.lock() {
                    let _ = crate::input::send_unselect_right_arrow(&mut enigo);
                }
            }
        })
        .map_err(|e| format!("Failed to run undo selection on main thread: {:?}", e))?;
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn process_dictionary_lookup(
    app: AppHandle,
    text: String,
) -> Result<String, String> {
    let query = text.trim();
    if query.is_empty() {
        return Err("Please enter text to look up.".to_string());
    }

    let prompt = format!(
        "You are a bilingual English-Bangla dictionary and language assistant.\n\nAnalyze the following input word/phrase: \"{}\"\n\nRules:\n1. Detect whether the input is in English or Bangla (Bengali script or Banglish/Romanized Bangla).\n2. ALWAYS place **Meaning** FIRST at the very top. Capitalize the first letter of the meaning word (e.g. 'Courage' or 'সাহস'). Use a Markdown heading (###) for Meaning so it renders in a larger font size.\n3. If Bangla or Banglish input (e.g., 'Shahosh', 'sahos', or 'সহস'):\n   - Top line: ### **Meaning**: [English meaning starting with Capital letter]\n   - Second line: **Correct Bangla**: [Corrected Bangla word in Bengali script] ([Phonetic English spelling])\n   - Third line: **Example**: [Natural example sentence in English using the translated English word]\n4. If English input (e.g., 'courage'):\n   - Top line: ### **Meaning**: [Concise Bangla meaning in Bengali script] ([Phonetic English spelling starting with Capital letter])\n   - Second line: **Example**: [Natural example sentence in English using the input word]\n5. Format the output cleanly in Markdown:\n   - For Bangla or Banglish input:\n     ### **Meaning**: [English meaning starting with Capital letter]\n\n     **Correct Bangla**: [Corrected Bangla word] ([Phonetic English])  \n     **Example**: [Proper English sentence]\n   - For English input:\n     ### **Meaning**: [Bangla meaning] ([Phonetic English])\n\n     **Example**: [Proper English sentence]\n\nOutput ONLY the formatted result without explanations or preamble.",
        query
    );

    let settings = get_settings(&app);
    execute_writing_tool_prompt(&settings, query, &prompt).await
}

