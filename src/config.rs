use crate::editor::Editor;
use crate::terminal::Terminal;
use glob::Pattern;
use serde::Deserialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// A project name that has been canonicalized with respect to search-path precedence.
/// Can only be constructed within this module, ensuring that all project names
/// respect the disambiguation rules in `available_projects_from_paths`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct CanonicalName(String);

impl CanonicalName {
    fn new(s: String) -> Self {
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CanonicalName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::borrow::Borrow<str> for CanonicalName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for CanonicalName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<std::path::Path> for CanonicalName {
    fn as_ref(&self) -> &std::path::Path {
        self.0.as_ref()
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl CanonicalName {
    pub fn for_test(s: impl Into<String>) -> Self {
        Self(s.into())
    }
}

static TERMINAL_CELL: OnceLock<RwLock<Terminal>> = OnceLock::new();

fn terminal_cell() -> &'static RwLock<Terminal> {
    TERMINAL_CELL.get_or_init(|| {
        let initial = if let Ok(env_val) = std::env::var("WORMHOLE_TERMINAL") {
            Terminal::from_name(&env_val).unwrap_or_else(|e| panic!("{e}"))
        } else if let Some(cfg_val) = load_config_file().terminal {
            Terminal::from_name(&cfg_val).unwrap_or_else(|e| panic!("{e}"))
        } else {
            Terminal::Alacritty { tmux: true }
        };
        RwLock::new(initial)
    })
}

pub fn terminal() -> Terminal {
    *terminal_cell().read().unwrap()
}

pub fn set_terminal(terminal: Terminal) {
    *terminal_cell().write().unwrap() = terminal;
}

pub fn toggle_terminal() -> Terminal {
    let mut guard = terminal_cell().write().unwrap();
    let next = guard.toggled();
    *guard = next;
    next
}

static EDITOR: OnceLock<RwLock<Editor>> = OnceLock::new();

fn editor_cell() -> &'static RwLock<Editor> {
    EDITOR.get_or_init(|| RwLock::new(initial_editor()))
}

/// The `wormhole.toml` `editor` field is the source of truth; `WORMHOLE_EDITOR`
/// is a fallback for when it is absent.
fn initial_editor() -> Editor {
    editor_from_config_file().unwrap_or_else(editor_from_env)
}

fn editor_from_config_file() -> Option<Editor> {
    load_config_file()
        .editor
        .and_then(|name| Editor::from_name(&name))
}

fn editor_from_env() -> Editor {
    match std::env::var("WORMHOLE_EDITOR").ok().as_deref() {
        Some("none") => Editor::None,
        Some("cursor") | None => Editor::Cursor,
        Some("code") => Editor::VSCode,
        Some("code-insiders") => Editor::VSCodeInsiders,
        Some("emacs") => Editor::Emacs,
        Some("idea") => Editor::IntelliJ,
        Some("pycharm") => Editor::PyCharm,
        _ => Editor::Cursor,
    }
}

/// The active editor. Global and switchable at runtime via [`set_editor`];
/// seeded from `wormhole.toml` on first access.
pub fn editor() -> Editor {
    editor_cell().read().unwrap().clone()
}

pub fn set_editor(editor: Editor) {
    *editor_cell().write().unwrap() = editor;
}

/// Re-read the `editor` field from `wormhole.toml`, applying it as the active
/// editor. Invoked by `wormhole refresh`.
pub fn reload_editor() {
    if let Some(editor) = editor_from_config_file() {
        set_editor(editor);
    }
}

static PORT: OnceLock<u16> = OnceLock::new();

pub fn wormhole_port() -> u16 {
    *PORT.get_or_init(|| {
        std::env::var("WORMHOLE_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(7117)
    })
}

// --- Global config: ~/.wormhole/wormhole.toml ---

#[derive(Debug, Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    search_paths: Vec<SearchPathEntry>,
    #[serde(default)]
    projects: Vec<String>,
    worktree_dir: Option<String>,
    #[serde(default)]
    card_commands: Vec<String>,
    editor: Option<String>,
    terminal: Option<String>,
    #[serde(default)]
    editors: Vec<EditorOverrideEntry>,
    #[serde(default)]
    project_layout: std::collections::BTreeMap<String, Vec<Pane>>,
    #[serde(default)]
    worktree_links: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

/// A pane added to a project's tmux window when the window is first opened,
/// from the `[project_layout]` table in `wormhole.toml`. The table's keys are
/// globs over project keys. The window opens with
/// a shell in the project's working tree; each pane splits off one more pane,
/// also in the working tree, and runs `command` in a shell there.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Pane {
    /// Which side of the currently focused pane the new one goes.
    #[serde(default)]
    pub split: Split,
    /// Typed into the new pane's shell, so it gets the PATH, aliases and
    /// WORMHOLE_* variables of an interactive shell, and the shell is still
    /// there when it exits. A plain shell if absent.
    pub command: Option<String>,
    /// Width (right/left) or height (below/above) of the new pane, in cells or
    /// as a percentage: `"80"` or `"50%"`. tmux shares the space equally if absent.
    pub size: Option<String>,
    /// Whether the new pane takes focus when it opens, as a split in tmux does.
    /// The last pane to take focus is the one left focused; if none does, the
    /// shell keeps it.
    #[serde(default = "default_true")]
    pub focus: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    #[default]
    Right,
    Left,
    Below,
    Above,
}

impl Pane {
    /// Whether `size` is something tmux accepts: cells, or a percentage.
    pub fn size_is_valid(&self) -> bool {
        match &self.size {
            None => true,
            Some(size) => {
                let digits = size.strip_suffix('%').unwrap_or(size);
                !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
            }
        }
    }
}

/// The `[project_layout]` table of `wormhole.toml`, resolved for one project:
/// the panes of every entry whose key glob matches `project_key` (`repo:branch`,
/// or `repo` for a repo-level project), in key order. Re-read on each call (as
/// `card_commands` is) so a layout can be changed without restarting the server.
pub fn project_layout(project_key: &str) -> Vec<Pane> {
    layout_for(load_config_file().project_layout, project_key)
}

/// An entry with an invalid glob is dropped with an error, as is a pane with a
/// malformed `size`, since tmux would reject the split.
fn layout_for(
    table: std::collections::BTreeMap<String, Vec<Pane>>,
    project_key: &str,
) -> Vec<Pane> {
    table
        .into_iter()
        .filter(|(key, _)| match Pattern::new(key) {
            Ok(pattern) => pattern.matches(project_key),
            Err(e) => {
                crate::util::error(&format!(
                    "Invalid project glob {key:?} in project_layout: {e}"
                ));
                false
            }
        })
        .flat_map(|(_, panes)| panes)
        .filter(|pane| {
            let ok = pane.size_is_valid();
            if !ok {
                crate::util::error(&format!(
                    "Ignoring pane with invalid size {:?} in project_layout \
                     (want cells or a percentage, e.g. \"80\" or \"50%\")",
                    pane.size.as_deref().unwrap_or("")
                ));
            }
            ok
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct EditorOverrideEntry {
    glob: String,
    editor: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SearchPathEntry {
    Simple(String),
    WithOptions {
        path: String,
        #[serde(default)]
        exclude: Vec<String>,
    },
}

impl SearchPathEntry {
    fn path(&self) -> &str {
        match self {
            SearchPathEntry::Simple(p) => p,
            SearchPathEntry::WithOptions { path, .. } => path,
        }
    }

    fn exclude(&self) -> &[String] {
        match self {
            SearchPathEntry::Simple(_) => &[],
            SearchPathEntry::WithOptions { exclude, .. } => exclude,
        }
    }
}

struct ResolvedConfig {
    search_paths: Vec<ResolvedSearchPath>,
    projects: Vec<PathBuf>,
    worktree_dir: PathBuf,
    default_project: Option<String>,
    editor_overrides: Vec<EditorOverride>,
    worktree_links: Vec<(PathBuf, Vec<(String, PathBuf)>)>,
}

struct EditorOverride {
    pattern: Pattern,
    editor: Editor,
}

pub struct ResolvedSearchPath {
    pub path: PathBuf,
    pub exclude: Vec<String>,
}

static CONFIG: OnceLock<ResolvedConfig> = OnceLock::new();

fn config() -> &'static ResolvedConfig {
    CONFIG.get_or_init(load_config)
}

fn load_config() -> ResolvedConfig {
    let file = load_config_file();

    let search_paths = if let Ok(env_val) = std::env::var("WORMHOLE_SEARCH_PATHS") {
        env_val
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|s| ResolvedSearchPath {
                path: expand_tilde(s),
                exclude: vec![],
            })
            .collect()
    } else {
        file.search_paths
            .iter()
            .map(|entry| ResolvedSearchPath {
                path: expand_tilde(entry.path()),
                exclude: entry.exclude().to_vec(),
            })
            .collect()
    };

    let projects = file.projects.iter().map(|s| expand_tilde(s)).collect();

    let worktree_dir = std::env::var("WORMHOLE_WORKTREE_DIR")
        .ok()
        .map(|s| expand_tilde(&s))
        .or_else(|| file.worktree_dir.as_deref().map(expand_tilde))
        .unwrap_or_else(default_worktree_dir);

    let default_project = std::env::var("WORMHOLE_DEFAULT_PROJECT")
        .ok()
        .filter(|name| !name.is_empty());

    let editor_overrides = file
        .editors
        .iter()
        .filter_map(
            |entry| match (Pattern::new(&entry.glob), Editor::from_name(&entry.editor)) {
                (Ok(pattern), Some(editor)) => Some(EditorOverride { pattern, editor }),
                (Err(e), _) => {
                    crate::util::error(&format!("Invalid editor glob {:?}: {e}", entry.glob));
                    None
                }
                (_, None) => {
                    crate::util::error(&format!(
                        "Unknown editor {:?} in editors config",
                        entry.editor
                    ));
                    None
                }
            },
        )
        .collect();

    let worktree_links = file
        .worktree_links
        .iter()
        .map(|(dir, links)| {
            let links = links
                .iter()
                .map(|(name, target)| (name.clone(), expand_tilde(target)))
                .collect();
            (canonicalize(&expand_tilde(dir)), links)
        })
        .collect();

    ResolvedConfig {
        search_paths,
        projects,
        worktree_dir,
        default_project,
        editor_overrides,
        worktree_links,
    }
}

/// The editor mapped to `project_name` by the first matching `editors` glob in
/// `wormhole.toml`, if any. Falls back to the global [`editor`] when none match.
pub fn editor_for(project_name: &str) -> Option<Editor> {
    config()
        .editor_overrides
        .iter()
        .find(|o| o.pattern.matches(project_name))
        .map(|o| o.editor.clone())
}

/// `~/.wormhole/wormhole.toml`, or the file named by `WORMHOLE_CONFIG`.
fn config_file_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var("WORMHOLE_CONFIG")
        .ok()
        .filter(|p| !p.is_empty())
    {
        return Some(expand_tilde(&path));
    }
    dirs::home_dir().map(|home| home.join(".wormhole/wormhole.toml"))
}

fn load_config_file() -> ConfigFile {
    let Some(path) = config_file_path() else {
        return ConfigFile::default();
    };
    let Ok(contents) = std::fs::read_to_string(&path) else {
        return ConfigFile::default();
    };
    match toml::from_str(&contents) {
        Ok(config) => config,
        Err(e) => {
            // Say so: one bad key otherwise silently costs every other setting.
            crate::util::error(&format!("Failed to parse {}: {e}", path.display()));
            ConfigFile::default()
        }
    }
}

/// Write the `editor` field back to `wormhole.toml`, preserving the rest of the
/// file (other keys, comments, formatting). Keeps the file — the source of
/// truth — in sync when the editor is switched via `wormhole editor <name>`.
pub fn persist_editor(editor: &Editor) {
    let Some(path) = config_file_path() else {
        return;
    };
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    let mut doc = match contents.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(e) => {
            crate::util::error(&format!("Failed to parse {}: {e}", path.display()));
            return;
        }
    };
    doc["editor"] = toml_edit::value(editor.name());
    if let Err(e) = std::fs::write(&path, doc.to_string()) {
        crate::util::error(&format!("Failed to write {}: {e}", path.display()));
    }
}

fn default_worktree_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("worktrees")
}

fn expand_tilde(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(s)
}

pub fn search_paths() -> Vec<&'static ResolvedSearchPath> {
    config().search_paths.iter().collect()
}

pub fn worktree_dir() -> &'static Path {
    &config().worktree_dir
}

/// The `[worktree_links]` symlinks (name, target) for a repo: those configured for
/// any directory containing it. They belong in the directory holding the repo's
/// task worktrees.
pub fn worktree_links(repo_path: &Path) -> Vec<&'static (String, PathBuf)> {
    let repo_path = canonicalize(repo_path);
    config()
        .worktree_links
        .iter()
        .filter(|(dir, _)| repo_path.starts_with(dir))
        .flat_map(|(_, links)| links)
        .collect()
}

fn canonicalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn default_project() -> Option<&'static str> {
    config().default_project.as_deref()
}

/// Re-read card_commands from the config file (not cached).
pub fn reload_card_commands() -> Vec<String> {
    load_config_file().card_commands
}

pub fn is_excluded(name: &str, search_dir: &Path) -> bool {
    for sp in &config().search_paths {
        if sp.path == search_dir {
            return sp.exclude.iter().any(|pattern| {
                Pattern::new(pattern)
                    .map(|p| p.matches(name))
                    .unwrap_or(false)
            });
        }
    }
    false
}

pub fn available_projects() -> std::collections::BTreeMap<CanonicalName, PathBuf> {
    let paths: Vec<PathBuf> = search_paths().iter().map(|sp| sp.path.clone()).collect();
    available_projects_from(&paths, &config().projects)
}

/// Projects in `search_paths`, plus the individually configured `projects`. An
/// individual project whose name clashes gets its parent directory's name as a
/// prefix, as for a clash between search paths.
fn available_projects_from(
    search_paths: &[PathBuf],
    projects: &[PathBuf],
) -> std::collections::BTreeMap<CanonicalName, PathBuf> {
    let mut result = available_projects_from_paths(search_paths);
    for path in projects.iter().filter(|p| p.is_dir()) {
        let name_of = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(String::from);
        let (Some(dir_name), Some(parent_name)) = (name_of(path), path.parent().and_then(name_of))
        else {
            continue;
        };
        let name = if result.contains_key(dir_name.as_str()) {
            format!("{parent_name}-{dir_name}")
        } else {
            dir_name
        };
        result
            .entry(CanonicalName::new(name))
            .or_insert(path.clone());
    }
    result
}

fn available_projects_from_paths(
    search_paths: &[PathBuf],
) -> std::collections::BTreeMap<CanonicalName, PathBuf> {
    use std::collections::{BTreeMap, HashSet};

    let mut result: BTreeMap<CanonicalName, PathBuf> = BTreeMap::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for search_dir in search_paths {
        let parent_name = search_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");

        if let Ok(entries) = std::fs::read_dir(search_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(dir_name) = entry.file_name().to_str().map(String::from) else {
                    continue;
                };
                if dir_name.starts_with('.') || is_excluded(&dir_name, search_dir) {
                    continue;
                }
                // Skip git worktrees - they're tasks, not projects
                if crate::git::is_worktree(&path) {
                    continue;
                }

                if seen_names.contains(&dir_name) {
                    let prefixed = format!("{}-{}", parent_name, dir_name);
                    result.entry(CanonicalName::new(prefixed)).or_insert(path);
                } else {
                    seen_names.insert(dir_name.clone());
                    result.insert(CanonicalName::new(dir_name), path);
                }
            }
        }
    }
    result
}

/// Look up the canonical name for a project path, respecting search-path precedence.
/// Falls back to the directory name if the path isn't in any search path.
pub fn canonical_project_name(path: &Path) -> CanonicalName {
    canonical_project_name_avoiding(path, |_| false)
}

/// Like [`canonical_project_name`], but also avoids names for which `is_taken`
/// returns true (e.g. projects already registered at a different path).
pub fn canonical_project_name_avoiding(
    path: &Path,
    is_taken: impl Fn(&str) -> bool,
) -> CanonicalName {
    canonical_project_name_from(path, &available_projects(), is_taken)
}

fn canonical_project_name_from(
    path: &Path,
    available: &std::collections::BTreeMap<CanonicalName, PathBuf>,
    is_taken: impl Fn(&str) -> bool,
) -> CanonicalName {
    let canonical_path = canonicalize(path);
    for (name, available_path) in available {
        if (available_path == path || canonicalize(available_path) == canonical_path)
            && !is_taken(name.as_str())
        {
            return name.clone();
        }
    }
    let dir_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    // A name already used by a configured or registered project gets ancestor
    // directory names as a prefix until it is unique.
    let mut name = dir_name;
    let ancestor_names = path
        .ancestors()
        .skip(1)
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()));
    for ancestor_name in ancestor_names {
        if !available.contains_key(name.as_str()) && !is_taken(&name) {
            break;
        }
        name = format!("{ancestor_name}-{name}");
    }
    CanonicalName::new(name)
}

pub fn resolve_project_name(name: &str) -> Option<(CanonicalName, PathBuf)> {
    available_projects().remove_entry(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn git_init(path: &Path) {
        Command::new("git")
            .args(["init"])
            .current_dir(path)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(path)
            .output()
            .unwrap();
    }

    #[test]
    fn unregistered_path_does_not_take_a_registered_projects_name() {
        let available = std::collections::BTreeMap::from([(
            CanonicalName::new("delta".to_string()),
            PathBuf::from("/src/delta"),
        )]);
        let name = canonical_project_name_from(Path::new("/tmp/w/delta"), &available, |_| false);
        assert_ne!(name.as_str(), "delta");
        assert!(!available.contains_key(name.as_str()));
    }

    #[test]
    fn test_first_occurrence_gets_simple_name() {
        let temp = TempDir::new().unwrap();
        let dir1 = temp.path().join("repos");
        let dir2 = temp.path().join("devenv");
        std::fs::create_dir_all(dir1.join("temporal")).unwrap();
        std::fs::create_dir_all(dir2.join("temporal")).unwrap();

        let paths = vec![dir1.clone(), dir2.clone()];
        let projects = available_projects_from_paths(&paths);

        assert_eq!(
            projects.get("temporal"),
            Some(&dir1.join("temporal")),
            "First occurrence should get simple name"
        );
        assert_eq!(
            projects.get("devenv-temporal"),
            Some(&dir2.join("temporal")),
            "Later occurrence should get prefixed name"
        );
    }

    #[test]
    fn test_no_clash_keeps_simple_names() {
        let temp = TempDir::new().unwrap();
        let dir1 = temp.path().join("repos");
        let dir2 = temp.path().join("devenv");
        std::fs::create_dir_all(dir1.join("project-a")).unwrap();
        std::fs::create_dir_all(dir2.join("project-b")).unwrap();

        let paths = vec![dir1.clone(), dir2.clone()];
        let projects = available_projects_from_paths(&paths);

        assert_eq!(projects.get("project-a"), Some(&dir1.join("project-a")));
        assert_eq!(projects.get("project-b"), Some(&dir2.join("project-b")));
        assert!(projects.get("repos-project-a").is_none());
        assert!(projects.get("devenv-project-b").is_none());
    }

    #[test]
    fn test_hidden_dirs_excluded() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("repos");
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::create_dir_all(dir.join("visible")).unwrap();

        let paths = vec![dir.clone()];
        let projects = available_projects_from_paths(&paths);

        assert!(projects.get(".hidden").is_none());
        assert_eq!(projects.get("visible"), Some(&dir.join("visible")));
    }

    #[test]
    fn test_three_way_clash() {
        let temp = TempDir::new().unwrap();
        let dir1 = temp.path().join("repos");
        let dir2 = temp.path().join("devenv");
        let dir3 = temp.path().join("work");
        std::fs::create_dir_all(dir1.join("temporal")).unwrap();
        std::fs::create_dir_all(dir2.join("temporal")).unwrap();
        std::fs::create_dir_all(dir3.join("temporal")).unwrap();

        let paths = vec![dir1.clone(), dir2.clone(), dir3.clone()];
        let projects = available_projects_from_paths(&paths);

        assert_eq!(projects.get("temporal"), Some(&dir1.join("temporal")));
        assert_eq!(
            projects.get("devenv-temporal"),
            Some(&dir2.join("temporal"))
        );
        assert_eq!(projects.get("work-temporal"), Some(&dir3.join("temporal")));
    }

    #[test]
    fn test_worktrees_excluded() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("src");
        std::fs::create_dir_all(&dir).unwrap();

        let repo = dir.join("my-repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_init(&repo);

        let worktree = dir.join("my-branch");
        Command::new("git")
            .args([
                "worktree",
                "add",
                "-b",
                "my-branch",
                worktree.to_str().unwrap(),
            ])
            .current_dir(&repo)
            .output()
            .unwrap();

        let paths = vec![dir.clone()];
        let projects = available_projects_from_paths(&paths);

        assert_eq!(projects.get("my-repo"), Some(&repo));
        assert!(
            projects.get("my-branch").is_none(),
            "Worktrees should not appear as projects"
        );
    }

    #[test]
    fn test_submodules_included() {
        let temp = TempDir::new().unwrap();

        let parent = temp.path().join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        git_init(&parent);

        let child_src = temp.path().join("child-src");
        std::fs::create_dir_all(&child_src).unwrap();
        git_init(&child_src);

        let repos_dir = parent.join("repos");
        std::fs::create_dir_all(&repos_dir).unwrap();
        Command::new("git")
            .args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                child_src.to_str().unwrap(),
                "repos/temporal",
            ])
            .current_dir(&parent)
            .output()
            .unwrap();

        let submodule = repos_dir.join("temporal");
        assert!(
            submodule.join(".git").is_file(),
            "Submodule should have .git file"
        );

        let paths = vec![repos_dir.clone()];
        let projects = available_projects_from_paths(&paths);

        assert_eq!(
            projects.get("temporal"),
            Some(&submodule),
            "Submodules should appear as projects (unlike worktrees)"
        );
    }

    #[test]
    fn test_explicit_project_included() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("repos");
        let explicit = temp.path().join("3p").join("ai");
        std::fs::create_dir_all(dir.join("temporal")).unwrap();
        std::fs::create_dir_all(temp.path().join("3p").join("other")).unwrap();
        std::fs::create_dir_all(&explicit).unwrap();

        let projects =
            available_projects_from(std::slice::from_ref(&dir), std::slice::from_ref(&explicit));

        assert_eq!(projects.get("temporal"), Some(&dir.join("temporal")));
        assert_eq!(projects.get("ai"), Some(&explicit));
        assert!(!projects.contains_key("other"));
    }

    #[test]
    fn test_explicit_project_clash_gets_prefixed_name() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("repos");
        let explicit = temp.path().join("3p").join("ai");
        std::fs::create_dir_all(dir.join("ai")).unwrap();
        std::fs::create_dir_all(&explicit).unwrap();

        let projects =
            available_projects_from(std::slice::from_ref(&dir), std::slice::from_ref(&explicit));

        assert_eq!(projects.get("ai"), Some(&dir.join("ai")));
        assert_eq!(projects.get("3p-ai"), Some(&explicit));
    }

    #[test]
    fn test_expand_tilde() {
        let expanded = expand_tilde("~/foo/bar");
        assert!(
            !expanded.to_string_lossy().contains('~'),
            "tilde should be expanded: {:?}",
            expanded
        );
        assert!(expanded.to_string_lossy().ends_with("/foo/bar"));

        assert_eq!(
            expand_tilde("/absolute/path"),
            PathBuf::from("/absolute/path")
        );
        assert_eq!(
            expand_tilde("relative/path"),
            PathBuf::from("relative/path")
        );
    }

    #[test]
    fn test_config_file_parse() {
        let toml_str = r#"
search_paths = [
    "~/src/repos",
    { path = "~/src", exclude = ["node_modules", "venv"] },
]
projects = ["~/tmp/3p/ai"]
worktree_dir = "~/worktrees"
"#;
        let config: ConfigFile = toml::from_str(toml_str).unwrap();
        assert_eq!(config.projects, vec!["~/tmp/3p/ai"]);
        assert_eq!(config.search_paths.len(), 2);
        assert_eq!(config.search_paths[0].path(), "~/src/repos");
        assert!(config.search_paths[0].exclude().is_empty());
        assert_eq!(config.search_paths[1].path(), "~/src");
        assert_eq!(config.search_paths[1].exclude(), &["node_modules", "venv"]);
        assert_eq!(config.worktree_dir.as_deref(), Some("~/worktrees"));
    }

    #[test]
    fn test_config_file_empty() {
        let config: ConfigFile = toml::from_str("").unwrap();
        assert!(config.search_paths.is_empty());
        assert!(config.worktree_dir.is_none());
        assert!(config.editor.is_none());
    }

    #[test]
    fn test_config_file_editors() {
        let toml_str = r#"
editor = "cursor"
editors = [
    { glob = "mathematics", editor = "emacs" },
    { glob = "*-docs", editor = "code" },
]
"#;
        let config: ConfigFile = toml::from_str(toml_str).unwrap();
        assert_eq!(config.editors.len(), 2);
        assert_eq!(config.editors[0].glob, "mathematics");
        assert_eq!(config.editors[0].editor, "emacs");
        assert_eq!(config.editors[1].glob, "*-docs");

        let overrides: Vec<EditorOverride> = config
            .editors
            .iter()
            .filter_map(|e| {
                Some(EditorOverride {
                    pattern: Pattern::new(&e.glob).ok()?,
                    editor: Editor::from_name(&e.editor)?,
                })
            })
            .collect();
        let matched = |name: &str| {
            overrides
                .iter()
                .find(|o| o.pattern.matches(name))
                .map(|o| o.editor.clone())
        };
        assert_eq!(matched("mathematics"), Some(Editor::Emacs));
        assert_eq!(matched("wormhole-docs"), Some(Editor::VSCode));
        assert_eq!(matched("wormhole"), None);
    }

    #[test]
    fn test_config_file_project_layout() {
        let toml_str = r#"
[project_layout]
"*" = [
    { split = "right", command = "claude" },
    { split = "below", size = "30%", focus = false },
]
"wormhole:*" = [{ command = "htop" }]
"#;
        let config: ConfigFile = toml::from_str(toml_str).unwrap();
        assert_eq!(config.project_layout.len(), 2);
        assert_eq!(
            config.project_layout["*"],
            vec![
                Pane {
                    split: Split::Right,
                    command: Some("claude".into()),
                    size: None,
                    focus: true,
                },
                Pane {
                    split: Split::Below,
                    command: None,
                    size: Some("30%".into()),
                    focus: false,
                },
            ]
        );
        assert_eq!(
            config.project_layout["wormhole:*"],
            vec![Pane {
                split: Split::Right,
                command: Some("htop".into()),
                size: None,
                focus: true,
            }]
        );
    }

    #[test]
    fn test_config_file_project_layout_absent() {
        let config: ConfigFile = toml::from_str("").unwrap();
        assert!(config.project_layout.is_empty());
    }

    #[test]
    fn test_config_file_project_layout_unknown_split_is_an_error() {
        let toml_str = r#"
[project_layout]
"*" = [{ split = "sideways" }]
"#;
        assert!(toml::from_str::<ConfigFile>(toml_str).is_err());
    }

    #[test]
    fn test_project_layout_is_the_union_of_matching_entries() {
        let pane = |command: &str| Pane {
            split: Split::Right,
            command: Some(command.into()),
            size: None,
            focus: true,
        };
        let table = std::collections::BTreeMap::from([
            ("*".to_string(), vec![pane("claude")]),
            ("wormhole:*".to_string(), vec![pane("htop")]),
            ("wormhole".to_string(), vec![pane("repo-level only")]),
        ]);
        assert_eq!(
            layout_for(table.clone(), "wormhole:feature"),
            vec![pane("claude"), pane("htop")]
        );
        assert_eq!(
            layout_for(table.clone(), "wormhole"),
            vec![pane("claude"), pane("repo-level only")]
        );
        assert_eq!(layout_for(table, "other:feature"), vec![pane("claude")]);
        assert!(layout_for(std::collections::BTreeMap::new(), "wormhole").is_empty());
    }

    #[test]
    fn test_pane_size_validation() {
        let pane = |size: &str| Pane {
            split: Split::Right,
            command: None,
            size: Some(size.to_string()),
            focus: true,
        };
        assert!(pane("80").size_is_valid());
        assert!(pane("50%").size_is_valid());
        assert!(!pane("").size_is_valid());
        assert!(!pane("%").size_is_valid());
        assert!(!pane("half").size_is_valid());
        assert!(!pane("50%%").size_is_valid());
        assert!(!pane("-5").size_is_valid());
    }

    #[test]
    fn test_config_file_editor() {
        let config: ConfigFile = toml::from_str(r#"editor = "code""#).unwrap();
        assert_eq!(config.editor.as_deref(), Some("code"));
        assert_eq!(
            config.editor.and_then(|n| Editor::from_name(&n)),
            Some(Editor::VSCode)
        );
    }
}
