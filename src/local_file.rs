//! Local files opened with the native macOS Open panel. A pick parses to a canonical path and a
//! `FileRef` keyed by project/root/path; only the in-memory grants here authorize disk reads and
//! writes. A restored layout or a remote event naming `local` is never trusted: without a grant it
//! cannot read, save, or reveal a host path. Local buffers stay entirely in this client and never
//! touch Core's project routes.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rune::Tx;
use serde_json::json;

use crate::app::State;
use crate::layout::{FileDoc, FileInfo, FileRef, ImageDoc, Tab, VideoDoc};

pub const LOCAL_PROJECT: &str = "local";
/// The same text limit Core applies (`too_large` at 1 MiB).
pub const TEXT_LIMIT: usize = 1024 * 1024;
/// The image viewer's byte ceiling, matching the editor's remote loader.
pub const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct LocalFiles {
    by_id: HashMap<String, (FileRef, PathBuf)>,
    by_path: HashMap<PathBuf, FileRef>,
}

impl LocalFiles {
    /// The only way a host path becomes readable: a path chosen in the Open panel (or a test's
    /// stand-in for that answer). Canonicalization resolves symlinks, so the same file picked
    /// twice is one tab.
    pub(crate) fn grant(&mut self, picked: &Path) -> Result<FileRef, String> {
        let canonical = fs::canonicalize(picked).map_err(|e| format!("Could not open “{}”: {e}", picked.display()))?;
        if !fs::metadata(&canonical).map(|m| m.is_file()).unwrap_or(false) {
            return Err(format!("“{}” is not a regular file", canonical.display()));
        }
        if let Some(file) = self.by_path.get(&canonical) {
            return Ok(file.clone());
        }
        let root = canonical.parent().ok_or_else(|| "The chosen file has no parent folder".to_owned())?;
        let name = canonical.file_name().ok_or_else(|| "The chosen file has no name".to_owned())?;
        let (Some(root), Some(path)) = (root.to_str(), name.to_str()) else {
            return Err("This file's path is not valid UTF-8".into());
        };
        let file = FileRef { project: LOCAL_PROJECT.into(), root: root.to_owned(), path: path.to_owned() };
        self.by_id.insert(file.id(), (file.clone(), canonical.clone()));
        self.by_path.insert(canonical, file.clone());
        Ok(file)
    }

    /// Authorized only when every identity field matches a live pick grant. A serialized layout
    /// carrying `local` (or an edited FileRef) has no entry and resolves to nothing.
    fn resolve(&self, file: &FileRef) -> Option<&PathBuf> {
        if file.project != LOCAL_PROJECT { return None; }
        self.by_id.get(&file.id()).filter(|(granted, _)| granted == file).map(|(_, path)| path)
    }
}

/// The granted target must still be a regular file at the same canonical path: a file replaced by
/// a symlink (or a symlink retargeted to somewhere else) is refused on both reload and save.
fn same_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false; };
    if !meta.file_type().is_file() { return false; }
    fs::canonicalize(path).map(|p| p == path).unwrap_or(false)
}

/// Whether a tab names the local-file namespace (not proof of access; see [`LocalFiles::resolve`]).
pub fn is_local(file: &FileRef) -> bool { file.project == LOCAL_PROJECT }

/// Show the native macOS Open panel and open the chosen supported local file anywhere on disk.
/// Cancelling leaves tabs, buffers and grants untouched. The shortcut owner calls this.
pub fn pick(_s: &mut State, tx: &mut Tx) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let options = rune::FileDialogOptions { title: "Open File".into(), ..Default::default() };
        tx.open_file(options, |s: &mut State, result, _| handle_pick_result(s, result));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = tx;
        _s.notice = Some("Opening local files is available in the native desktop app".into());
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn handle_pick_result(s: &mut State, result: rune::FileDialogResult) {
    match result {
        Ok(Some(path)) => match s.local_files.grant(&path) {
            Ok(file) => open_granted(s, file),
            Err(e) => s.notice = Some(e),
        },
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Could not show the Open panel: {e}")),
    }
}

/// Open a granted file, reusing an existing tab for the same FileRef anywhere in the layout.
fn open_granted(s: &mut State, file: FileRef) {
    let found = s.layout.groups.iter().find_map(|g| {
        g.tabs.iter().position(|t| matches!(t, Tab::File(f) if f == &file)).map(|ti| (g.id, ti))
    });
    if let Some((group, tab)) = found {
        crate::layout::activate(s, group, tab);
        // An ungranted restored tab kept an Error doc; a fresh grant must load over it.
        load(s, file);
    } else {
        crate::layout::open(s, Tab::File(file));
        crate::layout::follow(s);
    }
}

/// A stable in-session revision for a byte sequence. The revision is also compared by reading the
/// current file before an atomic replace, so a conflict never overwrites newer disk contents.
pub fn revision(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("local:{hash:016x}:{}", bytes.len())
}

fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(TEXT_LIMIT as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn info_for(path: &FileRef, size: Option<u64>, reason: &str) -> FileInfo {
    FileInfo { mime: crate::editor::mime_for(&path.path), size, reason: reason.into() }
}

/// Read an authorized file into the existing editor/image/video/info views.
pub fn load(s: &mut State, file: FileRef) -> bool {
    if !is_local(&file) { return false; }
    let key = file.id();
    let Some(path) = s.local_files.resolve(&file).cloned() else {
        s.editor.bufs.remove(&key);
        s.editor.pending_lines.remove(&key);
        s.docs.files.insert(key, FileDoc::Error("This local file was not opened with the file picker. Choose it again with Open File.".into()));
        s.model.bump();
        return true;
    };
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => {
            if let Some(buf) = s.editor.bufs.get_mut(&key) {
                buf.stale = true;
                buf.error = Some(format!("Could not read the file: {e}"));
            } else {
                s.docs.files.insert(key, FileDoc::Error(format!("Could not open “{}”: {e}", file.path)));
            }
            s.model.bump();
            return true;
        }
    };
    if !same_file(&path) {
        if let Some(buf) = s.editor.bufs.get_mut(&key) {
            buf.stale = true;
            buf.error = Some("The file was replaced by a symlink or moved; refusing to read it.".into());
        } else {
            s.docs.files.insert(key, FileDoc::Error("The chosen file was replaced by a symlink or moved; choose it again with Open File.".into()));
        }
        s.model.bump();
        return true;
    }
    if crate::editor::is_video(&file.path) {
        if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) {
            s.editor.bufs.get_mut(&key).unwrap().stale = true;
            s.model.bump();
            return true;
        }
        let info = info_for(&file, Some(meta.len()), "binary");
        let player = rune::Player::file(&path);
        player.preload();
        let last_state = player.state();
        s.docs.files.insert(key, FileDoc::Video(VideoDoc { player, info, muted: true, last_state, last_tick: 0.0 }));
        s.model.bump();
        return true;
    }
    if crate::editor::is_image(&file.path) {
        if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) {
            s.editor.bufs.get_mut(&key).unwrap().stale = true;
            s.model.bump();
            return true;
        }
        let mime = crate::editor::mime_for(&file.path);
        let doc = if meta.len() > IMAGE_LIMIT {
            ImageDoc { image: None, mime, size: None, error: Some(format!("Image is too large to display (max {})", crate::editor::format_bytes(IMAGE_LIMIT))) }
        } else {
            match fs::read(&path) {
                Ok(bytes) => {
                    let size = bytes.len() as u64;
                    let image = s.image_cache.as_ref().map(|cache| cache.load(bytes));
                    ImageDoc { image, mime, size: Some(size), error: None }
                }
                Err(e) => ImageDoc { image: None, mime, size: None, error: Some(format!("Could not read the image: {e}")) },
            }
        };
        s.docs.files.insert(key, FileDoc::Image(doc));
        s.model.bump();
        return true;
    }
    let outcome = if meta.len() > TEXT_LIMIT as u64 {
        Err(info_for(&file, Some(meta.len()), "too_large"))
    } else {
        match read_limited(&path) {
            Ok(bytes) if bytes.len() > TEXT_LIMIT => Err(info_for(&file, Some(bytes.len() as u64), "too_large")),
            Ok(bytes) if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() => Err(info_for(&file, Some(meta.len()), "binary")),
            Ok(bytes) => Ok(String::from_utf8(bytes).unwrap_or_default()),
            Err(e) => {
                if let Some(buf) = s.editor.bufs.get_mut(&key) {
                    buf.stale = true;
                    buf.error = Some(format!("Could not read the file: {e}"));
                    s.model.bump();
                    return true;
                }
                s.docs.files.insert(key, FileDoc::Error(format!("Could not open “{}”: {e}", file.path)));
                s.model.bump();
                return true;
            }
        }
    };
    match outcome {
        Ok(content) => {
            let revision = revision(content.as_bytes());
            if let Some(buf) = s.editor.bufs.get(&key) {
                if buf.dirty() {
                    // Never replace the user's text; flag the disk change for Reload.
                    let changed = buf.revision != revision || buf.base != content;
                    let buf = s.editor.bufs.get_mut(&key).unwrap();
                    buf.stale = changed;
                    buf.error = changed.then(|| "File changed on disk. Copy your edits before closing the tab, then reopen with ⌘O.".into());
                    if !changed { s.notice = Some("Unsaved edits kept. The file on disk is unchanged.".into()); }
                    s.model.bump();
                    return true;
                }
            }
            let r = Ok(json!({ "content": content, "revision": revision }));
            crate::editor::loaded(s, file, &r);
            s.docs.files.insert(key, FileDoc::Text(content));
        }
        Err(info) => {
            if s.editor.bufs.get(&key).is_some_and(|b| b.dirty()) {
                s.editor.bufs.get_mut(&key).unwrap().stale = true;
                s.model.bump();
                return true;
            }
            s.editor.bufs.remove(&key);
            s.editor.pending_lines.remove(&key);
            s.docs.files.insert(key, FileDoc::Info(info));
        }
    }
    s.model.bump();
    true
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".{name}.nexus-{}-{seq}.tmp", std::process::id()))
}

/// Atomically replace `path` with `content` only when its current revision matches. The temp file
/// is in the same directory, keeps the file's permissions, is fsynced, and is renamed over the
/// target; failures leave the original untouched and remove the temp file.
fn write_checked(path: &Path, content: &str, expected_base: &str, expected: &str, permissions: fs::Permissions) -> Result<String, String> {
    if !same_file(path) {
        return Err("The file was replaced by a symlink or moved; refusing to save it. Reload or choose it again.".into());
    }
    if content.len() > TEXT_LIMIT {
        return Err("File too large for the editor (max 1 MiB); refusing to save.".into());
    }
    let current = read_limited(path).map_err(|e| format!("Could not read the file before saving: {e}"))?;
    let actual = revision(&current);
    if current.len() > TEXT_LIMIT || current != expected_base.as_bytes() || actual != expected {
        return Err("Save conflict: file changed on disk. Copy your edits before closing the tab, then reopen with ⌘O.".into());
    }
    let tmp = temp_path(path);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    // Only a temp file this call actually created may be cleaned up below.
    let mut f = opts.open(&tmp).map_err(|e| format!("Could not create the temp file: {e}"))?;
    let result = (|| -> Result<(), String> {
        f.write_all(content.as_bytes()).map_err(|e| format!("Could not write the file: {e}"))?;
        f.sync_all().map_err(|e| format!("Could not sync the file: {e}"))?;
        fs::set_permissions(&tmp, permissions).map_err(|e| format!("Could not preserve permissions: {e}"))?;
        drop(f);
        if !same_file(path) {
            return Err("The file was replaced by a symlink or moved while saving; refusing to overwrite it.".into());
        }
        let latest = read_limited(path).map_err(|e| format!("Could not re-check the file before replacing it: {e}"))?;
        if latest.len() > TEXT_LIMIT || latest != expected_base.as_bytes() || revision(&latest) != expected {
            return Err("Save conflict: the file changed on disk while saving. Reload to review it; your edits are kept.".into());
        }
        fs::rename(&tmp, path).map_err(|e| format!("Could not replace the file: {e}"))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Some(dir) = path.parent() {
        if let Ok(d) = fs::File::open(dir) { let _ = d.sync_all(); }
    }
    Ok(revision(content.as_bytes()))
}

/// Save a local buffer atomically with a revision check. Returns true when `id` is a local file
/// (including refused/conflicted saves), false for a Core file so the caller uses its PUT hook.
/// The caller's save hook should call this before its network path.
pub fn save(s: &mut State, id: &str) -> bool {
    let is_local_buf = s.editor.bufs.get(id).is_some_and(|b| is_local(&b.file));
    if !is_local_buf {
        let unresolved = s.editor.bufs.get(id).is_none() && s.layout.groups.iter().flat_map(|g| g.tabs.iter()).any(|t| matches!(t, Tab::File(f) if f.id() == id && is_local(f)));
        if !unresolved { return false; }
    }
    let Some(buf) = s.editor.bufs.get(id) else { return true; };
    if buf.saving || !buf.dirty() { return true; }
    let file = buf.file.clone();
    let path = s.local_files.resolve(&file).cloned();
    let Some(buf) = s.editor.bufs.get_mut(id) else { return true; };
    let Some(path) = path else {
        buf.error = Some("This local file was not opened with the file picker. Choose it again with Open File.".into());
        s.model.bump();
        return true;
    };
    buf.saving = true;
    let content = buf.edit.text.clone();
    let expected_base = buf.base.clone();
    let expected = buf.revision.clone();
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => {
            buf.saving = false;
            buf.error = Some(format!("Could not save the file: {e}"));
            s.model.bump();
            return true;
        }
    };
    match write_checked(&path, &content, &expected_base, &expected, meta.permissions()) {
        Ok(rev) => {
            buf.saving = false;
            buf.base = content.clone();
            buf.revision = rev;
            buf.stale = false;
            buf.error = None;
            s.docs.files.insert(id.to_owned(), FileDoc::Text(content));
            s.notice = Some("Saved".into());
        }
        Err(e) => {
            buf.saving = false;
            buf.error = Some(e);
            buf.stale = true;
        }
    }
    s.model.bump();
    crate::diff_view::refresh_buffer_doc(s, id);
    true
}

/// Re-read a local file from disk. Returns true when `id` is a local buffer so the caller skips its
/// Core reload. A dirty buffer keeps the user's edits: it only turns `stale` when disk moved on.
pub fn reload(s: &mut State, id: &str) -> bool {
    let is_local_buf = s.editor.bufs.get(id).is_some_and(|b| is_local(&b.file));
    if !is_local_buf {
        let unresolved = s.editor.bufs.get(id).is_none() && s.layout.groups.iter().flat_map(|g| g.tabs.iter()).any(|t| matches!(t, Tab::File(f) if f.id() == id && is_local(f)));
        if !unresolved { return false; }
    }
    if let Some(buf) = s.editor.bufs.get_mut(id) {
        buf.saving = false;
        buf.error = None;
    }
    let Some(file) = s.editor.bufs.get(id).map(|b| b.file.clone()).or_else(|| {
        s.layout.groups.iter().flat_map(|g| g.tabs.iter()).find_map(|t| match t { Tab::File(f) if f.id() == id && is_local(f) => Some(f.clone()), _ => None })
    }) else { return true; };
    load(s, file);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, TextEdit};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nexus-local-{name}-{}-{}", std::process::id(), TEMP_SEQ.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn state() -> State {
        let app = App::new(AppSpec::new("Test", (800.0, 600.0), || unreachable!(), |_, _| rune::el()));
        State::new(app.handle())
    }
    fn grant(state: &mut State, path: &Path) -> FileRef {
        let file = state.local_files.grant(path).unwrap();
        state.local_files.grant(path).unwrap();
        assert_eq!(file, state.local_files.by_path[&fs::canonicalize(path).unwrap()]);
        file
    }
    fn tmp_left(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).count()
    }

    #[test]
    fn grant_keys_project_root_path_and_dedupes_symlinks() {
        let dir = scratch("dedup");
        let a = dir.join("a.txt");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let b = sub.join("b.txt");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let mut s = state();
        let fa = grant(&mut s, &a);
        let fa2 = s.local_files.grant(&a).unwrap();
        let fb = grant(&mut s, &b);
        assert_eq!(fa, fa2);
        assert_ne!(fa.id(), fb.id());
        assert_eq!(fa.project, "local");
        assert_eq!(fa.path, "a.txt");
        assert_eq!(fa.root, fs::canonicalize(&dir).unwrap().to_string_lossy());
        #[cfg(unix)]
        {
            let link = dir.join("link.txt");
            std::os::unix::fs::symlink(&a, &link).unwrap();
            assert_eq!(s.local_files.grant(&link).unwrap(), fa);
        }
        assert_eq!(s.local_files.resolve(&fa), Some(&fs::canonicalize(&a).unwrap()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn canceled_and_failed_picker_answers_change_nothing() {
        let mut s = state();
        let before = s.layout.groups.len();
        #[cfg(not(target_arch = "wasm32"))]
        {
            handle_pick_result(&mut s, Ok(None));
            handle_pick_result(&mut s, Err(rune::FileDialogError("dialog unavailable".into())));
            assert_eq!(s.layout.groups.len(), before);
            assert!(s.local_files.by_id.is_empty());
            assert!(s.notice.as_deref().unwrap_or_default().contains("dialog unavailable"));
        }
    }

    #[test]
    fn forged_or_tampered_local_refs_are_denied_without_read_or_disclosure() {
        let dir = scratch("guard");
        let secret = dir.join("secret.txt");
        fs::write(&secret, "TOP SECRET").unwrap();
        let mut s = state();
        let forged = FileRef { project: "local".into(), root: dir.to_string_lossy().into_owned(), path: "secret.txt".into() };
        assert!(is_local(&forged));
        assert!(load(&mut s, forged.clone()));
        assert!(matches!(s.docs.files.get(&forged.id()), Some(FileDoc::Error(_))));
        assert!(s.editor.bufs.get(&forged.id()).is_none());
        assert!(!s.docs.files.values().any(|d| matches!(d, FileDoc::Text(t) if t.contains("TOP SECRET"))));

        // A valid grant cannot be widened by editing its serialized path or root.
        let real = dir.join("real.txt");
        fs::write(&real, "ok").unwrap();
        let granted = grant(&mut s, &real);
        let tampered = FileRef { path: "secret.txt".into(), ..granted.clone() };
        assert!(load(&mut s, tampered.clone()));
        assert!(matches!(s.docs.files.get(&tampered.id()), Some(FileDoc::Error(_))));
        assert!(s.editor.bufs.get(&tampered.id()).is_none());

        // Saving under a forged id never writes.
        s.editor.bufs.insert(forged.id(), crate::editor::FileBuf {
            edit: TextEdit::new("x"), base: String::new(), revision: "local:0:0".into(), file: forged.clone(),
            session: None, saving: false, stale: false, error: None,
        });
        assert!(save(&mut s, &forged.id()));
        assert_eq!(fs::read_to_string(&secret).unwrap(), "TOP SECRET");
        assert!(s.editor.bufs[&forged.id()].error.as_deref().unwrap_or_default().contains("picker"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_limit_utf8_and_binary_classification() {
        let dir = scratch("classify");
        let text = dir.join("note.txt");
        let big = dir.join("big.txt");
        let bin = dir.join("blob.bin");
        let nul = dir.join("nul.dat");
        fs::write(&text, "hello\n").unwrap();
        fs::write(&big, vec![b'a'; TEXT_LIMIT + 1]).unwrap();
        fs::write(&bin, [0xff, 0xfe, 0xfd]).unwrap();
        fs::write(&nul, b"a\0b").unwrap();
        let mut s = state();

        let f = grant(&mut s, &text);
        load(&mut s, f.clone());
        assert!(matches!(s.docs.files.get(&f.id()), Some(FileDoc::Text(t)) if t == "hello\n"));
        assert!(s.editor.bufs.get(&f.id()).is_some_and(|b| b.base == "hello\n" && !b.dirty()));

        let f = grant(&mut s, &big);
        load(&mut s, f.clone());
        assert!(matches!(s.docs.files.get(&f.id()), Some(FileDoc::Info(i)) if i.reason == "too_large" && i.size == Some((TEXT_LIMIT + 1) as u64)));
        assert!(s.editor.bufs.get(&f.id()).is_none());

        let f = grant(&mut s, &bin);
        load(&mut s, f.clone());
        assert!(matches!(s.docs.files.get(&f.id()), Some(FileDoc::Info(i)) if i.reason == "binary" && i.size == Some(3)));
        assert!(s.editor.bufs.get(&f.id()).is_none());

        let f = grant(&mut s, &nul);
        load(&mut s, f.clone());
        assert!(matches!(s.docs.files.get(&f.id()), Some(FileDoc::Info(i)) if i.reason == "binary"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_extensions_use_existing_image_and_video_docs() {
        let dir = scratch("media");
        let png = dir.join("PICTURE.PNG");
        let mp4 = dir.join("clip.MOV");
        let broken = dir.join("bad.png");
        fs::write(&png, b"\x89PNG\r\n\x1a\nnot-really-a-png").unwrap();
        fs::write(&mp4, b"movie bytes").unwrap();
        fs::write(&broken, b"x").unwrap();
        assert!(crate::editor::is_image("PICTURE.PNG"));
        assert!(crate::editor::is_video("clip.MOV"));
        let mut s = state();
        let fi = grant(&mut s, &png);
        load(&mut s, fi.clone());
        match s.docs.files.get(&fi.id()) {
            Some(FileDoc::Image(d)) => { assert_eq!(d.mime.as_deref(), Some("image/png")); assert_eq!(d.size, Some(24)); }
            _ => panic!("expected image doc"),
        }
        let fv = grant(&mut s, &mp4);
        load(&mut s, fv.clone());
        match s.docs.files.get(&fv.id()) {
            Some(FileDoc::Video(d)) => { assert_eq!(d.info.mime.as_deref(), Some("video/quicktime")); assert_eq!(d.info.size, Some(11)); }
            _ => panic!("expected video doc"),
        }
        // Oversized image reports the viewer's error instead of decoding.
        let huge = dir.join("huge.png");
        let file = fs::File::create(&huge).unwrap();
        file.set_len(IMAGE_LIMIT + 1).unwrap();
        drop(file);
        let fh = grant(&mut s, &huge);
        load(&mut s, fh.clone());
        assert!(matches!(s.docs.files.get(&fh.id()), Some(FileDoc::Image(d)) if d.error.as_deref().is_some_and(|e| e.contains("too large"))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_save_writes_preserves_mode_and_removes_temp() {
        let dir = scratch("save");
        let path = dir.join("edit.txt");
        fs::write(&path, "old\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        let mut s = state();
        let f = grant(&mut s, &path);
        load(&mut s, f.clone());
        let id = f.id();
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("new\n");
        assert!(s.editor.bufs[&id].dirty());
        assert!(save(&mut s, &id));
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(tmp_left(&dir), 0);
        let buf = &s.editor.bufs[&id];
        assert_eq!(buf.base, "new\n");
        assert!(!buf.dirty());
        assert!(!buf.saving);
        assert!(buf.error.is_none());
        assert_eq!(buf.revision, revision(b"new\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
        }
        // Nothing changed: a second save is a no-op and still clean.
        assert!(save(&mut s, &id));
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        // A Core file id is left for the caller's network hook.
        assert!(!save(&mut s, "core\0/root\0file.rs"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_conflict_keeps_disk_and_dirty_edits() {
        let dir = scratch("conflict");
        let path = dir.join("race.txt");
        fs::write(&path, "one").unwrap();
        let mut s = state();
        let f = grant(&mut s, &path);
        load(&mut s, f.clone());
        let id = f.id();
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("mine");
        fs::write(&path, "theirs").unwrap();
        assert!(save(&mut s, &id));
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        let buf = &s.editor.bufs[&id];
        assert_eq!(buf.edit.text, "mine");
        assert!(buf.dirty());
        assert!(buf.stale);
        assert!(!buf.saving);
        assert!(buf.error.as_deref().unwrap_or_default().contains("conflict"));
        assert_eq!(tmp_left(&dir), 0);
        // Reload while dirty never replaces the user's text.
        assert!(reload(&mut s, &id));
        assert_eq!(s.editor.bufs[&id].edit.text, "mine");
        assert!(s.editor.bufs[&id].stale);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_clean_updates_and_dirty_preserves_edits() {
        let dir = scratch("reload");
        let path = dir.join("r.txt");
        fs::write(&path, "v1").unwrap();
        let mut s = state();
        let f = grant(&mut s, &path);
        load(&mut s, f.clone());
        let id = f.id();
        fs::write(&path, "v2").unwrap();
        assert!(reload(&mut s, &id));
        assert_eq!(s.editor.bufs[&id].base, "v2");
        assert!(!s.editor.bufs[&id].dirty());
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Text(t)) if t == "v2"));

        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("draft");
        fs::write(&path, "v3").unwrap();
        assert!(load(&mut s, f.clone()));
        assert_eq!(s.editor.bufs[&id].edit.text, "draft");
        assert!(s.editor.bufs[&id].dirty());
        assert!(s.editor.bufs[&id].stale);
        assert_eq!(fs::read_to_string(&path).unwrap(), "v3");
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Text(t)) if t == "v2"));

        // Reload while dirty and unchanged since the buffer's base keeps the draft and clears stale.
        fs::write(&path, "v2").unwrap();
        assert!(reload(&mut s, &id));
        assert_eq!(s.editor.bufs[&id].edit.text, "draft");
        assert!(s.editor.bufs[&id].dirty());
        assert!(!s.editor.bufs[&id].stale);
        // Reload when clean loads newer disk text and clears stale.
        fs::write(&path, "v3").unwrap();
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("v2");
        assert!(reload(&mut s, &id));
        assert_eq!(s.editor.bufs[&id].base, "v3");
        assert!(!s.editor.bufs[&id].stale);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_rejects_missing_or_non_text_without_losing_dirty_edits() {
        let dir = scratch("replace");
        let path = dir.join("gone.txt");
        fs::write(&path, "text").unwrap();
        let mut s = state();
        let f = grant(&mut s, &path);
        load(&mut s, f.clone());
        let id = f.id();
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("keep");
        fs::write(&path, [0xff, 0x00]).unwrap();
        assert!(load(&mut s, f.clone()));
        assert_eq!(s.editor.bufs[&id].edit.text, "keep");
        assert!(s.editor.bufs[&id].dirty());
        assert!(s.editor.bufs[&id].stale);
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Text(t)) if t == "text"));

        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("text");
        assert!(load(&mut s, f.clone()));
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Info(i)) if i.reason == "binary"));
        assert!(s.editor.bufs.get(&id).is_none());

        fs::remove_file(&path).unwrap();
        assert!(load(&mut s, f.clone()));
        assert!(matches!(s.docs.files.get(&id), Some(FileDoc::Error(_))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_reuses_existing_local_tab_across_groups() {
        let dir = scratch("open");
        let path = dir.join("same.txt");
        fs::write(&path, "same").unwrap();
        let mut s = state();
        let file = grant(&mut s, &path);
        open_granted(&mut s, file.clone());
        let count = |s: &State| s.layout.groups.iter().flat_map(|g| g.tabs.iter()).filter(|t| matches!(t, Tab::File(f) if f == &file)).count();
        assert_eq!(count(&s), 1);
        assert!(matches!(s.docs.files.get(&file.id()), Some(FileDoc::Text(t)) if t == "same"));
        // Focus another tab, then pick the same file again: still one tab, now active.
        crate::layout::open(&mut s, Tab::Session("other".into()));
        assert_ne!(s.layout.focused().active_tab(), Some(&Tab::File(file.clone())));
        open_granted(&mut s, file.clone());
        assert_eq!(count(&s), 1);
        assert_eq!(s.layout.focused().active_tab(), Some(&Tab::File(file)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picking_again_loads_over_an_ungranted_restored_error_tab() {
        let dir = scratch("restored");
        let path = dir.join("late.txt");
        fs::write(&path, "late").unwrap();
        let mut s = state();
        let canonical = fs::canonicalize(&path).unwrap();
        let ref_ = FileRef {
            project: LOCAL_PROJECT.into(),
            root: canonical.parent().unwrap().to_string_lossy().into_owned(),
            path: "late.txt".into(),
        };
        crate::layout::open(&mut s, Tab::File(ref_.clone()));
        assert!(load(&mut s, ref_.clone()));
        assert!(matches!(s.docs.files.get(&ref_.id()), Some(FileDoc::Error(_))));
        let granted = s.local_files.grant(&canonical).unwrap();
        assert_eq!(granted, ref_);
        open_granted(&mut s, granted.clone());
        assert!(matches!(s.docs.files.get(&ref_.id()), Some(FileDoc::Text(t)) if t == "late"));
        assert!(s.editor.bufs.get(&ref_.id()).is_some_and(|b| b.base == "late"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn swapped_symlink_is_refused_on_reload_and_save() {
        let dir = scratch("symlink");
        let path = dir.join("target.txt");
        let other = dir.join("other.txt");
        fs::write(&path, "safe").unwrap();
        fs::write(&other, "OTHER").unwrap();
        let mut s = state();
        let f = grant(&mut s, &path);
        load(&mut s, f.clone());
        let id = f.id();
        s.editor.bufs.get_mut(&id).unwrap().edit = TextEdit::new("edit");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(reload(&mut s, &id));
        assert_eq!(s.editor.bufs[&id].edit.text, "edit");
        assert_eq!(s.editor.bufs[&id].base, "safe");
        assert!(s.editor.bufs[&id].stale);
        assert!(s.editor.bufs[&id].error.as_deref().unwrap_or_default().contains("symlink"));
        assert!(save(&mut s, &id));
        assert_eq!(fs::read_to_string(&other).unwrap(), "OTHER");
        assert!(s.editor.bufs[&id].error.as_deref().unwrap_or_default().contains("symlink"));
        assert_eq!(tmp_left(&dir), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
