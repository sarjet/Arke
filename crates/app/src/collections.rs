//! The sidebar's "📁目录集合" (folder collections): groups of folders and files from
//! `arke-setting.yaml` next to `arke.exe` (or in `%APPDATA%\Arke`), shown under the Shelf.
//!
//! The file (see the sample shipped with the portable build):
//!
//! ```yaml
//! openfolers:
//!   - name: xp3201
//!     text: 🛻xp
//!     default: 1
//!     cd: d:/xp3201
//!     paths:
//!       - { text: "[xp] xpd05", path: ./xpd05 }
//!       - { text: "📄[t51] {fn}.{e}", path: ../dir2/empty.txt }
//! ```
//!
//! `openfolders` (and `open_folders`) are read too; the sample's `openfolers` spelling is kept
//! because it is what the file has. `cd` is the base of the relative `paths`; `{dname}`, `{fn}`
//! and `{e}` in a path's `text` become the folder's name, the file's name and its extension
//! (no dot). `default` picks the entry whose tab comes to the front.
//!
//! The file is watched: editing and saving it reloads the sidebar row without restarting Arke.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use gpui::App;
use parking_lot::RwLock;
use serde::Deserialize;

/// How often the settings file is looked at (its time and size).
const WATCH: Duration = Duration::from_millis(1200);

/// One collection: the button's text and the places it opens.
#[derive(Clone, Debug)]
pub(crate) struct Collection {
    /// What the button says (`text`, or `name` when that is empty).
    pub(crate) text: String,
    /// The entry whose tab comes to the front.
    pub(crate) default: usize,
    /// `scriptrun_onclick_openfolders`: run the paths' scripts as the collection opens them
    /// (true unless the file says false). With false, only a tab click runs a script marked
    /// `scriptrun: true`.
    pub(crate) script_on_open: bool,
    pub(crate) entries: Vec<Entry>,
}

/// One place a collection opens.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// The tab's title (`text` with the placeholders filled in).
    pub(crate) text: String,
    pub(crate) path: PathBuf,
    /// Whether it is a folder. A missing place is taken as a folder unless its name has an
    /// extension (then it is a file), so a missing folder opens as itself and not as its parent.
    pub(crate) is_dir: bool,
    /// The place is there now (shown as ☑️/✖ on the button).
    pub(crate) exists: bool,
    /// The search box's query for this place (`ext:map,elf,hex dm:1800s`), from `filter` and
    /// `pretime`; `None` shows everything.
    pub(crate) query: Option<String>,
    /// The command this place's `script` asks for, with `{pycd}`, `{cd}`, `{pwd}`, `{path}`,
    /// `{dname}`, `{fn}` and `{e}` filled in: program, then its arguments. `None` when there is
    /// no script.
    pub(crate) script: Option<Vec<String>>,
    /// `scriptrun`: clicking this place's tab runs its `script` (also when the collection was
    /// opened with `scriptrun_onclick_openfolders: false`).
    pub(crate) script_run_on_tab: bool,
}

static COLLECTIONS: OnceLock<RwLock<Vec<Collection>>> = OnceLock::new();
static SETTING: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

/// Reads the collections file, then watches it: an edit reloads the sidebar.
pub(crate) fn init(cx: &mut App) {
    let _ = SETTING.set(RwLock::new(None));
    let _ = COLLECTIONS.set(RwLock::new(load()));
    let (tx, rx) = flume::bounded::<()>(2);
    let _ = std::thread::Builder::new()
        .name("collections-watch".into())
        .spawn(move || watch(tx));
    // Every window draws the sidebar row from `all()`, so a reload repaints them.
    cx.spawn(async move |cx| {
        while rx.recv_async().await.is_ok() {
            cx.update(App::refresh_windows);
        }
    })
    .detach();
}

/// The collections this run shows (empty when the file is missing or unreadable).
pub(crate) fn all() -> Vec<Collection> {
    COLLECTIONS
        .get()
        .map_or_else(Vec::new, |c| c.read().clone())
}

/// The file the collections came from, for the sidebar's tooltip.
pub(crate) fn file_path() -> Option<PathBuf> {
    SETTING.get().and_then(|path| path.read().clone())
}

/// The file's path, time and size: what the watcher compares. `None` when there is no file (yet).
fn stamp() -> Option<(PathBuf, Option<SystemTime>, u64)> {
    let path = setting_path()?;
    let meta = std::fs::metadata(&path).ok()?;
    Some((path, meta.modified().ok(), meta.len()))
}

/// Watches the settings file and swaps the collections when it changes. A file created, deleted
/// or renamed counts; a failed parse keeps what was shown before.
fn watch(tx: flume::Sender<()>) {
    let mut last = stamp();
    loop {
        std::thread::sleep(WATCH);
        let now = stamp();
        if now == last {
            continue;
        }
        last = now;
        let loaded = load();
        if let Some(collections) = COLLECTIONS.get() {
            *collections.write() = loaded;
        }
        log::info!("collections: reloaded from disk");
        let _ = tx.try_send(());
    }
}

/// `arke-setting.yaml` (or `.yml`) next to the exe, or in `%APPDATA%\Arke`.
fn setting_path() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(appdata).join("Arke"));
    }
    roots
        .into_iter()
        .flat_map(|dir| ["arke-setting.yaml", "arke-setting.yml"].map(|name| dir.join(name)))
        .find(|path| path.is_file())
}

/// The sample's flow maps write `path:./x` (and people write `filter:"*.map"`) without the space
/// YAML wants after the colon; parsed as it is, that becomes the key itself with a null value. Put
/// the space back after the fields' names.
fn normalize(text: &str) -> String {
    /// Field names a flow entry writes as `name:value`.
    const KEYS: [&str; 16] = [
        "scriptrun_onclick_openfolders",
        "altTabAvalidTime",
        "scriptrun",
        "pretime",
        "fsize",
        "fszie",
        "script",
        "default",
        "filter",
        "path",
        "text",
        "name",
        "pycd",
        "size",
        "list",
        "cd",
    ];
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        let key = KEYS.iter().find(|key| {
            text[i..].starts_with(**key)
                && bytes.get(i + key.len()) == Some(&b':')
                && (i == 0
                    || matches!(
                        bytes[i - 1],
                        b'{' | b',' | b' ' | b'\t' | b'\n' | b'\r' | b'[' | b'-'
                    ))
        });
        if let Some(key) = key {
            out.push_str(key);
            out.push(':');
            i += key.len() + 1;
            if let Some(&next) = bytes.get(i)
                && !next.is_ascii_whitespace()
                && !matches!(
                    next,
                    b':' | b'#' | b'[' | b'{' | b'}' | b',' | b'\n' | b'\r'
                )
            {
                out.push(' ');
            }
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8().max(1);
    }
    out
}

fn load() -> Vec<Collection> {
    let path = setting_path();
    if let Some(setting) = SETTING.get() {
        *setting.write() = path.clone();
    }
    let Some(path) = path else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        log::warn!("collections: can't read {}", path.display());
        return Vec::new();
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let text = normalize(text);
    let raw: File = match serde_saphyr::from_str(&text) {
        Ok(raw) => raw,
        Err(err) => {
            log::warn!("collections: {}: {err}", path.display());
            return Vec::new();
        }
    };
    // The settings outside the collections (`local.quickswitch.altTabAvalidTime`), also when
    // there are no collections at all.
    apply_local(&raw.local);
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let collections: Vec<Collection> = raw
        .openfolers
        .into_iter()
        .filter_map(|raw| build(&base, raw))
        .collect();
    log::info!("collections: {} from {}", collections.len(), path.display());
    collections
}

#[derive(Debug, Default, Deserialize)]
struct File {
    /// The sample file's spelling; the other two are accepted too.
    #[serde(default, alias = "openfolders", alias = "open_folders")]
    openfolers: Vec<RawCollection>,
    /// Settings that aren't collections (`local.quickswitch...`).
    #[serde(default)]
    local: Local,
}

/// The settings file's `local:` section.
#[derive(Debug, Default, Deserialize)]
struct Local {
    #[serde(default)]
    quickswitch: QuickSwitch,
}

/// `local.quickswitch`: Quick Switch's own settings.
#[derive(Debug, Default, Deserialize)]
struct QuickSwitch {
    /// `altTabAvalidTime`: how long an arm waits for its dialog, in seconds (`3` = within 3 s;
    /// `0` or absent = the default 120 s). `altTabValidTime` and `alt_tab_valid_time` are read too.
    #[serde(
        default,
        rename = "altTabAvalidTime",
        alias = "altTabValidTime",
        alias = "alt_tab_valid_time",
        alias = "alt_tab_a_valid_time"
    )]
    alt_tab_avalid_time: Option<f64>,
}

/// The configured Quick Switch arm lifetime (`local.quickswitch.altTabAvalidTime`), in seconds:
/// `Some(1..=86400)` for a positive number, `None` when unset or zero (use the default).
fn local_arm_seconds(local: &Local) -> Option<u64> {
    local
        .quickswitch
        .alt_tab_avalid_time
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| secs.clamp(1.0, 86_400.0).round() as u64)
}

/// Applies the settings outside the collections: how long Quick Switch keeps an arm.
fn apply_local(local: &Local) {
    match local_arm_seconds(local) {
        Some(secs) => {
            log::info!("collections: quick switch keeps an arm {secs} s");
            crate::platform::sys::quick_switch_set_arm_seconds(secs);
        }
        None => crate::platform::sys::quick_switch_set_arm_seconds(0),
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawCollection {
    #[serde(default)]
    name: String,
    #[serde(default)]
    text: String,
    #[serde(default, rename = "default")]
    default: usize,
    /// The base of the relative `paths`; the file's folder when empty.
    #[serde(default)]
    cd: String,
    /// The folder `{pycd}` in a script stands for; `cd` when empty.
    #[serde(default)]
    pycd: String,
    /// Run the paths' scripts when the collection opens them (default true; false: only clicking
    /// a tab whose path says `scriptrun: true` runs its script).
    #[serde(default = "yes")]
    scriptrun_onclick_openfolders: bool,
    #[serde(default)]
    paths: Vec<RawPath>,
}

const fn yes() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct RawPath {
    #[serde(default)]
    text: String,
    #[serde(default)]
    path: String,
    /// `HH:mm:ss`: keep only files changed within that period (`00:00:00` or empty: no limit).
    #[serde(default)]
    pretime: String,
    /// `*.map,*.elf,*.hex`: keep only these extensions (`*.*` or empty: no limit).
    #[serde(default)]
    filter: String,
    /// `[1k,1m]`, `>1.2g`, `<1000k`: keep only files this size (empty: no limit). `fszie` is the
    /// spelling the sample had; both are read.
    #[serde(default, alias = "fszie")]
    fsize: String,
    /// `"{pycd}/script.py --cd {path} --arg"`: run this when the collection opens this place.
    /// A `.py` script runs with Python (`python`, then `py -3`, then `python3`).
    #[serde(default)]
    script: String,
    /// Run this place's `script` when its tab is clicked (`false` unless set).
    #[serde(default)]
    scriptrun: bool,
}

fn build(base: &Path, raw: RawCollection) -> Option<Collection> {
    let cd = {
        let cd = PathBuf::from(raw.cd.trim());
        if raw.cd.trim().is_empty() {
            base.to_path_buf()
        } else if cd.is_absolute() {
            cd
        } else {
            base.join(cd)
        }
    };
    let pycd = {
        let raw_pycd = raw.pycd.trim();
        if raw_pycd.is_empty() {
            cd.clone()
        } else {
            let pycd = PathBuf::from(raw_pycd);
            let pycd = if pycd.is_absolute() {
                pycd
            } else {
                base.join(pycd)
            };
            std::path::absolute(&pycd).unwrap_or(pycd)
        }
    };
    let entries: Vec<Entry> = raw
        .paths
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path.trim();
            if path.is_empty() {
                return None;
            }
            let path = Path::new(path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                cd.join(path)
            };
            // Lexical (the place may not exist yet): no disk read here beyond the file type below.
            let path = std::path::absolute(&path).unwrap_or(path);
            let exists = path.exists();
            // A missing place is a folder unless its name has an extension, so a missing folder
            // opens as itself instead of as its parent.
            let is_dir = path.is_dir() || (!exists && path.extension().is_none());
            let text = fill(&entry.text, &path, is_dir);
            let script = parse_script(&entry.script, &cd, &pycd, &path, is_dir);
            Some(Entry {
                text,
                path,
                is_dir,
                exists,
                query: entry_query(&entry.filter, &entry.fsize, &entry.pretime),
                script,
                script_run_on_tab: entry.scriptrun,
            })
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    let text = if raw.text.trim().is_empty() {
        if raw.name.trim().is_empty() {
            rust_i18n::t!("sidebar.collections_default").into_owned()
        } else {
            raw.name
        }
    } else {
        raw.text
    };
    Some(Collection {
        text,
        default: raw.default.min(entries.len() - 1),
        script_on_open: raw.scriptrun_onclick_openfolders,
        entries,
    })
}

/// The search box query a path entry's `filter` and `pretime` ask for:
/// `filter: "*.map,*.elf"` → `ext:map,elf`, `pretime: "00:30:00"` → `dm:1800s`.
fn entry_query(filter: &str, fsize: &str, pretime: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let filter = filter.trim();
    if !filter.is_empty() && filter != "*.*" {
        let exts: Vec<String> = filter
            .split([',', ';'])
            .map(str::trim)
            .filter_map(|pattern| {
                let ext = pattern
                    .strip_prefix("*.")
                    .or_else(|| pattern.strip_prefix('.'))?;
                (!ext.is_empty() && !ext.contains(['*', '?', '\\', '/', ' ']))
                    .then(|| ext.to_lowercase())
            })
            .collect();
        if !exts.is_empty() {
            parts.push(format!("ext:{}", exts.join(",")));
        }
    }
    if let Some(size) = size_term(fsize) {
        parts.push(size);
    }
    if let Some(secs) = parse_hms(pretime)
        && secs > 0
    {
        parts.push(format!("dm:{secs}s"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// A path entry's `fsize` as the search box's `size:` term: `[1k,1m]` → `1k..1m` (inclusive),
/// `>1.2g` and `<1000k` as typed; units and case are the filter's own (b, k, m, g, t).
fn size_term(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let body = if let Some(inner) = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        let (low, high) = inner.split_once(',')?;
        format!("[{}]", size_bounds(low, high)?)
    } else if let Some(inner) = text
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let (low, high) = inner.split_once(',')?;
        format!("({})", size_bounds(low, high)?)
    } else if text.contains("..") {
        let (low, high) = text.split_once("..")?;
        format!("[{}]", size_bounds(low, high)?)
    } else {
        size_display(text)?
    };
    Some(format!("fs:{body}"))
}

/// `low,high` → `1KB,1MB`, each bound as [`size_display`] shows it.
fn size_bounds(low: &str, high: &str) -> Option<String> {
    Some(format!(
        "{},{}",
        size_display(low.trim())?,
        size_display(high.trim())?
    ))
}

/// `1k` → `1KB`, `1.2g` → `1.2GB`, `>1000b` → `>1000B`; `None` when it isn't a size.
fn size_display(text: &str) -> Option<String> {
    let text = text.trim();
    let (sign, rest) = if let Some(rest) = text.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = text.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = text.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = text.strip_prefix('<') {
        ("<", rest)
    } else {
        ("", text)
    };
    let digits_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let (number, unit) = rest.split_at(digits_end);
    if number.is_empty() {
        return None;
    }
    let unit = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => "B",
        "K" | "KB" => "KB",
        "M" | "MB" => "MB",
        "G" | "GB" => "GB",
        "T" | "TB" => "TB",
        _ => return None,
    };
    Some(format!("{sign}{number}{unit}"))
}

/// The `script` command for one place: its tokens with `{pycd}`, `{cd}`, `{pwd}`, `{path}`,
/// `{dname}`, `{fn}` and `{e}` filled in (`{pwd}`: the folder shown; `{path}`: the place itself,
/// absolute). `{cd}/{path}` and `{cd}\{path}` join smartly: since `{path}` is already absolute,
/// they are just that path, not `cd` followed by it. A relative script (`script.py`,
/// `tools\build.py`) is taken from `pycd`.
fn parse_script(
    template: &str,
    cd: &Path,
    pycd: &Path,
    path: &Path,
    is_dir: bool,
) -> Option<Vec<String>> {
    let template = template.trim();
    if template.is_empty() {
        return None;
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let dname = if is_dir {
        name
    } else {
        path.parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    let fn_ = path
        .file_stem()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let pycd_text = win_path(pycd.display().to_string().trim_end_matches(['\\', '/']));
    let cd_text = win_path(cd.display().to_string().trim_end_matches(['\\', '/']));
    let path_text = win_path(&path.display().to_string());
    let pwd_text = if is_dir {
        path_text.clone()
    } else {
        path.parent().map_or_else(
            || path_text.clone(),
            |parent| win_path(&parent.display().to_string()),
        )
    };
    let mut tokens: Vec<String> = split_command(template)
        .into_iter()
        .map(|token| {
            let mut token = token;
            // `{cd}/{path}` and `{cd}\{path}`: the place's path is absolute, so joining is just
            // the path (not `cd` followed by it).
            for (pattern, value) in [
                ("{cd}/{path}", path_text.as_str()),
                ("{cd}\\{path}", path_text.as_str()),
                ("{cd}/{pwd}", pwd_text.as_str()),
                ("{cd}\\{pwd}", pwd_text.as_str()),
                ("{cd}{path}", path_text.as_str()),
                ("{cd}{pwd}", pwd_text.as_str()),
            ] {
                token = token.replace(pattern, value);
            }
            token
                .replace("{pycd}", pycd_text.as_str())
                .replace("{cd}", cd_text.as_str())
                .replace("{pwd}", &pwd_text)
                .replace("{path}", &path_text)
                .replace("{dname}", &dname)
                .replace("{fn}", &fn_)
                .replace("{e}", &ext)
        })
        .collect();
    if let Some(first) = tokens.first_mut() {
        let program = Path::new(first.as_str());
        let relative_script = !program.is_absolute()
            && (first.contains(['\\', '/']) || first.to_ascii_lowercase().ends_with(".py"));
        if relative_script {
            *first = Path::new(pycd_text.as_str())
                .join(first.as_str())
                .display()
                .to_string();
        }
    }
    // Paths in the command use one separator: `\` on Windows, however the file wrote them.
    for token in &mut tokens {
        let path_like =
            token.starts_with("\\\\") || (token.len() >= 2 && token.as_bytes()[1] == b':');
        if path_like {
            *token = win_path(token);
        }
    }
    Some(tokens)
}

/// A path with the platform's separator (Windows `\`), whichever separator the file wrote.
fn win_path(text: &str) -> String {
    #[cfg(windows)]
    {
        text.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        text.to_owned()
    }
}

/// Splits a command line into arguments: whitespace separates, `"..."` and `'...'` group (their
/// quotes are dropped). An empty quoted argument is kept.
fn split_command(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in text.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started {
        out.push(current);
    }
    out
}

/// Starts a collection's `script` in the background. A `.py` runs through Python (`python`,
/// then `py -3`, then `python3`), a `.cmd`/`.bat` through `cmd /C`, anything else directly.
/// Returns the command line it started (as shown in the status row and copied on click); the
/// exit is logged. `Err` when nothing could be started.
pub(crate) fn run_script(argv: Vec<String>) -> Result<String, String> {
    let first = argv
        .first()
        .cloned()
        .ok_or_else(|| "empty script".to_owned())?;
    let rest: Vec<String> = argv[1..].to_vec();
    let lower = first.to_ascii_lowercase();
    log::info!("collections: running script {argv:?}");
    let (line, mut child) = if lower.ends_with(".py") {
        let mut started = None;
        let mut last = None;
        for (program, lead) in [
            ("python", &[][..]),
            ("py", &["-3"][..]),
            ("python3", &[][..]),
        ] {
            match spawn_command(program, lead, Some(&first), &rest) {
                Ok(child) => {
                    let mut args: Vec<String> = lead.iter().map(|s| (*s).to_owned()).collect();
                    args.push(first.clone());
                    args.extend(rest.iter().cloned());
                    started = Some((command_line(program, &args), child));
                    break;
                }
                Err(err) => last = Some(err),
            }
        }
        started.ok_or_else(|| {
            last.map_or_else(
                || "no Python found".to_owned(),
                |err| format!("no Python found ({err})"),
            )
        })?
    } else if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        let child =
            spawn_command("cmd", &["/C"], Some(&first), &rest).map_err(|err| err.to_string())?;
        let mut args = vec!["/C".to_owned(), first.clone()];
        args.extend(rest.iter().cloned());
        (command_line("cmd", &args), child)
    } else {
        let child = spawn_command(&first, &[], None, &rest).map_err(|err| err.to_string())?;
        (command_line(&first, &rest), child)
    };
    let label = line.clone();
    let _ = std::thread::Builder::new()
        .name("collection-script".into())
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => log::info!("collections: script finished: {label}"),
            Ok(status) => log::warn!("collections: script {label} exited with {status}"),
            Err(err) => log::warn!("collections: script {label}: {err}"),
        });
    Ok(line)
}

/// A command line for the status row and the clipboard: `program` and `args`, quoting what has
/// whitespace (or a quote) in it.
fn command_line(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_arg(program));
    parts.extend(args.iter().map(|arg| quote_arg(arg)));
    parts.join(" ")
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains(|c: char| c.is_whitespace() || c == '"') {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// `program` with `lead` flags, `script` when it is a `.py`/`.cmd`, then `args`, in a console of
/// its own that isn't shown.
fn spawn_command(
    program: &str,
    lead: &[&str],
    script: Option<&str>,
    args: &[String],
) -> std::io::Result<std::process::Child> {
    let mut command = std::process::Command::new(program);
    command.args(lead);
    if let Some(script) = script {
        command.arg(script);
    }
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // CREATE_NO_WINDOW: no console window flashes for a background script.
        command.creation_flags(0x0800_0000);
    }
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings file people write: a stray `- list:`, and flow entries with `filter:"…"`
    /// and `path:…` typed without the space after the colon.
    #[test]
    fn flow_entries_without_spaces_still_filter() {
        let text = r#"
openfolers:
  - list:
    name: xp3201
    text: xp3201
    default: 1
    cd: C:\Users\Administrator\Desktop\
    pycd: D:\dir2\
    scriptrun_onclick_openfolders: false
    paths:
      - { text: "[xp] xpd05",   path:arke\dist\Arke-0.12.3-QuickSwitch-x64-portable, scriptrun: true, script:"{pycd}/script.py --cd {cd}/{path} --arg", fszie:"[1k,1m]", pretime: 30:00:00, filter:"*.map,*.elf,*.hex" }
      - { text: "[xp] xpd0511", path:./xpd0511 }
"#;
        let raw: File = serde_saphyr::from_str(&normalize(text)).expect("the file parses");
        let collections: Vec<Collection> = raw
            .openfolers
            .into_iter()
            .filter_map(|raw| build(Path::new("C:\\"), raw))
            .collect();
        assert_eq!(collections.len(), 1);
        let entries = &collections[0].entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].query.as_deref(),
            Some("ext:map,elf,hex fs:[1KB,1MB] dm:108000s")
        );
        assert_eq!(entries[1].query, None);
        assert!(
            !collections[0].script_on_open,
            "scriptrun_onclick_openfolders: false"
        );
        assert!(entries[0].script_run_on_tab, "scriptrun: true");
        assert!(!entries[1].script_run_on_tab);
        let script = entries[0].script.as_ref().expect("the script is read");
        assert_eq!(script[0], r"D:\dir2\script.py");
        assert_eq!(script[1], "--cd");
        assert!(
            script[2].ends_with(r"arke\dist\Arke-0.12.3-QuickSwitch-x64-portable"),
            "the place's path: {}",
            script[2]
        );
        assert!(
            script[2].starts_with(r"C:\Users\Administrator\Desktop\arke"),
            "{{cd}}/{{path}} is the place's path, not cd + an absolute path: {}",
            script[2]
        );
        assert_eq!(script[3], "--arg");
        assert_eq!(entries[1].script, None);
    }

    /// `script` tokens: `{pycd}`, `{path}`, `{pwd}`, `{cd}/{path}`, `{dname}`, `{fn}`, `{e}`;
    /// quotes group; a relative script comes from `pycd`.
    #[test]
    fn scripts_take_pycd_path_and_quotes() {
        let cd = Path::new(r"C:\work\proj");
        let pycd = Path::new(r"D:\dir2");
        let path = Path::new(r"C:\work\proj\out\a.map");
        let argv = parse_script(
            r#"script.py --cd "{path}" --joined {cd}/{path} --pwd {pwd} --name {dname} --file {fn}.{e} --out "C:\some dir""#,
            cd,
            pycd,
            path,
            false,
        )
        .expect("a script");
        assert_eq!(
            argv,
            vec![
                r"D:\dir2\script.py".to_owned(),
                "--cd".to_owned(),
                r"C:\work\proj\out\a.map".to_owned(),
                "--joined".to_owned(),
                r"C:\work\proj\out\a.map".to_owned(),
                "--pwd".to_owned(),
                r"C:\work\proj\out".to_owned(),
                "--name".to_owned(),
                "out".to_owned(),
                "--file".to_owned(),
                "a.map".to_owned(),
                "--out".to_owned(),
                r"C:\some dir".to_owned(),
            ]
        );
        // A folder: {pwd} and {cd}/{path} are the folder itself.
        let folder = parse_script(
            r#"tool.exe --cd {cd}/{path} --pwd {pwd}"#,
            cd,
            pycd,
            Path::new(r"C:\work\proj\out"),
            true,
        )
        .expect("a script");
        assert_eq!(
            folder,
            vec![
                "tool.exe".to_owned(),
                "--cd".to_owned(),
                r"C:\work\proj\out".to_owned(),
                "--pwd".to_owned(),
                r"C:\work\proj\out".to_owned(),
            ]
        );
        assert_eq!(parse_script("   ", cd, pycd, path, false), None);
    }

    /// `local.quickswitch.altTabAvalidTime`: how many seconds an arm stays valid; 0 or absent
    /// means the default. `openfolers` next to it still reads.
    #[test]
    fn local_quick_switch_valid_time() {
        let arm = |text: &str| {
            let raw: File = serde_saphyr::from_str(&normalize(text)).expect("the file parses");
            local_arm_seconds(&raw.local)
        };
        assert_eq!(
            arm("local:\n  quickswitch:\n    altTabAvalidTime: 3 # sec 表示切换有效时间为3s内\n"),
            Some(3)
        );
        assert_eq!(
            arm("local:\n  quickswitch:\n    altTabAvalidTime: 2.5\n"),
            Some(3),
            "seconds are rounded"
        );
        assert_eq!(
            arm("local:\n  quickswitch:\n    altTabAvalidTime: 0\n"),
            None
        );
        assert_eq!(
            arm("local:\n  quickswitch:\n    altTabAvalidTime: -5\n"),
            None
        );
        assert_eq!(arm("local:\n  quickswitch: {}\n"), None);
        assert_eq!(arm(""), None);
        let raw: File = serde_saphyr::from_str(&normalize(
            "local:\n  quickswitch:\n    altTabAvalidTime: 3\nopenfolers:\n  - name: a\n    paths:\n      - { text: x, path: . }\n",
        ))
        .expect("the file parses");
        assert_eq!(local_arm_seconds(&raw.local), Some(3));
        assert_eq!(raw.openfolers.len(), 1);
    }

    /// Paths in the command use one separator (`\` on Windows) whichever the file wrote.
    #[test]
    fn script_paths_have_one_separator() {
        let argv = parse_script(
            r#"{pycd}/run.py --cd {cd}/{path} --arg"#,
            Path::new("C:/Temp/sptest"),
            Path::new("C:/Temp/sptest"),
            Path::new(r"C:\Temp\sptest"),
            true,
        )
        .expect("a script");
        assert_eq!(
            argv,
            vec![
                r"C:\Temp\sptest\run.py".to_owned(),
                "--cd".to_owned(),
                r"C:\Temp\sptest".to_owned(),
                "--arg".to_owned(),
            ]
        );
    }

    #[test]
    fn hms_and_filter_forms() {
        assert_eq!(parse_hms("00:30:00"), Some(1800));
        assert_eq!(parse_hms("01:00"), Some(60));
        assert_eq!(parse_hms("00:00:00"), Some(0));
        assert_eq!(parse_hms("30:00:00"), Some(108000));
        assert_eq!(entry_query("", "", ""), None);
        assert_eq!(entry_query("*.*", "", "00:00:00"), None);
        assert_eq!(
            entry_query("*.map,*.elf", "", ""),
            Some("ext:map,elf".into())
        );
        assert_eq!(entry_query("", "", "00:05:00"), Some("dm:300s".into()));
        assert_eq!(entry_query("", "[1k,1m]", ""), Some("fs:[1KB,1MB]".into()));
        assert_eq!(entry_query("", "(1k,1m)", ""), Some("fs:(1KB,1MB)".into()));
        assert_eq!(entry_query("", ">1.2g", ""), Some("fs:>1.2GB".into()));
        assert_eq!(entry_query("", "<1000K", ""), Some("fs:<1000KB".into()));
        assert_eq!(entry_query("", "1m..2g", ""), Some("fs:[1MB,2GB]".into()));
    }
}

/// `HH:mm:ss` (or `mm:ss`) as seconds; `None` when it isn't one.
fn parse_hms(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    let mut secs = 0u64;
    let mut fields = 0u32;
    for (i, part) in text.rsplit(':').enumerate() {
        let value: u64 = part.trim().parse().ok()?;
        secs += value
            * match i {
                0 => 1,
                1 => 60,
                2 => 3600,
                _ => return None,
            };
        fields += 1;
    }
    (fields <= 3).then_some(secs)
}

/// `text` with `{dname}`, `{fn}` and `{e}` filled in from `path`.
fn fill(text: &str, path: &Path, is_dir: bool) -> String {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let dname = if is_dir {
        name.clone()
    } else {
        path.parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    let fn_ = path
        .file_stem()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let filled = text
        .replace("{dname}", &dname)
        .replace("{fn}", &fn_)
        .replace("{e}", &ext);
    if filled.trim().is_empty() {
        name
    } else {
        filled
    }
}
