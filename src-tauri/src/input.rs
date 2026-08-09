use enigo::{Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Wrapper for Enigo to store in Tauri's managed state.
/// Enigo is wrapped in a Mutex since it requires mutable access.
pub struct EnigoState(pub Mutex<Enigo>);

impl EnigoState {
    pub fn new() -> Result<Self, String> {
        let enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("Failed to initialize Enigo: {}", e))?;
        Ok(Self(Mutex::new(enigo)))
    }
}

/// Get the current mouse cursor position using the managed Enigo instance.
/// Returns None if the state is not available or if getting the location fails.
pub fn get_cursor_position(app_handle: &AppHandle) -> Option<(i32, i32)> {
    let enigo_state = app_handle.try_state::<EnigoState>()?;
    let enigo = enigo_state.0.lock().ok()?;
    enigo.location().ok()
}

#[derive(Debug, PartialEq, Eq)]
pub enum AxTextResult {
    /// Active text selection found with length > 0
    Selection(String),
    /// Focused UI element found, but no text is highlighted (selection range length == 0)
    NoSelection,
    /// Accessibility element not found or range attributes not supported
    NotSupported,
}

/// Reads the currently selected text using macOS System-Wide Accessibility APIs (AXUIElement).
#[cfg(target_os = "macos")]
pub fn get_selected_text_ax() -> AxTextResult {
    use core_foundation::base::{CFRelease, CFTypeRef, TCFType};
    use core_foundation::string::{CFString, CFStringRef};
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    type AXUIElementRef = *const c_void;
    type AXValueRef = *const c_void;
    type AXError = i32;

    #[allow(non_upper_case_globals)]
    const kAXValueTypeCFRange: u32 = 4;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateSystemWide() -> AXUIElementRef;
        fn AXUIElementCopyAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: *mut CFTypeRef,
        ) -> AXError;
        fn AXValueGetType(value: AXValueRef) -> u32;
        fn AXValueGetValue(
            value: AXValueRef,
            value_type: u32,
            value_ptr: *mut c_void,
        ) -> bool;
    }

    unsafe {
        let system_wide = AXUIElementCreateSystemWide();
        if system_wide.is_null() {
            log::warn!("[AX] AXUIElementCreateSystemWide returned null");
            return AxTextResult::NotSupported;
        }

        let focused_attr = CFString::new("AXFocusedUIElement");
        let mut focused_element_ref: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(
            system_wide,
            focused_attr.as_concrete_TypeRef(),
            &mut focused_element_ref,
        );

        if err != 0 || focused_element_ref.is_null() {
            log::warn!("[AX] Failed to get AXFocusedUIElement: err = {}", err);
            CFRelease(system_wide as CFTypeRef);
            return AxTextResult::NotSupported;
        }

        let focused_element = focused_element_ref as AXUIElementRef;

        // Check AXSelectedTextRange first if available.
        // If range.length == 0, we know for a fact no text is highlighted.
        let range_attr = CFString::new("AXSelectedTextRange");
        let mut range_ref: CFTypeRef = std::ptr::null();
        let range_err = AXUIElementCopyAttributeValue(
            focused_element,
            range_attr.as_concrete_TypeRef(),
            &mut range_ref,
        );

        if range_err == 0 && !range_ref.is_null() {
            let ax_val = range_ref as AXValueRef;
            if AXValueGetType(ax_val) == kAXValueTypeCFRange {
                let mut range = CFRange { location: 0, length: 0 };
                if AXValueGetValue(ax_val, kAXValueTypeCFRange, &mut range as *mut _ as *mut c_void) {
                    log::info!("[AX] AXSelectedTextRange: loc={}, len={}", range.location, range.length);
                    CFRelease(range_ref);
                    if range.length == 0 {
                        log::info!("[AX] AXSelectedTextRange length is 0 (no text highlighted)");
                        CFRelease(focused_element as CFTypeRef);
                        CFRelease(system_wide as CFTypeRef);
                        return AxTextResult::NoSelection;
                    }
                } else {
                    CFRelease(range_ref);
                }
            } else {
                CFRelease(range_ref);
            }
        }

        let selected_text_attr = CFString::new("AXSelectedText");
        let mut selected_text_ref: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(
            focused_element,
            selected_text_attr.as_concrete_TypeRef(),
            &mut selected_text_ref,
        );

        log::info!(
            "[AX] AXSelectedText query finished: err = {}, is_null = {}",
            err,
            selected_text_ref.is_null()
        );

        CFRelease(focused_element as CFTypeRef);
        CFRelease(system_wide as CFTypeRef);

        if err != 0 || selected_text_ref.is_null() {
            log::warn!("[AX] AXSelectedText is null or err = {}", err);
            return AxTextResult::NoSelection;
        }

        let cf_str = CFString::wrap_under_get_rule(selected_text_ref as CFStringRef);
        let result = cf_str.to_string();
        CFRelease(selected_text_ref);

        if result.trim().is_empty() {
            log::info!("[AX] Selected text string was empty");
            AxTextResult::NoSelection
        } else {
            log::info!(
                "[AX] Captured selected text via macOS Accessibility API: {} chars",
                result.len()
            );
            AxTextResult::Selection(result)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn get_selected_text_ax() -> AxTextResult {
    AxTextResult::NotSupported
}

/// Sends a Ctrl+V or Cmd+V paste command using platform-specific virtual key codes.
/// This ensures the paste works regardless of keyboard layout (e.g., Russian, AZERTY, DVORAK).
/// Note: On Wayland, this may not work - callers should check for Wayland and use alternative methods.
///
/// `hold_ms` is how long the modifier stays held after the V click before being
/// released. Most applications read the modifier from the V event's flags and
/// need no hold at all, but applications that poll global keyboard state when
/// handling the key need the modifier to still be down — the hold insures
/// against those. Callers that can detect a failed chord (e.g. the
/// receipt-sequenced paste path) may use a much shorter hold.
pub fn send_paste_ctrl_v(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // Release potential shortcut modifiers to ensure clean Cmd+V
        let _ = enigo.key(Key::Alt, enigo::Direction::Release);
        let _ = enigo.key(Key::Control, enigo::Direction::Release);
        let _ = enigo.key(Key::Shift, enigo::Direction::Release);

        enigo
            .key(Key::Meta, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Meta key: {}", e))?;
        enigo
            .key(Key::Other(9), enigo::Direction::Click) // 9 = kVK_ANSI_V
            .map_err(|e| format!("Failed to click V key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Meta, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Meta key: {}", e))?;

        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "windows")]
        let (modifier_key, v_key_code) = (Key::Control, Key::Other(0x56)); // VK_V
        #[cfg(target_os = "linux")]
        let (modifier_key, v_key_code) = (Key::Control, Key::Unicode('v'));

        enigo
            .key(modifier_key, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press modifier key: {}", e))?;
        enigo
            .key(v_key_code, enigo::Direction::Click)
            .map_err(|e| format!("Failed to click V key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(modifier_key, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release modifier key: {}", e))?;

        Ok(())
    }
}

/// Sends a Ctrl+C or Cmd+C copy command using platform-specific virtual key codes.
pub fn send_copy_ctrl_c(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // Release potential shortcut modifiers to ensure clean Cmd+C
        let _ = enigo.key(Key::Alt, enigo::Direction::Release);
        let _ = enigo.key(Key::Control, enigo::Direction::Release);
        let _ = enigo.key(Key::Shift, enigo::Direction::Release);

        enigo
            .key(Key::Meta, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Meta key: {}", e))?;
        enigo
            .key(Key::Other(8), enigo::Direction::Click) // 8 = kVK_ANSI_C
            .map_err(|e| format!("Failed to click C key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Meta, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Meta key: {}", e))?;
    }

    #[cfg(target_os = "windows")]
    {
        let _ = enigo.key(Key::Alt, enigo::Direction::Release);
        let _ = enigo.key(Key::Shift, enigo::Direction::Release);

        enigo
            .key(Key::Control, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Control key: {}", e))?;
        enigo
            .key(Key::Other(0x43), enigo::Direction::Click) // 0x43 = VK_C
            .map_err(|e| format!("Failed to click C key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Control, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Control key: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        enigo
            .key(Key::Control, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Control key: {}", e))?;
        enigo
            .key(Key::Unicode('c'), enigo::Direction::Click)
            .map_err(|e| format!("Failed to click C key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Control, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Control key: {}", e))?;
    }

    Ok(())
}

/// Sends a Ctrl+A or Cmd+A select all command using platform-specific virtual key codes.
pub fn send_select_all_ctrl_a(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = enigo.key(Key::Alt, enigo::Direction::Release);
        let _ = enigo.key(Key::Control, enigo::Direction::Release);
        let _ = enigo.key(Key::Shift, enigo::Direction::Release);

        enigo
            .key(Key::Meta, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Meta key: {}", e))?;
        enigo
            .key(Key::Other(0), enigo::Direction::Click) // 0 = kVK_ANSI_A
            .map_err(|e| format!("Failed to click A key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Meta, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Meta key: {}", e))?;
    }

    #[cfg(target_os = "windows")]
    {
        let _ = enigo.key(Key::Alt, enigo::Direction::Release);
        let _ = enigo.key(Key::Shift, enigo::Direction::Release);

        enigo
            .key(Key::Control, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Control key: {}", e))?;
        enigo
            .key(Key::Other(0x41), enigo::Direction::Click) // 0x41 = VK_A
            .map_err(|e| format!("Failed to click A key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Control, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Control key: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        enigo
            .key(Key::Control, enigo::Direction::Press)
            .map_err(|e| format!("Failed to press Control key: {}", e))?;
        enigo
            .key(Key::Unicode('a'), enigo::Direction::Click)
            .map_err(|e| format!("Failed to click A key: {}", e))?;

        std::thread::sleep(std::time::Duration::from_millis(hold_ms));

        enigo
            .key(Key::Control, enigo::Direction::Release)
            .map_err(|e| format!("Failed to release Control key: {}", e))?;
    }

    Ok(())
}

/// Sends a Right Arrow keypress to collapse/un-highlight active text selection in an external application.
pub fn send_unselect_right_arrow(enigo: &mut Enigo) -> Result<(), String> {
    enigo
        .key(Key::RightArrow, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click Right Arrow key: {}", e))?;
    Ok(())
}

/// Sends a Ctrl+Shift+V paste command.
/// This is commonly used in terminal applications on Linux to paste without formatting.
/// Note: On Wayland, this may not work - callers should check for Wayland and use alternative methods.
pub fn send_paste_ctrl_shift_v(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    // Platform-specific key definitions
    #[cfg(target_os = "macos")]
    let (modifier_key, v_key_code) = (Key::Meta, Key::Other(9)); // Cmd+Shift+V on macOS
    #[cfg(target_os = "windows")]
    let (modifier_key, v_key_code) = (Key::Control, Key::Other(0x56)); // VK_V
    #[cfg(target_os = "linux")]
    let (modifier_key, v_key_code) = (Key::Control, Key::Unicode('v'));

    // Press Ctrl/Cmd + Shift + V
    enigo
        .key(modifier_key, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press modifier key: {}", e))?;
    enigo
        .key(Key::Shift, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press Shift key: {}", e))?;
    enigo
        .key(v_key_code, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click V key: {}", e))?;

    std::thread::sleep(std::time::Duration::from_millis(hold_ms));

    enigo
        .key(Key::Shift, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release Shift key: {}", e))?;
    enigo
        .key(modifier_key, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release modifier key: {}", e))?;

    Ok(())
}

/// Sends a Shift+Insert paste command (Windows and Linux only).
/// This is more universal for terminal applications and legacy software.
/// Note: On Wayland, this may not work - callers should check for Wayland and use alternative methods.
pub fn send_paste_shift_insert(enigo: &mut Enigo, hold_ms: u64) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let insert_key_code = Key::Other(0x2D); // VK_INSERT
    #[cfg(not(target_os = "windows"))]
    let insert_key_code = Key::Other(0x76); // XK_Insert (keycode 118 / 0x76, also used as fallback)

    // Press Shift + Insert
    enigo
        .key(Key::Shift, enigo::Direction::Press)
        .map_err(|e| format!("Failed to press Shift key: {}", e))?;
    enigo
        .key(insert_key_code, enigo::Direction::Click)
        .map_err(|e| format!("Failed to click Insert key: {}", e))?;

    std::thread::sleep(std::time::Duration::from_millis(hold_ms));

    enigo
        .key(Key::Shift, enigo::Direction::Release)
        .map_err(|e| format!("Failed to release Shift key: {}", e))?;

    Ok(())
}

/// Pastes text directly using the enigo text method.
/// This tries to use system input methods if possible, otherwise simulates keystrokes one by one.
pub fn paste_text_direct(enigo: &mut Enigo, text: &str) -> Result<(), String> {
    enigo
        .text(text)
        .map_err(|e| format!("Failed to send text directly: {}", e))?;

    Ok(())
}
