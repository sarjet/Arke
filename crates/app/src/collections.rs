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
//! It is read once at startup: start Arke again after editing the file.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

/// One collection: the button's text and the places it opens.
#[derive(Clone, Debug)]
pub(crate) struct Collection {
    /// What the button says (`text`, or `name` when that is empty).
    pub(crate) text: String,
    /// The entry whose tab comes to the front.
    pub(crate) default: usize,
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
}

static COLLECTIONS: OnceLock<Vec<Collection>> = OnceLock::new();

/// Reads the collections file once, at startup.
pub(crate) fn init() {
    let _ = COLLECTIONS.set(load());
}

/// The collections this run shows (empty when the file is missing or unreadable).
pub(crate) fn all() -> &'static [Collection] {
    COLLECTIONS.get().map_or(&[], Vec::as_slice)
}

/// The file the collections came from, for the sidebar's tooltip.
pub(crate) fn file_path() -> Option<&'static Path> {
    SETTING.get().map(PathBuf::as_path)
}

static SETTING: OnceLock<PathBuf> = OnceLock::new();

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

/// The sample's flow maps write `path:./x` without the space YAML wants after the colon; parsed
/// as it is, `path:./x` becomes the key itself with a null value. Put the space back.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(at) = rest.find("path:") {
        let (before, after) = rest.split_at(at + "path:".len());
        out.push_str(before);
        rest = after;
        if let Some(next) = rest.chars().next()
            && !next.is_whitespace()
            && !matches!(next, ':' | '#' | '[' | '{' | '}')
        {
            out.push(' ');
        }
    }
    out.push_str(rest);
    out
}

fn load() -> Vec<Collection> {
    let Some(path) = setting_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        log::warn!("collections: can't read {}", path.display());
        return Vec::new();
    };
    let _ = SETTING.set(path.clone());
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let text = normalize(text);
    let raw: File = match serde_saphyr::from_str(&text) {
        Ok(raw) => raw,
        Err(err) => {
            log::warn!("collections: {}: {err}", path.display());
            return Vec::new();
        }
    };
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
    #[serde(default)]
    paths: Vec<RawPath>,
}

#[derive(Debug, Default, Deserialize)]
struct RawPath {
    #[serde(default)]
    text: String,
    #[serde(default)]
    path: String,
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
            Some(Entry {
                text,
                path,
                is_dir,
                exists,
            })
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    let text = if raw.text.trim().is_empty() {
        if raw.name.trim().is_empty() {
            "集合".to_owned()
        } else {
            raw.name
        }
    } else {
        raw.text
    };
    Some(Collection {
        text,
        default: raw.default.min(entries.len() - 1),
        entries,
    })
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
