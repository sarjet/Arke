//! Quick Switch: the folder clicked in Arke's path bar, opened in the next Windows Open, Save or
//! Select Folder dialog (the Listary "quick switch" feature).
//!
//! The user clicks Arke's current path bar, then switches to a file dialog. A background thread
//! watches the foreground window while a folder is armed; every time a shell file dialog comes to
//! the front it focuses the dialog's address bar (Alt+D), types the folder and presses Enter. That
//! includes the same dialog entered again after leaving it (the user's "切入和切出"), and Arke's
//! own file pickers. The dialog's own state (a file name already typed in it, the file type) is
//! left alone.
//!
//! An arm lasts [`ARM_FOR`]. A dialog that is already open is switched when it takes the
//! foreground, or right away when it already has it (clicking the file area, then an open dialog
//! that is still in front, works). Only `#32770` windows carrying the shell's `DirectUIHWND` and
//! `ComboBoxEx32` children are touched, so other programs' message boxes are never typed into.
//!
//! The dialog is driven with synthetic keyboard input rather than UI Automation or injection:
//! Alt+D is the file dialog's own accelerator for its address bar, and the address bar's edit is
//! distinguishable from the file name box by sitting under the `Address Band Root` (or, on some
//! Windows versions, `Breadcrumb Parent`) toolbar. Input is checked before it is typed: the
//! address bar must have the keyboard, or nothing is typed at all.

use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
    SetFocus, VIRTUAL_KEY, VK_A, VK_CONTROL, VK_D, VK_MENU, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

/// How long an armed folder stays armed. Long enough to open a dialog, pick a file's name, leave
/// and come back; short enough that an old click doesn't redirect a dialog opened much later.
const ARM_FOR: Duration = Duration::from_secs(120);
/// How often the foreground window is checked while a folder is armed.
const POLL: Duration = Duration::from_millis(80);
/// How long the dialog gets to put the keyboard in its address bar after Alt+D.
const SETTLE: Duration = Duration::from_millis(140);
/// How many dialogs in a row are tried for one arm before it is given up.
const ATTEMPTS: u8 = 3;

/// The armed folder and when it was armed.
struct Armed {
    path: PathBuf,
    at: Instant,
    seq: u64,
    attempts: u8,
}

static ARMED: Mutex<Option<Armed>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static STARTED: OnceLock<()> = OnceLock::new();
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Arms `path` for the next Open, Save or Select Folder dialog.
///
/// No disk is read here: this runs on the UI thread, and the watcher checks the folder still
/// exists before it types anything.
pub fn arm(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    {
        let mut armed = ARMED.lock();
        *armed = Some(Armed {
            path: path.to_path_buf(),
            at: Instant::now(),
            seq,
            attempts: 0,
        });
    }
    WAKE.notify_one();
    start();
    log::debug!("quick switch: armed {}", path.display());
    true
}

/// Moves an armed folder to `path` (the pane went elsewhere: a place in the sidebar, Up, a
/// folder opened): the dialog the arm is for should follow where the user is now, not where they
/// were when they clicked. The arm keeps its deadline. No-op when nothing is armed.
pub fn retarget(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let mut armed = ARMED.lock();
    let Some(a) = armed.as_mut() else {
        return false;
    };
    a.path = path.to_path_buf();
    // The watcher reads the path once per arm, so a new sequence makes it start over with this
    // one (and re-enters any dialog in front with the new folder).
    a.seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    a.attempts = 0;
    drop(armed);
    WAKE.notify_one();
    log::debug!("quick switch: retargeted to {}", path.display());
    true
}

/// Drops an armed folder, if any.
pub fn disarm() {
    let mut armed = ARMED.lock();
    if armed.take().is_some() {
        log::debug!("quick switch: disarmed");
    }
}

/// Whether a folder is armed.
pub fn is_armed() -> bool {
    ARMED.lock().is_some()
}

fn start() {
    STARTED.get_or_init(|| {
        crate::spawn_thread("quick-switch", worker);
    });
}

/// The background watcher: while a folder is armed, waits for a file dialog to come to the front,
/// types the folder into it, and disarms.
fn worker() {
    loop {
        let (path, seq, at) = {
            let mut armed = ARMED.lock();
            loop {
                if let Some(a) = armed.as_ref() {
                    break (a.path.clone(), a.seq, a.at);
                }
                // A timeout, so an arm that raced the wait is still seen.
                WAKE.wait_for(&mut armed, Duration::from_secs(1));
            }
        };
        // A folder removed since the click is not typed into a dialog (the stat runs here, on this
        // thread, never on the UI thread).
        if !path.is_dir() {
            log::debug!("quick switch: {} is gone", path.display());
            clear(seq);
            continue;
        }
        let mut candidate: Option<isize> = None;
        // The dialog this arm last switched while it had the foreground. Switching away from it
        // and back applies the folder again (the user's "切入和切出"); staying in it, or moving
        // around inside it, is left alone.
        let mut handled: Option<isize> = None;
        loop {
            std::thread::sleep(POLL);
            {
                let armed = ARMED.lock();
                match armed.as_ref() {
                    Some(a) if a.seq == seq => {}
                    // Replaced or disarmed while this one was waiting.
                    _ => break,
                }
            }
            if at.elapsed() >= ARM_FOR {
                log::debug!("quick switch: expired for {}", path.display());
                clear(seq);
                break;
            }
            let foreground = unsafe { GetForegroundWindow() }.0 as isize;
            if handled == Some(foreground) {
                // Already switched this dialog while it was in front: don't type over whatever
                // the user did in it since (and don't enumerate its children every tick).
                candidate = None;
                continue;
            }
            if foreground == 0 || !is_file_dialog(foreground) {
                candidate = None;
                // Not a file dialog: the next one, even the same one later, is entered afresh.
                handled = None;
                continue;
            }
            // A different window in front: the dialog is being entered (again).
            handled = None;
            // The same dialog twice in a row: it has settled enough to type into.
            if candidate != Some(foreground) {
                candidate = Some(foreground);
                continue;
            }
            if navigate(foreground, &path) {
                log::info!("quick switch: {} shown in a file dialog", path.display());
                handled = Some(foreground);
                candidate = None;
                // Still armed: another dialog within the window, or this one entered again,
                // gets the folder too.
                let mut armed = ARMED.lock();
                if let Some(a) = armed.as_mut().filter(|a| a.seq == seq) {
                    a.attempts = 0;
                }
                continue;
            }
            candidate = None;
            let give_up = {
                let mut armed = ARMED.lock();
                match armed.as_mut() {
                    Some(a) if a.seq == seq => {
                        a.attempts += 1;
                        a.attempts >= ATTEMPTS
                    }
                    _ => break,
                }
            };
            if give_up {
                // This dialog is not typed into (an elevated program, or its address bar did not
                // take the keyboard): leave it alone until it is left and entered again.
                log::debug!(
                    "quick switch: giving up on this dialog for {}",
                    path.display()
                );
                handled = Some(foreground);
                let mut armed = ARMED.lock();
                if let Some(a) = armed.as_mut().filter(|a| a.seq == seq) {
                    a.attempts = 0;
                }
                continue;
            }
            // Let the dialog finish opening before the next Alt+D.
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}

/// Forgets the arm `seq`, unless a newer one replaced it.
fn clear(seq: u64) {
    let mut armed = ARMED.lock();
    if armed.as_ref().is_some_and(|a| a.seq == seq) {
        *armed = None;
    }
}

/// Whether `hwnd` is a shell file dialog: the common dialog's `#32770` window with the
/// `DirectUIHWND` the shell's dialog view lives in and the `ComboBoxEx32` of its file name (or
/// folder) box. Message boxes and other programs' dialogs don't have both.
fn is_file_dialog(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: hwnd is the foreground window; the calls only read it.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        if class_of(hwnd) != "#32770" {
            return false;
        }
        // Arke's own picker runs in a child process, and a few dialogs may be in this one: they
        // are file dialogs to the user, so they are switched too.
        let mut found = Found::default();
        let _ = EnumChildWindows(Some(hwnd), Some(inspect), LPARAM((&raw mut found) as isize));
        found.direct_ui && found.combo
    }
}

#[derive(Default)]
struct Found {
    direct_ui: bool,
    combo: bool,
}

unsafe extern "system" fn inspect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the `&mut Found` that `is_file_dialog` keeps alive across the enumeration.
    let found = unsafe { &mut *(lparam.0 as *mut Found) };
    match class_of(hwnd).as_str() {
        "DirectUIHWND" => found.direct_ui = true,
        "ComboBoxEx32" => found.combo = true,
        _ => {}
    }
    BOOL(1)
}

/// Focuses the dialog's address bar (Alt+D), types `path` and presses Enter.
fn navigate(dialog: isize, path: &Path) -> bool {
    let dialog = HWND(dialog as *mut core::ffi::c_void);
    // SAFETY: the dialog is the foreground `#32770` checked by the caller; the input functions
    // send to the current foreground queue, which is that dialog's.
    unsafe {
        if GetForegroundWindow() != dialog {
            return false;
        }
        if !chord(&[VK_MENU, VK_D]) {
            return false;
        }
        std::thread::sleep(SETTLE);
        let Some(focus) = focused_window(dialog) else {
            return false;
        };
        // Alt+D may not have reached the address bar (a busy dialog, another window's focus):
        // never type a path into the file name box.
        if !is_address_edit(focus) {
            log::debug!("quick switch: address bar not focused; not typing");
            return false;
        }
        // The address bar selects its text when it opens; this makes sure.
        if !chord(&[VK_CONTROL, VK_A]) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
        let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
        units.retain(|&unit| unit != 0);
        if !type_units(&units) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(60));
        if !press(VK_RETURN) {
            return false;
        }
        // Give the dialog a moment to list the folder, then put the keyboard back in the file
        // name box so typing a name works right away, as it does after Listary's switch.
        std::thread::sleep(Duration::from_millis(350));
        focus_filename(dialog);
        true
    }
}

/// The window that has the keyboard in `dialog`'s thread.
fn focused_window(dialog: HWND) -> Option<HWND> {
    // SAFETY: both windows are live (the dialog is the foreground window); the info is an out
    // parameter of the size Windows expects.
    unsafe {
        let thread = GetWindowThreadProcessId(dialog, None);
        let mut info = GUITHREADINFO {
            cbSize: u32::try_from(std::mem::size_of::<GUITHREADINFO>()).ok()?,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &raw mut info).ok()?;
        let focus = info.hwndFocus;
        let root = GetAncestor(focus, GA_ROOT);
        (!focus.0.is_null() && root == dialog).then_some(focus)
    }
}

/// Whether `focus` is the address bar's edit: an `Edit` whose ancestors include the dialog's
/// address toolbar, rather than the "File name" box directly under the dialog.
fn is_address_edit(focus: HWND) -> bool {
    class_of(focus) == "Edit" && in_address_band(focus)
}

/// Whether `hwnd` sits in the dialog's address toolbar rather than in the file name box (or
/// another control below the dialog).
fn in_address_band(hwnd: HWND) -> bool {
    // SAFETY: walks the window's parents, live windows in the dialog.
    unsafe {
        let mut at = hwnd;
        for _ in 0..12 {
            let name = class_of(at);
            if name == "Address Band Root" || name == "Breadcrumb Parent" || name == "Address" {
                return true;
            }
            if name == "#32770" || name.is_empty() {
                return false;
            }
            at = GetAncestor(at, windows::Win32::UI::WindowsAndMessaging::GA_PARENT);
            if at.0.is_null() {
                return false;
            }
        }
    }
    false
}

/// Puts the keyboard back in the dialog's "File name" box, so a name can be typed after the folder
/// switch. Best effort: focus changes are allowed to fail.
fn focus_filename(dialog: HWND) {
    // SAFETY: the dialog and its controls are live; attaching to its thread's input is undone
    // before returning.
    unsafe {
        if GetForegroundWindow() != dialog {
            return;
        }
        let mut edit = 0isize;
        let mut state = (dialog.0, &raw mut edit);
        let _ = EnumChildWindows(
            Some(dialog),
            Some(find_filename),
            LPARAM((&mut state) as *mut _ as isize),
        );
        if edit == 0 {
            return;
        }
        let edit = HWND(edit as *mut core::ffi::c_void);
        let thread = GetWindowThreadProcessId(edit, None);
        let ours = GetCurrentThreadId();
        if thread != ours && !AttachThreadInput(ours, thread, true).as_bool() {
            return;
        }
        let _ = SetFocus(Some(edit));
        if thread != ours {
            let _ = AttachThreadInput(ours, thread, false);
        }
    }
}

unsafe extern "system" fn find_filename(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the pair that `focus_filename` keeps alive across the enumeration.
    let state = unsafe { &mut *(lparam.0 as *mut (isize, *mut isize)) };
    let dialog = HWND(state.0 as *mut core::ffi::c_void);
    let slot = state.1;
    // The "File name" box is the dialog's own Edit; the address bar's Edit is in the address
    // toolbar above it. The control id differs between Open (1148) and Save As (1001) dialogs,
    // so where the control sits decides, not its id.
    // SAFETY: reads the enumerated window's class and parents.
    unsafe {
        if class_of(hwnd) == "Edit"
            && GetAncestor(hwnd, GA_ROOT) == dialog
            && !in_address_band(hwnd)
        {
            *slot = hwnd.0 as isize;
        }
    }
    BOOL(1)
}

/// Sends `modifiers` down, a key, and the modifiers up again, all in one batch: Alt+D.
fn chord(keys: &[VIRTUAL_KEY]) -> bool {
    let Some((last, modifiers)) = keys.split_last() else {
        return false;
    };
    let mut inputs = Vec::with_capacity(keys.len() + 2);
    for &modifier in modifiers {
        inputs.push(virtual_key(modifier, false));
    }
    inputs.push(virtual_key(*last, false));
    inputs.push(virtual_key(*last, true));
    for &modifier in modifiers.iter().rev() {
        inputs.push(virtual_key(modifier, true));
    }
    send(&inputs)
}

fn press(key: VIRTUAL_KEY) -> bool {
    send(&[virtual_key(key, false), virtual_key(key, true)])
}

/// Types `units` as Unicode: no keyboard layout, IME or dead key is involved.
fn type_units(units: &[u16]) -> bool {
    let mut inputs = Vec::with_capacity(units.len() * 2);
    for &unit in units {
        inputs.push(unicode_key(unit, false));
        inputs.push(unicode_key(unit, true));
    }
    send(&inputs)
}

fn virtual_key(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut input = KEYBDINPUT {
        wVk: key,
        ..Default::default()
    };
    if up {
        input.dwFlags = KEYEVENTF_KEYUP;
    }
    keyboard(input)
}

fn unicode_key(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard(KEYBDINPUT {
        wVk: VIRTUAL_KEY(0),
        wScan: unit,
        dwFlags: flags,
        ..Default::default()
    })
}

const fn keyboard(ki: KEYBDINPUT) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

fn send(inputs: &[INPUT]) -> bool {
    let Ok(size) = i32::try_from(std::mem::size_of::<INPUT>()) else {
        return false;
    };
    // SAFETY: a fully initialised array of keyboard inputs, sized as SendInput wants.
    let sent = unsafe { SendInput(inputs, size) };
    // A refused batch (another window is foreground, or the desktop is locked) sends nothing.
    sent == u32::try_from(inputs.len()).unwrap_or(u32::MAX)
}

/// The window class of `hwnd`, or an empty string when it has none.
fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: hwnd is live; buf is writable for its length.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    usize::try_from(len)
        .ok()
        .filter(|&len| len <= buf.len())
        .map_or_else(String::new, |len| String::from_utf16_lossy(&buf[..len]))
}
