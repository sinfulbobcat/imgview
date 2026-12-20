use gtk::glib;
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

// Formats the stock gdk-pixbuf loaders usually handle. Files whose loader is
// missing simply show as blank tiles.
const EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "ico", "svg", "avif",
];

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

/// Folder first, then file name, so the gallery reads as ordered groups.
pub fn sort_paths(v: &mut [PathBuf]) {
    v.sort_by(|a, b| {
        let pa = a.parent().unwrap_or_else(|| Path::new(""));
        let pb = b.parent().unwrap_or_else(|| Path::new(""));
        natural_cmp(&pa.to_string_lossy(), &pb.to_string_lossy()).then_with(|| {
            let fa = a.file_name().map(|n| n.to_string_lossy().into_owned());
            let fb = b.file_name().map(|n| n.to_string_lossy().into_owned());
            natural_cmp(
                fa.as_deref().unwrap_or(""),
                fb.as_deref().unwrap_or(""),
            )
        })
    });
}

/// Recursive scan. Symlinks and hidden entries are skipped, which avoids
/// loops and thumbnail caches.
pub fn scan_folders(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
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
                out.push(p);
            }
        }
    }
    sort_paths(&mut out);
    out.dedup();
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

fn config_path() -> PathBuf {
    glib::user_config_dir().join("imgview").join("folders.txt")
}

pub fn load_folders() -> Vec<PathBuf> {
    fs::read_to_string(config_path())
        .map(|s| {
            s.lines()
                .filter(|l| !l.trim().is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_folders(folders: &[PathBuf]) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text: Vec<String> = folders
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    fs::write(path, text.join("\n"))
}
