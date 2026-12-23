//! Pure explorer logic for Rune's Files sidebar: name validation, path joins, move rules, inline
//! rename selection and tab path remapping. The tree itself stays in `panes.rs`.

/// Validate a new entry name typed inline or sent to Core.
pub fn validate_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() { return Err("A name is required.".into()); }
    if trimmed == "." || trimmed == ".." { return Err("That name is not allowed.".into()); }
    if trimmed.contains('/') || trimmed.contains('\\') { return Err("A name cannot contain a path separator.".into()); }
    if trimmed.chars().any(|c| c.is_control()) { return Err("A name cannot contain control characters.".into()); }
    Ok(trimmed.to_owned())
}

/// Join a directory (relative workspace path or absolute host path) and a leaf name. `""` is a
/// workspace root, `/` a filesystem root.
pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() }
    else if dir.ends_with('/') { format!("{dir}{name}") }
    else { format!("{dir}/{name}") }
}

/// The parent directory and leaf name of a path. `"/a"` is in `"/"`, `"a"` has `""` as its parent.
pub fn split_parent(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((p, n)) => if p.is_empty() && path.starts_with('/') { ("/", n) } else { (p, n) },
        None => ("", path),
    }
}

pub fn parent(path: &str) -> &str { split_parent(path).0 }
pub fn file_name(path: &str) -> &str { split_parent(path).1 }

/// The rename result for a path and a typed leaf name.
pub fn rename_path(path: &str, new_name: &str) -> Result<String, String> {
    let name = validate_name(new_name)?;
    let (parent, old) = split_parent(path);
    if old.is_empty() { return Err("This entry cannot be renamed.".into()); }
    if name == old { return Ok(path.to_owned()); }
    Ok(join(parent, &name))
}

/// The byte selection that preselects a file name without its extension (`.bashrc` keeps its dot;
/// `a.tar.gz` selects `a.tar`).
pub fn rename_selection(name: &str) -> (usize, usize) {
    match name.rfind('.') {
        Some(i) if i > 0 => (0, i),
        _ => (0, name.len()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveDecision {
    /// Dropping here would leave the entry where it is.
    Noop,
    Move { from: String, to: String },
}

/// Whether dropping `src` into `target_dir` is allowed, and where it lands. Refuses a folder into
/// itself or a descendant, and a destination name that already exists. `exists` receives the
/// destination path. Works for both relative workspace paths and absolute host paths.
pub fn plan_move(src: &str, src_is_dir: bool, target_dir: &str, exists: impl Fn(&str) -> bool) -> Result<MoveDecision, String> {
    let name = file_name(src);
    if name.is_empty() { return Err("This entry cannot be moved.".into()); }
    let dest = if target_dir.len() > 1 { target_dir.trim_end_matches('/') } else { target_dir };
    if parent(src) == dest { return Ok(MoveDecision::Noop); }
    if src_is_dir && (dest == src || dest.starts_with(&join(src, ""))) {
        return Err("Cannot move a folder into itself.".into());
    }
    let to = join(dest, name);
    if exists(&to) { return Err(format!("“{name}” already exists there.")); }
    Ok(MoveDecision::Move { from: src.to_owned(), to })
}

/// The `(root, path)` pair of a host FileRef for an absolute path.
pub fn host_parts(abs: &str) -> (String, String) {
    let trimmed = abs.trim_end_matches('/');
    if trimmed.is_empty() { return ("/".into(), String::new()); }
    let (root, name) = split_parent(trimmed);
    (if root.is_empty() { "/".into() } else { root.to_owned() }, name.to_owned())
}

/// A path after a file or folder at `from` is renamed or moved to `to`. Files below a folder
/// follow it; unrelated paths return `None`.
pub fn remap_path(path: &str, from: &str, to: &str) -> Option<String> {
    if from.is_empty() || from == to { return None; }
    if path == from { return Some(to.to_owned()); }
    if let Some(rest) = path.strip_prefix(from).and_then(|r| r.strip_prefix('/')) {
        return Some(join(to, rest));
    }
    None
}

/// The directory prefix to list for typed folder-path completion: everything through the last
/// `/` (or `~` alone), and `None` when there is no listable path yet.
pub fn folder_completion_dir(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() { return None; }
    if let Some(i) = t.rfind('/') {
        if i == 0 { return Some("/".into()); }
        return Some(t[..=i].to_owned());
    }
    if t == "~" { return Some("~".into()); }
    if t.starts_with('/') { return Some("/".into()); }
    None
}

/// The completed path after choosing `name` inside `dir`.
pub fn complete_folder_path(dir: &str, name: &str) -> String {
    join(dir, name).trim_end_matches('/').to_owned() + "/"
}

/// Whether a reply for `reply_project`/`reply_root` still belongs to the tree currently shown.
pub fn same_root(project: &str, root: &str, current_project: Option<&str>, current_root: Option<&str>) -> bool {
    current_project == Some(project) && current_root == Some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_refuses_empty_dots_separators_and_controls() {
        assert_eq!(validate_name("  notes.txt ").unwrap(), "notes.txt");
        assert_eq!(validate_name("src").unwrap(), "src");
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("a\\b").is_err());
        assert!(validate_name("a\nb").is_err());
        assert!(validate_name("a\0b").is_err());
    }

    #[test]
    fn joins_handle_workspace_roots_relative_dirs_and_host_roots() {
        assert_eq!(join("", "a.txt"), "a.txt");
        assert_eq!(join("src", "a.txt"), "src/a.txt");
        assert_eq!(join("src/", "a.txt"), "src/a.txt");
        assert_eq!(join("/", "tmp"), "/tmp");
        assert_eq!(join("/tmp", "a.txt"), "/tmp/a.txt");
        assert_eq!(split_parent("src/a.txt"), ("src", "a.txt"));
        assert_eq!(split_parent("a.txt"), ("", "a.txt"));
        assert_eq!(split_parent("/a"), ("/", "a"));
        assert_eq!(split_parent("/tmp/a"), ("/tmp", "a"));
        assert_eq!(parent("src/a"), "src");
        assert_eq!(file_name("src/a"), "a");
    }

    #[test]
    fn rename_preselects_the_stem_without_the_extension() {
        assert_eq!(rename_selection("main.rs"), (0, 4));
        assert_eq!(rename_selection("a.tar.gz"), (0, 5));
        assert_eq!(rename_selection(".bashrc"), (0, 7));
        assert_eq!(rename_selection("Makefile"), (0, 8));
        assert_eq!(rename_path("src/main.rs", "lib.rs").unwrap(), "src/lib.rs");
        assert_eq!(rename_path("src/main.rs", "main.rs").unwrap(), "src/main.rs");
        assert!(rename_path("src/main.rs", "").is_err());
        assert!(rename_path("src/main.rs", "../x").is_err(), "a path separator is refused");
        assert_eq!(rename_path("src/main.rs", "a..rs").unwrap(), "src/a..rs", "dots inside a name are allowed");
    }

    #[test]
    fn moves_refuse_self_descendants_and_existing_names() {
        let none = |_: &str| false;
        assert_eq!(plan_move("src/a.rs", false, "docs", none).unwrap(), MoveDecision::Move { from: "src/a.rs".into(), to: "docs/a.rs".to_owned() });
        assert_eq!(plan_move("a.rs", false, "", none).unwrap(), MoveDecision::Noop, "same folder is a no-op");
        assert_eq!(plan_move("src", true, "", none).unwrap(), MoveDecision::Noop, "a root folder is already at the root");
        assert!(plan_move("src", true, "src", none).is_err(), "a folder into itself");
        assert!(plan_move("src", true, "src/ui", none).is_err(), "a folder into its descendant");
        assert!(plan_move("src", true, "src/ui/deep", none).is_err(), "deep descendant");
        assert!(plan_move("src/a.rs", false, "docs", |p| p == "docs/a.rs").is_err(), "a name that exists");
        assert!(plan_move("src", true, "src2", none).is_ok(), "a sibling with a shared prefix is not a descendant");
        assert_eq!(plan_move("/tmp/a.txt", false, "/var", none).unwrap(), MoveDecision::Move { from: "/tmp/a.txt".into(), to: "/var/a.txt".to_owned() });
        assert_eq!(plan_move("/tmp/dir", true, "/tmp/dir/sub", none).unwrap_err(), "Cannot move a folder into itself.");
    }

    #[test]
    fn a_renamed_or_moved_folder_remaps_files_below_it() {
        assert_eq!(remap_path("src/main.rs", "src", "lib").as_deref(), Some("lib/main.rs"));
        assert_eq!(remap_path("src/main.rs", "src/main.rs", "src/lib.rs").as_deref(), Some("src/lib.rs"));
        assert_eq!(remap_path("srcx/main.rs", "src", "lib"), None);
        assert_eq!(remap_path("docs/a.md", "src", "lib"), None);
        assert_eq!(remap_path("/tmp/a/x.txt", "/tmp/a", "/var/b").as_deref(), Some("/var/b/x.txt"));
        assert_eq!(remap_path("sr", "src", "lib"), None);
    }

    #[test]
    fn folder_path_completion_lists_the_directory_being_typed() {
        assert_eq!(folder_completion_dir("/tmp/nex"), Some("/tmp/".into()));
        assert_eq!(folder_completion_dir("/"), Some("/".into()));
        assert_eq!(folder_completion_dir("~/proj"), Some("~/".into()));
        assert_eq!(folder_completion_dir("~"), Some("~".into()));
        assert_eq!(folder_completion_dir("relative"), None);
        assert_eq!(folder_completion_dir(""), None);
        assert_eq!(complete_folder_path("/tmp/", "proj"), "/tmp/proj/");
        assert_eq!(complete_folder_path("/", "tmp"), "/tmp/");
    }

    #[test]
    fn stale_replies_are_dropped_when_the_root_or_project_changed() {
        assert!(same_root("p1", "/w/main", Some("p1"), Some("/w/main")));
        assert!(!same_root("p1", "/w/main", Some("p1"), Some("/w/tree")));
        assert!(!same_root("p1", "/w/main", Some("p2"), Some("/w/main")));
        assert!(!same_root("p1", "/w/main", None, None));
    }
}
