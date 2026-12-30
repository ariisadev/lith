//! The tray icon on Windows. A hidden window on a thread of its own receives its clicks, and
//! what another copy of Lith asks for.
use super::{Action, View, icon, menu};
use crate::backend::Command;
use crate::status::{Board, Request};
use std::cell::{Cell, OnceCell};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;
use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreateIcon,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetMessageW, GetSystemMetrics, HICON, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MSG, MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
    SetForegroundWindow, SetTimer, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_NULL, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW,
};
use windows_sys::w;

const CLASS: windows_sys::core::PCWSTR = w!("LithTray");
/// The view changed.
const UPDATE: u32 = WM_APP;
/// Another copy of Lith was started and asks for the window.
const SHOW: u32 = WM_APP + 1;
/// There is a notification to show.
const NOTIFY: u32 = WM_APP + 2;
/// Something happened to the icon.
const ICON: u32 = WM_APP + 3;
const END: u32 = WM_APP + 4;
/// Enter or Space on the icon, `NIN_SELECT | NINF_KEY`.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
const CHECK_MS: u32 = 2000;

/// The hidden window while there is one, for notifications from anywhere in Lith.
static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
static NOTIFICATIONS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

struct State {
    board: Arc<Board>,
    sender: mpsc::UnboundedSender<Command>,
    view: Arc<Mutex<View>>,
    /// Whether the taskbar took the icon the last time. None until it was tried.
    shown: Cell<Option<bool>>,
    /// Sent to every window when the taskbar has started again and forgot its icons.
    taskbar_created: u32,
}

thread_local! {
    static STATE: OnceCell<State> = const { OnceCell::new() };
}

pub struct Tray {
    window: HWND,
    view: Arc<Mutex<View>>,
    thread: Option<JoinHandle<()>>,
}

// Messages can be posted to a window from any thread.
unsafe impl Send for Tray {}

impl Tray {
    /// The taskbar may not take the icon yet, which `Status::tray` tells.
    pub fn start(sender: mpsc::UnboundedSender<Command>, board: Arc<Board>) -> Option<Self> {
        let view = Arc::new(Mutex::new(View::from(&*board.lock())));
        let state = State {
            board,
            sender,
            view: view.clone(),
            shown: Cell::new(None),
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
        };
        let (created, window) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let window = create(state);
            WINDOW.store(window, Ordering::Release);
            let _ = created.send(window as usize);
            if window.is_null() {
                return;
            }
            unsafe {
                PostMessageW(window, UPDATE, 0, 0);
                SetTimer(window, 1, CHECK_MS, None);
            }
            let mut message = MSG::default();
            while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
                unsafe { DispatchMessageW(&message) };
            }
        });
        let window = window.recv().ok()? as HWND;
        (!window.is_null()).then_some(Self {
            window,
            view,
            thread: Some(thread),
        })
    }

    pub fn update(&self, view: View) {
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = view;
        unsafe { PostMessageW(self.window, UPDATE, 0, 0) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.window, END, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Show a notification from the tray icon. Returns whether there is a tray to show it.
pub fn notify(title: &str, body: &str) -> bool {
    let window = WINDOW.load(Ordering::Acquire);
    if window.is_null() {
        return false;
    }
    NOTIFICATIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((title.into(), body.into()));
    unsafe { PostMessageW(window, NOTIFY, 0, 0) != 0 }
}

/// Ask the copy of Lith that runs already for its window. Returns whether it will show it.
pub fn show_running() -> bool {
    unsafe {
        let window = FindWindowW(CLASS, null());
        if window.is_null() {
            return false;
        }
        // Only the program that was just started may let another one come to the front.
        AllowSetForegroundWindow(ASFW_ANY);
        let mut accepted = 0;
        SendMessageTimeoutW(window, SHOW, 0, 0, SMTO_ABORTIFHUNG, 3000, &mut accepted) != 0
            && accepted == 1
    }
}

fn create(state: State) -> HWND {
    let taskbar_created = state.taskbar_created;
    STATE.with(|cell| {
        let _ = cell.set(state);
    });
    let class = WNDCLASSW {
        lpfnWndProc: Some(receive),
        lpszClassName: CLASS,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        // Never visible, but not a message-only window: those do not hear about the taskbar.
        let window = CreateWindowExW(
            0,
            CLASS,
            w!("Lith"),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if !window.is_null() {
            // These come from programs with fewer rights if Lith runs as administrator.
            for message in [taskbar_created, SHOW] {
                ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, null_mut());
            }
        }
        window
    }
}

unsafe extern "system" fn receive(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    STATE.with(|state| {
        // Messages of the window's creation come before there is anything to do.
        let Some(state) = state.get() else {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        };
        match message {
            // The second one also comes when the taskbar turns dark or light.
            UPDATE | WM_SETTINGCHANGE => state.show(window),
            // The taskbar can go away without a word, and may not be there yet.
            WM_TIMER => {
                if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data(window)) } == 0 {
                    state.show(window);
                }
            }
            message if message == state.taskbar_created => state.show(window),
            SHOW => {
                let mut status = state.board.lock();
                if status.window_lost || status.closing {
                    return 0;
                }
                status.requests.push(Request::Show);
                return 1;
            }
            NOTIFY => {
                let waiting = std::mem::take(
                    &mut *NOTIFICATIONS.lock().unwrap_or_else(PoisonError::into_inner),
                );
                for (title, body) in waiting {
                    let mut data = data(window);
                    data.uFlags = NIF_INFO;
                    // Lith has its own sounds, which can be turned off.
                    data.dwInfoFlags = NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME;
                    write(&mut data.szInfoTitle, &title);
                    write(&mut data.szInfo, &body);
                    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
                }
            }
            // The low half says what happened.
            ICON => match lparam as u32 & 0xffff {
                NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => {
                    Action::Open.run(&state.board, &state.sender);
                }
                WM_CONTEXTMENU => {
                    let half = |bits: usize| i32::from(bits as u16 as i16);
                    state.open_menu(window, half(wparam), half(wparam >> 16));
                }
                _ => {}
            },
            // `taskkill` asks every window of a program like this.
            WM_CLOSE => Action::Quit.run(&state.board, &state.sender),
            END => unsafe {
                WINDOW.store(null_mut(), Ordering::Release);
                Shell_NotifyIconW(NIM_DELETE, &data(window));
                DestroyWindow(window);
            },
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
        0
    })
}

impl State {
    /// Draw the icon as the view says, and keep trying while there is no taskbar to take it.
    fn show(&self, window: HWND) {
        let view = self
            .view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut data = data(window);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = ICON;
        data.hIcon = draw(&view);
        write(&mut data.szTip, &format!("Lith\n{}", view.label));
        let shown = unsafe {
            let shown = Shell_NotifyIconW(NIM_MODIFY, &data) != 0
                || Shell_NotifyIconW(NIM_ADD, &data) != 0 && {
                    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    // Without it the clicks would mean something else.
                    let ready = Shell_NotifyIconW(NIM_SETVERSION, &data) != 0;
                    if !ready {
                        Shell_NotifyIconW(NIM_DELETE, &data);
                    }
                    ready
                };
            // The taskbar has its own copy.
            DestroyIcon(data.hIcon);
            shown
        };
        if self.shown.replace(Some(shown)) == Some(shown) {
            return;
        }
        let mut status = self.board.lock();
        if shown {
            status.tray = true;
            status.tray_lost = None;
        } else {
            // The backend brings the window back if this lasts.
            status.tray_lost = Some(Instant::now());
        }
    }

    fn open_menu(&self, window: HWND, x: i32, y: i32) {
        let view = self
            .view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let groups = menu(&view);
        let chosen = unsafe {
            let popup = CreatePopupMenu();
            let add = |flags, id, label: &str| {
                let label: Vec<u16> = label.encode_utf16().chain([0]).collect();
                AppendMenuW(popup, flags, id, label.as_ptr());
            };
            add(MF_STRING | MF_GRAYED, 0, &view.label);
            let mut id = 0;
            for group in &groups {
                add(MF_SEPARATOR, 0, "");
                for item in group {
                    id += 1;
                    let state = if item.enabled { 0 } else { MF_GRAYED };
                    add(MF_STRING | state, id, &item.label);
                }
            }
            // Without this the menu stays open when the user clicks somewhere else.
            SetForegroundWindow(window);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
            let chosen = TrackPopupMenuEx(popup, flags, x, y, window, null());
            PostMessageW(window, WM_NULL, 0, 0);
            DestroyMenu(popup);
            chosen as usize
        };
        let item = chosen
            .checked_sub(1)
            .and_then(|index| groups.iter().flatten().nth(index));
        if let Some(item) = item {
            item.action.run(&self.board, &self.sender);
        }
    }
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

/// The logo's own dark or light, whichever can be seen on the taskbar.
fn ink() -> [u8; 3] {
    let mut light = 0_u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut light).cast(),
            &mut size,
        );
    }
    if light == 0 {
        [0xef, 0xea, 0xdc]
    } else {
        [0x25, 0x23, 0x20]
    }
}

fn draw(view: &View) -> HICON {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let pixels: Vec<u8> = icon(size, view, ink())
        .into_iter()
        .flat_map(|[alpha, red, green, blue]| [blue, green, red, alpha])
        .collect();
    // One bit for each pixel in rows of whole 16 bit words. The alpha above decides instead.
    let mask = vec![0_u8; ((size + 15) / 16 * 2 * size) as usize];
    unsafe {
        CreateIcon(
            null_mut(),
            size,
            size,
            1,
            32,
            mask.as_ptr(),
            pixels.as_ptr(),
        )
    }
}

/// Copy as much of a text as fits, with the null character that ends it.
fn write(field: &mut [u16], text: &str) {
    let mut length = 0;
    for character in text.chars() {
        if length + character.len_utf16() >= field.len() {
            break;
        }
        length += character.encode_utf16(&mut field[length..]).len();
    }
    field[length] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_between_characters() {
        let mut field = [7; 5];
        write(&mut field, "abc🎮");
        assert_eq!(field, [97, 98, 99, 0, 7]);
        write(&mut field, "ab🎮c");
        assert_eq!(field, [97, 98, 0xd83c, 0xdfae, 0]);
    }

    #[test]
    fn another_copy_reaches_the_hidden_window_until_lith_closes() {
        assert!(!show_running());
        let board = Arc::new(Board::default());
        let (sender, _receiver) = mpsc::unbounded_channel();
        let tray = Tray::start(sender, board.clone()).unwrap();
        assert!(show_running());
        assert_eq!(board.lock().requests, [Request::Show]);
        let icon = draw(&View::default());
        assert!(!icon.is_null());
        unsafe { DestroyIcon(icon) };
        board.lock().closing = true;
        tray.update(View::from(&*board.lock()));
        assert!(!show_running());
        drop(tray);
        assert!(!notify("Lith", "gone"));
    }
}
