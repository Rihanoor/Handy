use crate::actions::post_process_with_custom_prompt;
use crate::settings::{get_settings, write_settings, WritingToolAction};
use crate::utils::{hide_writing_tools_overlay, paste};
use log::{debug, error, warn};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Holds the captured selected text so the frontend can always retrieve it
/// even if it missed the initial Tauri event.
pub struct WritingToolsState(pub Mutex<String>);

/// Stores the PID of the app that was frontmost when Writing Tools was invoked.
/// On macOS we re-activate this app before pasting so Cmd+V goes to the right place.
pub struct WritingToolsPreviousApp(pub Mutex<i32>);

/// Called from overlay.rs just before showing the Writing Tools window.
/// Saves the currently frontmost app's PID so we can restore focus before pasting.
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
/// Returns the delay (ms) the caller should sleep before pasting.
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
        state.0.lock().map(|g| g.clone()).unwrap_or_default()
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
            state.0.lock().map(|g| g.clone()).unwrap_or_default()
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

    post_process_with_custom_prompt(&settings, &effective_text, &prompt).await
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

    let app_clone = app.clone();
    app.run_on_main_thread(move || {
        std::thread::sleep(std::time::Duration::from_millis(focus_delay_ms));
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
