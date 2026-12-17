//! Quick Switch: the folder clicked in Arke's path bar, opened in the next Windows Open, Save or
//! Select Folder dialog (the Listary "quick switch" feature).
//!
//! The user clicks Arke's path bar or file list, then switches to a file dialog. A background
//! thread watches the foreground window while a folder is armed; the first shell file dialog that
//! comes to the front gets the folder in its address bar (Alt+D, paste, Enter), and the arm is
//! spent: later dialogs are left alone until the user arms again. Arke's own file pickers are
//! switched too. The dialog's own state (a file name already typed in it, the file type) is left
//! alone. The folder is pasted through the clipboard in one go (not typed character by
//! character); what the clipboard held before is put back right after the paste.
//!
//! An arm lasts `local.quickswitch.altTabAvalidTime` seconds (default 120; set with
//! [`set_arm_seconds`]). A dialog that is already open is switched when it takes the
//! foreground, or right away when it already has it. Only `#32770` windows carrying the shell's
//! `DirectUIHWND` and `ComboBoxEx32` children are touched, so other programs' message boxes are
//! never typed into.
//!
//! The dialog is driven with synthetic keyboard input rather than UI Automation or injection:
//! Alt+D is the file dialog's own accelerator for its address bar, the path is pasted there
//! (Ctrl+V, the clipboard's earlier contents saved and restored around it), and the address
//! bar's edit is distinguishable from the file name box by sitting under the `Address Band Root`
//! (or, on some Windows versions, `Breadcrumb Parent`) toolbar. Input is checked before it is
//! sent: the address bar must have the keyboard, or nothing is typed at all.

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
    SetFocus, VIRTUAL_KEY, VK_A, VK_CONTROL, VK_D, VK_MENU, VK_RETURN, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

/// How long an arm waits for its one dialog when the settings file doesn't set one
/// (`local.quickswitch.altTabAvalidTime`): long enough to open one after picking a name; short
/// enough that an old click doesn't redirect a dialog opened much later.
const ARM_FOR_DEFAULT_SECS: u64 = 120;
/// The configured arm lifetime in seconds; 0 means [`ARM_FOR_DEFAULT_SECS`]. Read whenever the
/// watcher checks, so a changed settings file applies to an arm already waiting.
static ARM_SECS: AtomicU64 = AtomicU64::new(0);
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

/// Sets how long an arm waits for its dialog: `local.quickswitch.altTabAvalidTime`, in seconds.
/// 0 uses the default (120 s); any other value is kept between 1 s and 24 h. An arm already
/// waiting follows the new value.
pub fn set_arm_seconds(secs: u64) {
    let secs = if secs == 0 {
        0
    } else {
        secs.clamp(1, 24 * 60 * 60)
    };
    ARM_SECS.store(secs, Ordering::Relaxed);
    log::debug!("quick switch: an arm lasts {} s", arm_for().as_secs());
}

/// How long an arm waits for its dialog now.
fn arm_for() -> Duration {
    let secs = ARM_SECS.load(Ordering::Relaxed);
    Duration::from_secs(if secs == 0 {
        ARM_FOR_DEFAULT_SECS
    } else {
        secs
    })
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
            if at.elapsed() >= arm_for() {
                log::debug!("quick switch: expired for {}", path.display());
                clear(seq);
                break;
            }
            let foreground = unsafe { GetForegroundWindow() }.0 as isize;
            if foreground == 0 || !is_file_dialog(foreground) {
                candidate = None;
                continue;
            }
            // The same dialog twice in a row: it has settled enough to type into.
            if candidate != Some(foreground) {
                candidate = Some(foreground);
                continue;
            }
            if navigate(foreground, &path) {
                log::info!("quick switch: {} shown in a file dialog", path.display());
                // One shot: the next dialog is left alone until the path bar or the file list
                // is clicked again (a new arm).
                clear(seq);
                break;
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
                log::debug!("quick switch: giving up on {}", path.display());
                clear(seq);
                break;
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

/// Focuses the dialog's address bar (Alt+D), pastes `path` (the clipboard is put back right
/// after) and presses Enter.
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
        std::thread::sleep(Duration::from_millis(80));
        // Paste the whole path in one go instead of typing it character by character: instant,
        // and no long path can be typed twice or cut short. What the clipboard held before (a
        // copied file list, text, a picture) is copied and put back as soon as the paste is done.
        let backup = backup_clipboard();
        let borrowed = !matches!(backup, ClipboardBackup::Unavailable);
        let set = borrowed
            && crate::windows::fileops::set_clipboard_text(&path.display().to_string()).is_ok();
        let pasted = set && chord(&[VK_CONTROL, VK_V]);
        if pasted {
            std::thread::sleep(Duration::from_millis(200));
        }
        if set {
            restore_clipboard(backup);
        }
        if pasted {
            // A small gap for the edit to take the pasted text before Enter navigates.
            std::thread::sleep(Duration::from_millis(120));
        } else {
            // No clipboard (busy, or refused): type in chunks as before, so the switch still
            // works without it.
            log::debug!("quick switch: clipboard paste unavailable; typing the path");
            let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
            units.retain(|&unit| unit != 0);
            const CHUNK: usize = 16;
            for chunk in units.chunks(CHUNK) {
                if !type_units(chunk) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            let settle = 220 + u64::try_from(units.len().min(260)).unwrap_or(0);
            std::thread::sleep(Duration::from_millis(settle));
        }
        // The folder is in the box from here on: a retry would type it a second time (the
        // "path typed twice" reports), so a failure below counts as handled, not as a retry.
        if GetForegroundWindow() != dialog {
            return true;
        }
        if !press(VK_RETURN) {
            return true;
        }
        // Give the dialog a moment to list the folder, then put the keyboard back in the file
        // name box so typing a name works right away, as it does after Listary's switch.
        std::thread::sleep(Duration::from_millis(350));
        focus_filename(dialog);
        true
    }
}

/// What the clipboard held before Quick Switch borrowed it for the paste.
enum ClipboardBackup {
    /// The clipboard was empty: nothing to put back.
    Empty,
    /// A copy of what it held, to put back after the paste.
    Saved(crate::windows::fileops::ClipboardSnapshot),
    /// It held something that can't be copied (a bitmap handle, an app-private format), or it
    /// couldn't be read: the clipboard is left alone and the path is typed instead.
    Unavailable,
}

/// Saves the clipboard's contents before the paste, or says why the clipboard can't be borrowed.
fn backup_clipboard() -> ClipboardBackup {
    match crate::windows::fileops::clipboard_snapshot() {
        Ok(Some(snapshot)) if snapshot.is_complete() => ClipboardBackup::Saved(snapshot),
        Ok(Some(_)) => {
            log::debug!("quick switch: clipboard holds a format that can't be saved; typing");
            ClipboardBackup::Unavailable
        }
        Ok(None) => ClipboardBackup::Empty,
        Err(err) => {
            log::debug!("quick switch: clipboard not readable ({err}); typing");
            ClipboardBackup::Unavailable
        }
    }
}

/// Puts the clipboard back as `backup` recorded it, after the paste. Best effort: if it can't be
/// restored, the path stays on the clipboard.
fn restore_clipboard(backup: ClipboardBackup) {
    if let ClipboardBackup::Saved(snapshot) = backup
        && let Err(err) = crate::windows::fileops::restore_clipboard_snapshot(&snapshot)
    {
        log::debug!("quick switch: clipboard not restored ({err}); the path stays on it");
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
