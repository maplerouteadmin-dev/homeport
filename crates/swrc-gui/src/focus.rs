//! Homeport's own window taking the keyboard focus in full screen.
//!
//! Controllers reach a program through Windows.Gaming.Input only while its
//! window is the active one, and Windows refuses to activate a window for a
//! program that isn't in front (egui's Focus asks politely and is often
//! ignored, for example when a game has just closed or Homeport was started
//! by another program). Until then the controller does nothing in the menu
//! until the player clicks it. Tapping Alt first counts as the user's input,
//! which lets the switch through (the game window does the same).

/// Brings Homeport's main window to the front and makes it active.
#[cfg(windows)]
pub fn take() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, SetActiveWindow, SetFocus, VK_MENU,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
        SetForegroundWindow,
    };
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> i32 {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
                *(found as *mut HWND) = hwnd;
                return 0;
            }
            1
        }
    }
    unsafe {
        let mut hwnd: HWND = std::ptr::null_mut();
        EnumWindows(Some(each), &mut hwnd as *mut HWND as LPARAM);
        if hwnd.is_null() {
            return;
        }
        if GetForegroundWindow() != hwnd {
            let key = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
            };
            let inputs = [key(0), key(KEYEVENTF_KEYUP)];
            SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
        }
        SetActiveWindow(hwnd);
        SetFocus(hwnd);
    }
}

#[cfg(not(windows))]
pub fn take() {}
