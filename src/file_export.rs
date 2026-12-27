//! Saving a recording's audio or transcript to the user's machine.
//!
//! * Web: fetch the bytes, then a `Blob` behind `URL.createObjectURL` is clicked through a hidden
//!   anchor with `download=<sanitized title>.<ext>` and the URL is revoked.
//! * Native macOS: write `~/Downloads/<sanitized title>.<ext>`, adding ` (2)`, ` (3)`… rather than
//!   overwriting; the callback gets the absolute path so the caller can show "Saved to …".
//! * iOS: unavailable.

#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
use std::path::PathBuf;

use rune::AppHandle;

/// A filename-safe version of a recording title (no path separators, controls, or trailing dots).
pub fn sanitize_title(title: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in title.chars() {
        let ch = match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            c => c,
        };
        if ch.is_whitespace() {
            if !out.is_empty() && !space { out.push(' '); space = true; }
        } else {
            out.push(ch);
            space = false;
        }
    }
    let mut name = out.trim();
    // Drop leading dots/spaces (a title like "../../etc/passwd" must not look like a path).
    while name.starts_with('.') || name.starts_with(' ') { name = &name[1..]; }
    let mut name: String = name.chars().take(80).collect();
    while name.ends_with('.') || name.ends_with(' ') { name.pop(); }
    if name.is_empty() { "recording".to_owned() } else { name }
}

/// `<sanitized title>.<ext>`.
pub fn file_name(title: &str, ext: &str) -> String { format!("{}.{ext}", sanitize_title(title)) }

/// `~/Downloads` (created if needed) on native macOS.
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
fn downloads_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("No home directory")?;
    let dir = home.join("Downloads");
    if !dir.is_dir() { std::fs::create_dir_all(&dir).map_err(|e| format!("Creating {}: {e}", dir.display()))?; }
    Ok(dir)
}

/// Write `bytes` to the first free `base.ext`, `base (2).ext`, `base (3).ext`… and return its path.
#[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
pub fn write_unique(dir: &std::path::Path, base: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write as _;
    for n in 1..=1000 {
        let name = if n == 1 { format!("{base}.{ext}") } else { format!("{base} ({n}).{ext}") };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(bytes).map_err(|e| format!("Writing {}: {e}", path.display()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Writing {}: {e}", path.display())),
        }
    }
    Err(format!("Too many files named {base}.{ext} in {}", dir.display()))
}

/// Fetch `GET /api/recordings/{id}/audio.wav` and save it; the callback gets the saved path.
pub fn save_recording_audio<S: 'static>(
    h: &AppHandle<S>,
    recording_id: &str,
    title: &str,
    done: impl FnOnce(&mut S, Result<String, String>, &mut rune::Tx) + Send + 'static,
) {
    save(h, format!("/api/recordings/{recording_id}/audio.wav"), title, "wav", "audio/wav", done);
}

/// Fetch `GET /api/recordings/{id}/transcript.txt` and save it; the callback gets the saved path.
pub fn save_recording_transcript<S: 'static>(
    h: &AppHandle<S>,
    recording_id: &str,
    title: &str,
    done: impl FnOnce(&mut S, Result<String, String>, &mut rune::Tx) + Send + 'static,
) {
    save(h, format!("/api/recordings/{recording_id}/transcript.txt"), title, "txt", "text/plain; charset=utf-8", done);
}

fn save<S: 'static>(
    h: &AppHandle<S>,
    path: String,
    title: &str,
    ext: &'static str,
    accept: &'static str,
    done: impl FnOnce(&mut S, Result<String, String>, &mut rune::Tx) + Send + 'static,
) {
    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    {
        let base = sanitize_title(title);
        let app = h.clone();
        crate::net::send_binary(h, path, accept, move |s, result, tx| {
            let mut done = Some(done);
            let bytes = match result {
                Ok(bytes) => bytes,
                Err(e) => {
                    if let Some(done) = done.take() { done(s, Err(e), tx); }
                    return;
                }
            };
            let Some(done) = done.take() else { return };
            let app = app.clone();
            // A long recording is large: write it off the UI thread.
            std::thread::spawn(move || {
                let result = (|| {
                    let dir = downloads_dir()?;
                    write_unique(&dir, &base, ext, &bytes).map(|p| p.display().to_string())
                })();
                app.update(move |s, tx| { done(s, result, tx); tx.instant(); });
            });
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        let name = file_name(title, ext);
        crate::net::send_binary(h, path, accept, move |s, result, tx| {
            let result = result.and_then(|bytes| download_web(&name, &bytes));
            done(s, result, tx);
        });
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (path, title, ext, accept);
        h.update(move |s, tx| done(s, Err("Saving recordings is not available on this device yet".to_owned()), tx));
    }
}

#[cfg(target_arch = "wasm32")]
fn download_web(name: &str, bytes: &[u8]) -> Result<String, String> {
    use wasm_bindgen::JsCast;
    let win = web_sys::window().ok_or("no window")?;
    let doc = win.document().ok_or("no document")?;
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&array);
    let blob = web_sys::Blob::new_with_u8_array_sequence(parts.as_ref()).map_err(|e| format!("Creating the download: {e:?}"))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|e| format!("Creating the download: {e:?}"))?;
    let run = (|| -> Result<(), String> {
        let anchor = doc.create_element("a").map_err(|e| format!("Creating the download: {e:?}"))?.dyn_into::<web_sys::HtmlAnchorElement>().map_err(|_| "Creating the download: not an anchor".to_owned())?;
        anchor.set_href(&url);
        anchor.set_download(name);
        let _ = anchor.set_attribute("style", "display:none");
        let body = doc.body().ok_or("no document body")?;
        body.append_child(&anchor).map_err(|e| format!("Creating the download: {e:?}"))?;
        anchor.click();
        web_sys::Element::remove(&anchor);
        Ok(())
    })();
    let _ = web_sys::Url::revoke_object_url(&url);
    run.map(|_| format!("Downloads/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_path_separators_and_reserved_characters() {
        assert_eq!(sanitize_title("a/b\\c:d*e?f\"g<h>i|j"), "a b c d e f g h i j");
        assert_eq!(sanitize_title("  Weekly   sync  "), "Weekly sync");
        assert_eq!(sanitize_title("../../etc/passwd"), "etc passwd");
        assert_eq!(sanitize_title("line\nbreak\there"), "line break here");
    }

    #[test]
    fn falls_back_to_a_name_when_nothing_is_left() {
        assert_eq!(sanitize_title(""), "recording");
        assert_eq!(sanitize_title(" .. "), "recording");
        assert_eq!(sanitize_title("\u{7}"), "recording");
    }

    #[test]
    fn truncates_long_titles_and_drops_trailing_dots() {
        let long = "a".repeat(200);
        assert_eq!(sanitize_title(&long).chars().count(), 80);
        assert_eq!(sanitize_title("Notes..."), "Notes");
        assert_eq!(sanitize_title("foo. "), "foo");
        assert_eq!(file_name("Weekly sync", "wav"), "Weekly sync.wav");
    }

    #[cfg(all(not(target_arch = "wasm32"), not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn collision_naming_adds_a_counter() {
        let dir = std::env::temp_dir().join(format!("nexus-rune-export-{}-{}", std::process::id(), crate::fmt::now() as u64));
        std::fs::create_dir_all(&dir).unwrap();
        let one = write_unique(&dir, "Weekly sync", "wav", b"one").unwrap();
        let two = write_unique(&dir, "Weekly sync", "wav", b"two").unwrap();
        let three = write_unique(&dir, "Weekly sync", "wav", b"three").unwrap();
        assert_eq!(one.file_name().unwrap(), "Weekly sync.wav");
        assert_eq!(two.file_name().unwrap(), "Weekly sync (2).wav");
        assert_eq!(three.file_name().unwrap(), "Weekly sync (3).wav");
        assert_eq!(std::fs::read(&two).unwrap(), b"two");
        assert_eq!(std::fs::read(&three).unwrap(), b"three");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
