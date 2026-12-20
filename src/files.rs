use gtk::glib;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

// Formats the stock gdk-pixbuf loaders usually handle. Files whose loader is
// missing simply show as blank tiles.
const EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "ico", "svg", "avif",
];

/// One gallery image with the metadata the sort options need.
#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub mtime: u64,
    pub size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Date,
    Size,
}

impl SortKey {
    pub fn as_str(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Date => "date",
            SortKey::Size => "size",
        }
    }
    pub fn parse(s: &str) -> SortKey {
        match s {
            "date" => SortKey::Date,
            "size" => SortKey::Size,
            _ => SortKey::Name,
        }
    }
    /// Newest and biggest first feels right; names run A to Z.
    pub fn default_desc(self) -> bool {
        self != SortKey::Name
    }
}

#[derive(Clone, Copy)]
pub struct Prefs {
    pub key: SortKey,
    pub desc: bool,
    pub group: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            key: SortKey::Name,
            desc: false,
            group: true,
        }
    }
}

pub fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn take_num(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> u128 {
    let mut n: u128 = 0;
    while let Some(c) = it.peek().copied() {
        if let Some(d) = c.to_digit(10) {
            n = n.saturating_mul(10).saturating_add(d as u128);
            it.next();
        } else {
            break;
        }
    }
    n
}

/// "img2" sorts before "img10"; case-insensitive for ASCII. No allocation.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let na = take_num(&mut ai);
                    let nb = take_num(&mut bi);
                    match na.cmp(&nb) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                } else {
                    match x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) {
                        Ordering::Equal => {
                            ai.next();
                            bi.next();
                        }
                        o => return o,
                    }
                }
            }
        }
    }
}

fn name_of(p: &Path) -> Cow<'_, str> {
    p.file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or(Cow::Borrowed(""))
}

fn parent_of(p: &Path) -> Cow<'_, str> {
    p.parent()
        .map(|n| n.to_string_lossy())
        .unwrap_or(Cow::Borrowed(""))
}

/// Folder first, then file name. Used for next/previous in the viewer.
pub fn sort_paths(v: &mut [PathBuf]) {
    v.sort_by(|a, b| {
        natural_cmp(&parent_of(a), &parent_of(b))
            .then_with(|| natural_cmp(&name_of(a), &name_of(b)))
    });
}

/// Sort gallery entries. With `group`, folders stay together (ordered by
/// name) and the key only orders images inside each folder.
pub fn order(v: &mut [Entry], key: SortKey, desc: bool, group: bool) {
    v.sort_by(|a, b| {
        let g = if group {
            natural_cmp(&parent_of(&a.path), &parent_of(&b.path))
                // Exact tie-break keeps folders contiguous ("A" vs "a").
                .then_with(|| parent_of(&a.path).cmp(&parent_of(&b.path)))
        } else {
            Ordering::Equal
        };
        g.then_with(|| {
            let by_name = || natural_cmp(&name_of(&a.path), &name_of(&b.path));
            let o = match key {
                SortKey::Name => by_name(),
                SortKey::Date => a.mtime.cmp(&b.mtime).then_with(by_name),
                SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
            };
            if desc {
                o.reverse()
            } else {
                o
            }
        })
    });
}

/// Recursive scan. Symlinks and hidden entries are skipped, which avoids
/// loops and thumbnail caches. Unsorted; the caller orders it.
pub fn scan_folders(folders: &[PathBuf]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<PathBuf> = folders.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() && is_image(&p) {
                let Ok(md) = e.metadata() else { continue };
                let mtime = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                // Nested or repeated folders must not list a file twice.
                if seen.insert(p.clone()) {
                    out.push(Entry {
                        path: p,
                        mtime,
                        size: md.len(),
                    });
                }
            }
        }
    }
    out
}

/// Images in the same folder as `file`, used for next/previous.
pub fn siblings(file: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = file.parent() {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && is_image(&p) {
                    out.push(p);
                }
            }
        }
    }
    sort_paths(&mut out);
    out
}

fn config_dir() -> PathBuf {
    glib::user_config_dir().join("imgview")
}

pub fn load_folders() -> Vec<PathBuf> {
    fs::read_to_string(config_dir().join("folders.txt"))
        .map(|s| {
            s.lines()
                .filter(|l| !l.trim().is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_folders(folders: &[PathBuf]) -> std::io::Result<()> {
    fs::create_dir_all(config_dir())?;
    let text: Vec<String> = folders
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    fs::write(config_dir().join("folders.txt"), text.join("\n"))
}

pub fn load_prefs() -> Prefs {
    let mut p = Prefs::default();
    if let Ok(s) = fs::read_to_string(config_dir().join("prefs.txt")) {
        for line in s.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "sort" => p.key = SortKey::parse(v.trim()),
                    "order" => p.desc = v.trim() == "desc",
                    "group" => p.group = v.trim() != "0",
                    _ => {}
                }
            }
        }
    }
    p
}

pub fn save_prefs(p: &Prefs) -> std::io::Result<()> {
    fs::create_dir_all(config_dir())?;
    let text = format!(
        "sort={}\norder={}\ngroup={}\n",
        p.key.as_str(),
        if p.desc { "desc" } else { "asc" },
        if p.group { 1 } else { 0 }
    );
    fs::write(config_dir().join("prefs.txt"), text)
}
