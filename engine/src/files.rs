//! An agent's files, as the Files panel reads and writes them: a folder listed a page at a time, names searched, a file
//! shown, sent whole or written, a folder made. Every path is one in the agent's folder (its worktree when it has one): relative,
//! with no empty, `.`, `..` or `.git` part, and held to the folder by where it really is, so a link never leads out of
//! it. Everything here is blocking filesystem work, run off the engine's threads by its routes.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;

/// Caches and build output a walk never goes into: never what the person looks for, and often most of a folder.
pub const EXCLUDED: [&str; 18] = [
    "node_modules",
    ".venv",
    "__pycache__",
    ".cache",
    "dist",
    "target",
    ".next",
    ".turbo",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".gradle",
    ".build",
    "DerivedData",
    "Pods",
    ".swiftpm",
    ".terraform",
    ".parcel-cache",
];
/// The most of a file a preview or a diff reads.
pub const PREVIEW_LIMIT: u64 = 2 * 1024 * 1024;
/// The most entries a search's walk looks at.
pub const WALK_LIMIT: usize = 200_000;
/// A page of a listing or a search, at most.
pub const PAGE: usize = 500;

/// Why a file operation didn't happen, as the contract's refusal codes say it.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    PathInvalid,
    NotFound,
    NotAFolder,
    NotAFile,
    Exists,
    Changed,
    Unavailable,
}

/// A path as the contract takes it: at most 4096 bytes, its parts none empty, `.`, `..` nor `.git`. Empty is the
/// folder itself, where `empty` allows it.
pub fn checked_path(raw: &str, empty: bool) -> Result<String, Refused> {
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        return if empty { Ok(String::new()) } else { Err(Refused::PathInvalid) };
    }
    if raw.len() > 4096 || raw.contains('\0') {
        return Err(Refused::PathInvalid);
    }
    if trimmed.split('/').any(|part| part.is_empty() || part == "." || part == ".." || part == ".git") {
        return Err(Refused::PathInvalid);
    }
    Ok(trimmed.to_owned())
}

/// Where a path really is, held to the folder: Err `NotFound` when nothing is there, `PathInvalid` when a link leads
/// out of the folder.
fn real(root: &Path, rel: &str) -> Result<(PathBuf, fs::Metadata), Refused> {
    let root = fs::canonicalize(root).map_err(|_| Refused::Unavailable)?;
    let at = if rel.is_empty() { root.clone() } else { root.join(rel) };
    let found = fs::canonicalize(&at).map_err(|_| Refused::NotFound)?;
    if found != root && !found.starts_with(&root) {
        return Err(Refused::PathInvalid);
    }
    let meta = fs::metadata(&found).map_err(|_| Refused::NotFound)?;
    Ok((found, meta))
}

/// A time as the API writes one, to the millisecond.
pub fn iso(time: SystemTime) -> Option<String> {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ms = i64::try_from(since.as_millis()).ok()?;
    jiff::Timestamp::from_millisecond(ms).ok().map(|at| at.to_string())
}

fn kind_of(meta: &fs::Metadata) -> &'static str {
    let kind = meta.file_type();
    if kind.is_symlink() {
        "link"
    } else if kind.is_dir() {
        "folder"
    } else if kind.is_file() {
        "file"
    } else {
        "other"
    }
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: &'static str,
    pub size: Option<u64>,
    pub modified: Option<String>,
}

#[derive(Serialize)]
pub struct Listing {
    pub path: String,
    pub total: usize,
    pub next: Option<String>,
    pub entries: Vec<Entry>,
}

/// A page of a folder's entries, folders first, then by name; `.git` left out.
pub fn list(root: &Path, rel: &str, offset: usize, limit: usize) -> Result<Listing, Refused> {
    let (at, meta) = real(root, rel)?;
    if !meta.is_dir() {
        return Err(Refused::NotAFolder);
    }
    let mut entries: Vec<Entry> = fs::read_dir(&at)
        .map_err(|_| Refused::Unavailable)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != ".git")
        .filter_map(|entry| {
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            Some(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind: kind_of(&meta),
                size: (!meta.is_dir()).then_some(meta.len()),
                modified: meta.modified().ok().and_then(iso),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        (a.kind != "folder", a.name.to_lowercase(), &a.name).cmp(&(b.kind != "folder", b.name.to_lowercase(), &b.name))
    });
    let total = entries.len();
    let page: Vec<Entry> = entries.into_iter().skip(offset).take(limit).collect();
    let next = (offset + limit < total).then(|| format!("o:{}", offset + limit));
    Ok(Listing { path: rel.to_owned(), total, next, entries: page })
}

/// Every entry under a folder, caches and `.git` left out, to `visit` with its path relative to the root: at most
/// `budget` of them. Whether the walk saw everything.
pub fn walk(root: &Path, rel: &str, budget: usize, mut visit: impl FnMut(&str, &fs::Metadata)) -> bool {
    let mut stack = vec![rel.to_owned()];
    let mut seen = 0;
    while let Some(folder) = stack.pop() {
        let at = if folder.is_empty() { root.to_path_buf() } else { root.join(&folder) };
        let Ok(entries) = fs::read_dir(&at) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            seen += 1;
            if seen > budget {
                return false;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else { continue };
            let child = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
            visit(&child, &meta);
            if meta.is_dir() && !EXCLUDED.contains(&name.as_str()) {
                stack.push(child);
            }
        }
    }
    true
}

#[derive(Serialize)]
pub struct Match {
    pub path: String,
    pub kind: &'static str,
    pub size: Option<u64>,
    pub modified: Option<String>,
}

#[derive(Serialize)]
pub struct Search {
    pub query: String,
    pub total: usize,
    pub partial: bool,
    pub next: Option<String>,
    pub matches: Vec<Match>,
}

/// The entries whose names hold the query, in any case, by path: a page of them.
pub fn search(root: &Path, query: &str, offset: usize) -> Result<Search, Refused> {
    let (root, _) = real(root, "")?;
    let wanted = query.to_lowercase();
    let mut matches = Vec::new();
    let complete = walk(&root, "", WALK_LIMIT, |path, meta| {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name.to_lowercase().contains(&wanted) {
            matches.push(Match {
                path: path.to_owned(),
                kind: kind_of(meta),
                size: (!meta.is_dir()).then_some(meta.len()),
                modified: meta.modified().ok().and_then(iso),
            });
        }
    });
    matches.sort_by(|a, b| a.path.cmp(&b.path));
    let total = matches.len();
    let page: Vec<Match> = matches.into_iter().skip(offset).take(PAGE).collect();
    let next = (offset + PAGE < total).then(|| format!("o:{}", offset + PAGE));
    Ok(Search { query: query.to_owned(), total, partial: !complete, next, matches: page })
}

/// An image's type from its first bytes: PNG, GIF, JPEG or WebP.
fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// An image's size in pixels from its first bytes, where they say it plainly (PNG, GIF, JPEG, WebP).
fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u32::from(u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?])));
    let le16 = |at: usize| Some(u32::from(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?])));
    let be32 = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if bytes.starts_with(b"\x89PNG") && bytes.get(12..16) == Some(b"IHDR") {
        return Some((be32(16)?, be32(20)?));
    }
    if bytes.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        while at + 9 < bytes.len() {
            if bytes[at] != 0xff {
                return None;
            }
            let marker = bytes[at + 1];
            let length = usize::try_from(be16(at + 2)?).ok()?;
            if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
                return Some((be16(at + 7)?, be16(at + 5)?));
            }
            at += 2 + length;
        }
        return None;
    }
    if bytes.len() >= 30 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        let three = |at: usize| u32::from(bytes[at]) | u32::from(bytes[at + 1]) << 8 | u32::from(bytes[at + 2]) << 16;
        return match chunk {
            b"VP8X" => Some((three(24) + 1, three(27) + 1)),
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    None
}

/// Text when it is UTF-8 with no NUL in it.
pub fn as_text(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

/// A file read to show it: its size, modified time, and what can be shown of it.
pub fn preview(root: &Path, rel: &str) -> Result<serde_json::Value, Refused> {
    use base64::Engine as _;
    let (at, meta) = real(root, rel)?;
    if !meta.is_file() {
        return Err(Refused::NotAFile);
    }
    let size = meta.len();
    let modified = meta.modified().ok().and_then(iso);
    let shown = if size > PREVIEW_LIMIT {
        serde_json::json!({ "kind": "none", "contentType": "application/octet-stream", "why": "too-large" })
    } else {
        let bytes = fs::read(&at).map_err(|_| Refused::Unavailable)?;
        if let Some(kind) = image_type(&bytes) {
            let mut image = serde_json::json!({
                "kind": "image",
                "contentType": kind,
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            });
            if let Some((width, height)) = image_size(&bytes) {
                image["width"] = width.into();
                image["height"] = height.into();
            }
            image
        } else if let Some(text) = as_text(&bytes) {
            let lower = rel.to_lowercase();
            let markdown = [".md", ".markdown", ".mdx"].iter().any(|end| lower.ends_with(end));
            serde_json::json!({
                "kind": "text",
                "contentType": if markdown { "text/markdown" } else { "text/plain" },
                "text": text,
            })
        } else {
            serde_json::json!({ "kind": "none", "contentType": "application/octet-stream", "why": "binary" })
        }
    };
    Ok(serde_json::json!({ "path": rel, "size": size, "modified": modified, "preview": shown }))
}

/// A file to send as it is: where it really is, and its size.
pub fn whole(root: &Path, rel: &str) -> Result<(PathBuf, u64), Refused> {
    let (at, meta) = real(root, rel)?;
    if !meta.is_file() {
        return Err(Refused::NotAFile);
    }
    Ok((at, meta.len()))
}

/// The folder a new entry goes in, held to the root, and the entry's own name.
fn destination(root: &Path, rel: &str) -> Result<(PathBuf, String), Refused> {
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let (folder, meta) = real(root, parent)?;
    if !meta.is_dir() {
        return Err(Refused::NotAFolder);
    }
    Ok((folder, name.to_owned()))
}

#[derive(Serialize)]
pub struct Written {
    pub path: String,
    pub size: u64,
    pub modified: Option<String>,
}

/// A file written: a new one where nothing has its name, or, with `replaces`, in place of the one there while its
/// modified time is still that one. Written beside it first and moved into place, so it is never seen half written.
pub fn write(root: &Path, rel: &str, replaces: Option<&str>, bytes: &[u8]) -> Result<Written, Refused> {
    let (folder, name) = destination(root, rel)?;
    let target = folder.join(&name);
    match (fs::symlink_metadata(&target), replaces) {
        (Ok(_), None) => return Err(Refused::Exists),
        (Err(_), Some(_)) => return Err(Refused::NotFound),
        (Ok(meta), Some(_)) if !meta.is_file() => return Err(Refused::NotAFile),
        (Ok(meta), Some(when)) => {
            let now = meta.modified().ok().and_then(iso);
            let asked = when.parse::<jiff::Timestamp>().ok();
            if now.as_deref().and_then(|now| now.parse::<jiff::Timestamp>().ok()) != asked || asked.is_none() {
                return Err(Refused::Changed);
            }
        }
        (Err(_), None) => {}
    }
    let hidden = folder.join(format!(".{name}.murmello-{}", crate::ids::random_hex(6)));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&hidden)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if let Ok(meta) = fs::metadata(&target) {
            fs::set_permissions(&hidden, meta.permissions())?;
        }
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&hidden);
        return Err(Refused::Unavailable);
    }
    if replaces.is_none() && fs::symlink_metadata(&target).is_ok() {
        let _ = fs::remove_file(&hidden);
        return Err(Refused::Exists);
    }
    fs::rename(&hidden, &target).map_err(|_| {
        let _ = fs::remove_file(&hidden);
        Refused::Unavailable
    })?;
    let meta = fs::metadata(&target).map_err(|_| Refused::Unavailable)?;
    Ok(Written { path: rel.to_owned(), size: meta.len(), modified: meta.modified().ok().and_then(iso) })
}

/// A new folder.
pub fn make_folder(root: &Path, rel: &str) -> Result<(), Refused> {
    let (folder, name) = destination(root, rel)?;
    match fs::create_dir(folder.join(name)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(Refused::Exists),
        Err(_) => Err(Refused::Unavailable),
    }
}
