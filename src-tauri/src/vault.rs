use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
mod directory;
pub(crate) use directory::{Directory, DirectoryApproval};

#[derive(Debug, Serialize)]
pub struct Error {
    pub kind: &'static str,
    pub message: String,
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self {
            kind: "io",
            message: error.to_string(),
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

fn invalid(message: &str) -> Error {
    Error {
        kind: "path",
        message: message.into(),
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub path: String,
    pub text: String,
    pub revision: String,
    pub crlf: bool,
    pub bom: bool,
    pub draft: Option<Draft>,
    pub missing: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_storage: Option<RecoveryStorage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryStorage {
    pub bytes: u64,
    pub revisions: u64,
    pub limit_bytes: u64,
    pub limit_revisions: u64,
    pub can_discard: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Draft {
    pub path: String,
    pub text: String,
    pub revision: String,
    pub crlf: bool,
    pub bom: bool,
    // Computed when reading the stored bytes and omitted when writing the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

struct DraftFile {
    file: PathBuf,
    note: String,
    draft: Option<Draft>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub directory: bool,
    pub children: Vec<Entry>,
}

#[derive(Debug, Serialize)]
pub struct Vault {
    pub root: String,
    pub tree: Vec<Entry>,
    pub drafts: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedNote {
    pub id: String,
    pub path: String,
    pub revision: String,
    pub removed_at: u64,
}

#[derive(Debug, Serialize)]
pub struct ReferenceChange {
    pub path: String,
    pub before: String,
    pub after: String,
    #[serde(skip)]
    base: Note,
}

#[derive(Debug, Serialize)]
pub struct MovePlan {
    pub source: String,
    pub destination: String,
    pub changes: Vec<ReferenceChange>,
    pub ambiguous: Vec<crate::links::Backlink>,
    #[serde(skip)]
    root: String,
    #[serde(skip)]
    source_note: Note,
    #[serde(skip)]
    inventory: Vec<(String, String)>,
}

#[derive(Debug, Serialize)]
pub struct MoveOutcome {
    pub note: Note,
    pub updated: usize,
    pub remaining: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct Workspace {
    pub(crate) data: PathBuf,
    root: Option<SavedRoot>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedRoot {
    path: PathBuf,
    identity: DirectoryApproval,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DirectoryId {
    volume: u64,
    file: u64,
    // Filesystems may recycle an inode after deletion.
    created: Option<std::time::SystemTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
}

impl SavedRoot {
    fn open(&self) -> Result<Directory> {
        let changed = || invalid("The selected vault root changed. Choose the notes folder again.");
        let directory = Directory::open(&self.path).map_err(|_| changed())?;
        if !self.identity.matches(&directory)? {
            return Err(changed());
        }
        Ok(directory)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RecentRoot {
    Approved(SavedRoot),
    Legacy(PathBuf),
}

impl RecentRoot {
    fn path(&self) -> &Path {
        match self {
            Self::Approved(saved) => &saved.path,
            Self::Legacy(path) => path,
        }
    }
}

impl Workspace {
    pub(crate) fn note_tree(
        &self,
        check: &mut dyn FnMut() -> bool,
    ) -> Result<(String, Vec<Entry>)> {
        let root = self.selected()?;
        Ok((
            root.path.to_string_lossy().into_owned(),
            tree_cancellable(&root.open()?, Path::new(""), check)?,
        ))
    }

    pub(crate) fn selected_root(&self) -> Result<String> {
        Ok(self.checked_root()?.to_string_lossy().into_owned())
    }

    pub(crate) fn fingerprint(&self, relative: &str) -> Result<(u64, std::time::SystemTime)> {
        self.resolve(relative)?;
        let metadata = self
            .selected()?
            .open()?
            .read_file(Path::new(relative))?
            .metadata()?;
        Ok((metadata.len(), metadata.modified()?))
    }

    pub fn new(data: PathBuf) -> Self {
        Self { data, root: None }
    }

    // Only the native folder picker calls this. The renderer can reopen recorded roots.
    pub fn select_vault(&mut self, root: &Path) -> Result<Vault> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(invalid("Choose a directory."));
        }
        let data = std::path::absolute(&self.data)?;
        if data.starts_with(&root) || root.starts_with(&data) {
            return Err(invalid(
                "The vault and Tezcatl application data must be separate directories.",
            ));
        }
        fs::create_dir_all(&self.data)?;
        let directory = Directory::open(&root)?;
        let saved = SavedRoot {
            path: root,
            identity: directory.approve()?,
        };
        self.activate(saved, self.recent_roots()?)
    }

    fn activate(&mut self, saved: SavedRoot, mut recent: Vec<RecentRoot>) -> Result<Vault> {
        let directory = self.validate_saved(&saved)?;
        let tree = tree_cancellable(&directory, Path::new(""), &mut || true)?;
        let drafts = self.draft_list(&saved.path)?;
        saved.open()?;
        let root = saved.path.to_string_lossy().into_owned();
        recent.retain(|record| record.path() != saved.path);
        recent.insert(0, RecentRoot::Approved(saved.clone()));
        recent.truncate(10);
        write_staged(
            &self.data.join("recent.json"),
            &serde_json::to_vec(&recent).map_err(|e| invalid(&e.to_string()))?,
        )?;
        self.root = Some(saved);
        Ok(Vault { root, tree, drafts })
    }

    pub fn recent_vaults(&self) -> Result<Vec<String>> {
        Ok(self
            .recent_roots()?
            .iter()
            .map(|r| r.path().to_string_lossy().into_owned())
            .collect())
    }

    fn recent_roots(&self) -> Result<Vec<RecentRoot>> {
        match fs::read(self.data.join("recent.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| invalid(&format!("Cannot read recent vaults: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn reopen_vault(&mut self, index: usize) -> Result<Vault> {
        let recent = self.recent_roots()?;
        let saved = self.saved_root(&recent, index)?;
        self.activate(saved, recent)
    }

    fn saved_root(&self, recent: &[RecentRoot], index: usize) -> Result<SavedRoot> {
        match recent.get(index) {
            Some(RecentRoot::Approved(saved)) => Ok(self
                .root
                .as_ref()
                .filter(|selected| {
                    selected.path == saved.path && selected.identity == saved.identity
                })
                .unwrap_or(saved)
                .clone()),
            Some(RecentRoot::Legacy(path)) => Self::adopt_legacy(path),
            None => Err(invalid(
                "No saved notes folder at this position. Open one in Tezcatl first.",
            )),
        }
    }

    // Tezcatl recorded bare folder paths before it pinned each folder's identity. Such a record
    // was written by Tezcatl itself after the owner picked the folder, so the folder still at that
    // exact path (not reached through a link) is approved once; activating it records the identity.
    fn adopt_legacy(path: &Path) -> Result<SavedRoot> {
        let again = || invalid("Choose the notes folder again to confirm its identity.");
        let metadata = fs::symlink_metadata(path).map_err(|_| again())?;
        if !metadata.is_dir()
            || linked(&metadata)
            || path.canonicalize().ok().as_deref() != Some(path)
        {
            return Err(again());
        }
        let directory = Directory::open(path).map_err(|_| again())?;
        Ok(SavedRoot {
            path: path.to_path_buf(),
            identity: directory.approve()?,
        })
    }

    fn validate_saved(&self, saved: &SavedRoot) -> Result<Directory> {
        let directory = saved.open()?;
        let data = self.data.canonicalize()?;
        if data.starts_with(&saved.path) || saved.path.starts_with(&data) {
            return Err(invalid(
                "The vault and Tezcatl application data must be separate directories.",
            ));
        }
        Ok(directory)
    }

    pub(crate) fn last_notes_directory(&self) -> Result<(PathBuf, Directory)> {
        let recent = self.recent_roots()?;
        let saved = self.saved_root(&recent, 0)?;
        Ok((saved.path.clone(), self.validate_saved(&saved)?))
    }

    pub fn refresh(&self) -> Result<Vault> {
        let (root, tree) = self.note_tree(&mut || true)?;
        Ok(Vault {
            drafts: self.draft_list(Path::new(&root))?,
            root,
            tree,
        })
    }

    pub fn create_folder(&self, relative: &str) -> Result<()> {
        self.resolve_file(relative)?;
        let (parent, name) = Self::file_parent(self.selected()?.open()?, Path::new(relative))?;
        parent.create_child(name).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                collision()
            } else {
                e.into()
            }
        })?;
        Ok(())
    }

    pub fn create_note(&self, relative: &str) -> Result<Note> {
        self.create_note_with_text(relative, "", false, false)
    }

    pub fn create_note_with_text(
        &self,
        relative: &str,
        text: &str,
        crlf: bool,
        bom: bool,
    ) -> Result<Note> {
        let (parent, name) = self.note_parent(relative)?;
        if self.draft(relative)?.is_some() {
            return Err(invalid(
                "A recovery draft already exists at this path. Review it before creating a note.",
            ));
        }
        parent
            .stage(&encode(text, crlf, bom), false)?
            .publish(name)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    collision()
                } else {
                    e.into()
                }
            })?;
        self.open_note(relative)
    }

    pub fn move_note(&self, relative: &str, destination: &str, revision: &str) -> Result<Note> {
        let source = self.resolve(relative)?;
        let target = self.resolve(destination)?;
        ensure_absent(&target)?;
        if self.draft(destination)?.is_some() {
            return Err(invalid(
                "The destination has a recovery draft. Review it first.",
            ));
        }
        self.require_saved(relative, revision)?;
        self.move_without_overwrite(&source, &self.resolve(destination)?)?;
        self.open_note(destination)
    }

    pub fn preview_move(
        &self,
        source: &str,
        destination: &str,
        revision: &str,
    ) -> Result<MovePlan> {
        ensure_absent(&self.resolve(destination)?)?;
        if self.draft(destination)?.is_some() {
            return Err(invalid(
                "The destination has a recovery draft. Review it first.",
            ));
        }
        self.require_saved(source, revision)?;
        let notes = self.notes_for_move()?;
        let parsed = notes
            .iter()
            .map(|note| crate::links::parse(&note.text))
            .collect::<Vec<_>>();
        let resolver = crate::links::Resolver::new(
            notes
                .iter()
                .zip(&parsed)
                .map(|(note, parsed)| (note.path.as_str(), parsed))
                .collect(),
        );
        let mut changes = Vec::new();
        let mut ambiguous = Vec::new();
        for note in &notes {
            let (after, skipped) =
                resolver.moved_references(&note.path, &note.text, source, destination);
            ambiguous.extend(skipped);
            if after != note.text {
                self.require_saved(&note.path, &note.revision)?;
                changes.push(ReferenceChange {
                    path: note.path.clone(),
                    before: note.text.clone(),
                    after,
                    base: note.clone(),
                });
            }
        }
        let inventory = notes
            .iter()
            .map(|note| (note.path.clone(), note.revision.clone()))
            .collect();
        Ok(MovePlan {
            source: source.into(),
            destination: destination.into(),
            changes,
            ambiguous,
            root: self.selected_root()?,
            source_note: self.open_note(source)?,
            inventory,
        })
    }

    pub(crate) fn notes_for_move(&self) -> Result<Vec<Note>> {
        fn collect(entries: Vec<Entry>, paths: &mut Vec<String>) {
            for entry in entries {
                if entry.directory {
                    collect(entry.children, paths)
                } else {
                    paths.push(entry.path)
                }
            }
        }
        let mut paths = Vec::new();
        collect(self.refresh()?.tree, &mut paths);
        paths
            .iter()
            .map(|path| self.open_note_for_scan(path))
            .collect()
    }

    pub fn apply_move(&mut self, plan: &MovePlan) -> Result<MoveOutcome> {
        if self.selected_root()? != plan.root {
            return Err(invalid(
                "The selected vault changed. Preview the move again.",
            ));
        }
        let fresh =
            self.preview_move(&plan.source, &plan.destination, &plan.source_note.revision)?;
        if fresh.inventory != plan.inventory {
            return Err(Error { kind: "conflict", message: "The vault changed since this review. No files were changed. Preview the move again.".into() });
        }
        let path_for = |change: &ReferenceChange| {
            if change.path == plan.source {
                plan.destination.clone()
            } else {
                change.path.clone()
            }
        };
        let mut staged = Vec::new();
        let prepared = (|| {
            for change in &plan.changes {
                let path = path_for(change);
                self.put_draft(&path, &change.after, &change.base)?;
                staged.push(path);
            }
            // Draft staging does not change Markdown. Recheck the graph immediately before moving.
            let inventory: Vec<_> = self
                .notes_for_move()?
                .into_iter()
                .map(|note| (note.path, note.revision))
                .collect();
            if inventory != plan.inventory {
                return Err(Error {
                    kind: "conflict",
                    message: "The vault changed while preparing the move. Preview it again.".into(),
                });
            }
            let source = self.resolve(&plan.source)?;
            let target = self.resolve(&plan.destination)?;
            ensure_absent(&target)?;
            self.move_without_overwrite(&source, &target)
        })();
        if let Err(mut error) = prepared {
            for path in &staged {
                if let Err(cleanup) = self.remove_draft(path) {
                    error.message.push_str(&format!(
                        " Recovery draft retained for {path}: {}",
                        cleanup.message
                    ));
                }
            }
            return Err(error);
        }
        let mut note = plan.source_note.clone();
        note.path = plan.destination.clone();
        let mut failure = None;
        match self.open_note(&plan.destination) {
            Ok(moved) => note = moved,
            Err(error) => failure = Some(error.message),
        }
        let mut updated = 0;
        for change in &plan.changes {
            if failure.is_some() {
                break;
            }
            let path = path_for(change);
            match self.save_note(&path, &change.after, &change.base.revision) {
                Ok(saved) => {
                    if path == plan.destination {
                        note = saved;
                    }
                    updated += 1;
                }
                Err(error) => {
                    failure = Some(format!("{path}: {}", error.message));
                }
            }
        }
        let remaining = plan.changes[updated..].iter().map(path_for).collect();
        // A failed self-reference edit may have a recovery draft on the moved note.
        if failure.is_some() {
            if let Ok(moved) = self.open_note(&plan.destination) {
                note = moved;
            }
        }
        Ok(MoveOutcome {
            note,
            updated,
            remaining,
            error: failure,
        })
    }

    fn require_saved(&self, relative: &str, revision: &str) -> Result<()> {
        let note = self.open_note(relative)?;
        if note.missing || note.revision != revision {
            return Err(Error { kind: "conflict", message: "The note changed or was deleted on disk. Review the conflict before moving or removing it.".into() });
        }
        if note.draft.is_some() {
            return Err(invalid(
                "Save or resolve the recovery draft before moving or removing this note.",
            ));
        }
        Ok(())
    }

    pub fn remove_note(&self, relative: &str, revision: &str) -> Result<RemovedNote> {
        self.require_saved(relative, revision)?;
        let root = self.selected()?.open()?;
        let trash = Self::trash_directory(&root, true)?.unwrap();
        let (parent, name) = Self::file_parent(root, relative_path(relative)?)?;
        let folder = trash.unique_child("bg-")?;
        let record = RemovedNote {
            id: folder
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            path: relative.into(),
            revision: revision.into(),
            removed_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        };
        // Retain the manifest before moving: an interruption must not delete the note.
        folder
            .stage(
                &serde_json::to_vec(&record).map_err(|e| invalid(&e.to_string()))?,
                false,
            )?
            .publish(OsStr::new("record.json"))?;
        self.require_saved(relative, revision)?;
        if directory::revision(parent.read_child(name)?)? != revision {
            return Err(Error {
                kind: "conflict",
                message: "The note changed on disk. Review it again before removing it.".into(),
            });
        }
        parent.rename_new(name, &folder, OsStr::new("note.md"))?;
        Ok(record)
    }

    pub fn removed_notes(&self) -> Result<Vec<RemovedNote>> {
        let Some(trash) = Self::trash_directory(&self.selected()?.open()?, false)? else {
            return Ok(Vec::new());
        };
        let mut records = Vec::new();
        trash.visit_entries(|name, directory| {
            let id = name.to_string_lossy();
            if !directory || !id.starts_with("bg-") {
                return Ok(());
            }
            let folder = Self::trash_item(&trash, &id)?;
            match folder.read_child(OsStr::new("note.md")) {
                Ok(_) => records.push(Self::removed_record(&folder, &id)?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
            Ok(())
        })?;
        records.sort_by(|a, b| b.removed_at.cmp(&a.removed_at).then(a.id.cmp(&b.id)));
        Ok(records)
    }

    pub fn restore_removed(&self, id: &str, destination: &str) -> Result<Note> {
        let root = self.selected()?.open()?;
        let trash = Self::trash_directory(&root, false)?
            .ok_or_else(|| invalid("No removed notes exist in this vault."))?;
        let folder = Self::trash_item(&trash, id)?;
        let record = Self::removed_record(&folder, id)?;
        let target = self.resolve(destination)?;
        ensure_absent(&target)?;
        if self.draft(destination)?.is_some() {
            return Err(invalid(
                "The destination has a recovery draft. Review it first.",
            ));
        }
        let (parent, name) = Self::file_parent(root, relative_path(destination)?)?;
        let source = OsStr::new("note.md");
        if directory::revision(folder.read_child(source)?)? != record.revision {
            return Err(Error {
                kind: "conflict",
                message:
                    "The removed note changed in trash. Its bytes are retained for manual recovery."
                        .into(),
            });
        }
        folder.rename_new(source, &parent, name)?;
        // Optional cleanup cannot turn a successfully restored note into a failed restore.
        let _ = folder.remove_file(OsStr::new("record.json"));
        let _ = trash.remove_child_directory(&folder);
        self.open_note(destination)
    }

    fn trash_directory(root: &Directory, create: bool) -> Result<Option<Directory>> {
        let name = OsStr::new(".tezcatl-trash");
        match root.child(name) {
            Ok(directory) => Ok(Some(directory)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if create {
                    Ok(Some(root.ensure_child(name)?))
                } else {
                    Ok(None)
                }
            }
            Err(_) => Err(invalid("Vault trash must be a real directory inside the selected vault, without junctions or symbolic links.")),
        }
    }

    fn trash_item(trash: &Directory, id: &str) -> Result<Directory> {
        if !id.starts_with("bg-") || !valid_component(id) || id.contains(['/', '\\']) {
            return Err(invalid("Invalid removed-note identity."));
        }
        Ok(trash.child(OsStr::new(id))?)
    }

    fn removed_record(folder: &Directory, id: &str) -> Result<RemovedNote> {
        let record: RemovedNote =
            serde_json::from_reader(folder.read_child(OsStr::new("record.json"))?)
                .map_err(|e| invalid(&format!("Cannot read removed-note record: {e}")))?;
        if record.id != id {
            return Err(invalid(
                "Removed-note identity does not match its directory.",
            ));
        }
        if !markdown(relative_path(&record.path)?) {
            return Err(invalid("Choose a vault-relative Markdown path."));
        }
        Ok(record)
    }

    fn resolve(&self, relative: &str) -> Result<PathBuf> {
        if !markdown(Path::new(relative)) {
            return Err(invalid("Choose a vault-relative Markdown path."));
        }
        self.resolve_file(relative)
    }

    pub(crate) fn resolve_file(&self, relative: &str) -> Result<PathBuf> {
        Self::resolve_from(self.checked_root()?, relative)
    }

    fn resolve_from(root: &Path, relative: &str) -> Result<PathBuf> {
        let relative = relative_path(relative)?;
        let mut path = root.to_owned();
        for component in relative.components() {
            path.push(component.as_os_str());
            match fs::symlink_metadata(&path) {
                Ok(metadata) if linked(&metadata) => {
                    return Err(invalid(
                        "Junctions and symbolic links are excluded from vault access.",
                    ))
                }
                Ok(_) => {
                    if !path.canonicalize()?.starts_with(root) {
                        return Err(invalid("Path escapes the selected vault."));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(path)
    }

    fn note_parent<'a>(&self, relative: &'a str) -> Result<(Directory, &'a OsStr)> {
        self.resolve(relative)?;
        Self::file_parent(self.selected()?.open()?, Path::new(relative))
    }

    fn file_parent(root: Directory, relative: &Path) -> Result<(Directory, &OsStr)> {
        Ok((
            root.descend(relative.parent().unwrap())?,
            relative.file_name().unwrap(),
        ))
    }

    pub fn read_image(&self, note: &str, reference: &str) -> Result<String> {
        use base64::Engine;
        self.resolve(note)?;
        if reference.len() > 4096 || reference.is_empty() {
            return Err(invalid("Image path is empty or too long."));
        }
        let reference = percent_encoding::percent_decode_str(reference)
            .decode_utf8()
            .map_err(|_| invalid("Image path is not UTF-8."))?;
        if reference.starts_with("//") || reference.starts_with('\\') || reference.contains(':') {
            return Err(invalid(
                "Only images inside the selected vault are supported.",
            ));
        }
        let mut parts: Vec<&str> = note.split(['/', '\\']).collect();
        parts.pop();
        if reference.starts_with('/') {
            parts.clear();
        }
        for part in reference.split(['/', '\\']) {
            match part {
                "" | "." => (),
                ".." => {
                    if parts.pop().is_none() {
                        return Err(invalid("Image path escapes the selected vault."));
                    }
                }
                part => parts.push(part),
            }
        }
        let relative = parts.join("/");
        self.resolve_file(&relative)?;
        let mut bytes = Vec::new();
        self.selected()?
            .open()?
            .read_file(Path::new(&relative))?
            .take(8_388_609)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 8_388_608 {
            return Err(invalid("Preview images are limited to 8 MiB."));
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            "image/gif"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return Err(invalid("Preview supports PNG, JPEG, GIF and WebP images; SVG and other content are not rendered."));
        };
        Ok(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }

    fn selected(&self) -> Result<&SavedRoot> {
        self.root
            .as_ref()
            .ok_or_else(|| invalid("Open a vault first."))
    }

    fn checked_root(&self) -> Result<&PathBuf> {
        let root = self.selected()?;
        root.open()?;
        Ok(&root.path)
    }

    fn move_without_overwrite(&self, source: &Path, target: &Path) -> Result<()> {
        let saved = self.selected()?;
        let parent = |path: &Path| -> Result<Directory> {
            let relative = path
                .parent()
                .and_then(|p| p.strip_prefix(&saved.path).ok())
                .ok_or_else(|| invalid("Path escapes the selected vault."))?;
            Ok(saved.open()?.descend(relative)?)
        };
        parent(source)?.rename_new(
            source.file_name().unwrap(),
            &parent(target)?,
            target.file_name().unwrap(),
        )?;
        Ok(())
    }

    pub fn open_note(&self, relative: &str) -> Result<Note> {
        self.open_note_inner(relative, true)
    }

    pub(crate) fn open_note_for_scan(&self, relative: &str) -> Result<Note> {
        self.open_note_inner(relative, false)
    }

    fn open_note_inner(&self, relative: &str, include_recovery: bool) -> Result<Note> {
        self.resolve(relative)?;
        #[cfg(unix)]
        let recovery_storage = if include_recovery {
            self.note_parent(relative)
                .ok()
                .and_then(|(parent, _)| parent.recovery_storage().ok())
        } else {
            None
        };
        #[cfg(not(unix))]
        let recovery_storage = {
            let _ = include_recovery;
            None
        };
        let mut file = match self
            .selected()?
            .open()?
            .read_exclusive_file(Path::new(relative))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Note {
                    path: relative.into(),
                    text: String::new(),
                    revision: "missing".into(),
                    crlf: false,
                    bom: false,
                    draft: self.draft(relative)?,
                    missing: true,
                    read_only: false,
                    recovery_storage,
                })
            }
            Err(e) => return Err(e.into()),
        };
        #[cfg(windows)]
        let read_only = directory::note_encrypted(&file)?;
        #[cfg(not(windows))]
        let read_only = false;
        let mut bytes = Vec::new();
        // Read through the opened handle with a bound, so a huge or growing file cannot exhaust memory.
        (&mut file).take(NOTE_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > NOTE_LIMIT {
            return Err(invalid(
                "This note is larger than 16 MiB, so Tezcatl does not open or index it.",
            ));
        }
        let bom = bytes.starts_with(&[0xef, 0xbb, 0xbf]);
        let text = std::str::from_utf8(if bom { &bytes[3..] } else { &bytes })
            .map_err(|_| invalid("This note is not UTF-8; its bytes were left untouched."))?;
        Ok(Note {
            path: relative.into(),
            text: text.replace("\r\n", "\n"),
            revision: format!("{:x}", Sha256::digest(&bytes)),
            crlf: text.contains("\r\n"),
            bom,
            draft: self.draft(relative)?,
            missing: false,
            read_only,
            recovery_storage,
        })
    }

    pub fn discard_recovery(&self, root: &str, relative: &str) -> Result<RecoveryStorage> {
        if self.selected_root()? != root {
            return Err(invalid(
                "The selected vault changed. Review the recovery storage again.",
            ));
        }
        let (parent, _) = self.note_parent(relative)?;
        #[cfg(target_os = "linux")]
        {
            parent.discard_recovery()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = parent;
            Err(invalid(
                "Safe recovery disposal is unavailable on this platform.",
            ))
        }
    }

    fn draft_folder(&self, root: &Path) -> PathBuf {
        self.data.join("drafts").join(format!(
            "{:x}",
            Sha256::digest(root.to_string_lossy().as_bytes())
        ))
    }

    fn draft_name(root: &Path, relative: &str) -> Result<String> {
        if !markdown(Path::new(relative)) {
            return Err(invalid("Choose a vault-relative Markdown path."));
        }
        let path = Self::resolve_from(root, relative)?;
        // Use the spelling returned by the filesystem for an existing note. A deleted note
        // keeps its recorded spelling so its recovery draft remains reachable.
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path,
            Err(e) => return Err(e.into()),
        };
        Ok(note_name(
            path.strip_prefix(root)
                .map_err(|_| invalid("Path escapes vault."))?,
        ))
    }

    fn read_draft(path: &Path) -> Result<Option<Draft>> {
        match fs::read(path) {
            Ok(bytes) => {
                let mut draft: Draft = serde_json::from_slice(&bytes)
                    .map_err(|e| invalid(&format!("Cannot read recovery draft: {e}")))?;
                draft.fingerprint = Some(format!("{:x}", Sha256::digest(&bytes)));
                Ok(Some(draft))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn draft_record(&self, relative: &str) -> Result<DraftFile> {
        let root = self.checked_root()?;
        let folder = self.draft_folder(root);
        let name = Self::draft_name(root, relative)?;
        let path = folder.join(draft_key(&name));
        let mut current = Self::read_draft(&path)?;
        if let Some(draft) = &current {
            if Self::draft_name(root, &draft.path)? != name {
                return Err(invalid(
                    "Recovery draft belongs to another note. Its bytes were retained.",
                ));
            }
        }
        let legacy = folder.join(legacy_draft_key(relative));
        if let Some(draft) = Self::read_draft(&legacy)? {
            if Self::draft_name(root, &draft.path)? == name {
                if current.is_some() {
                    return Err(invalid(
                        "Two recovery drafts exist for this note. Both were retained for review.",
                    ));
                }
                let dir = Directory::open(&folder.canonicalize()?)?;
                dir.rename_new(legacy.file_name().unwrap(), &dir, path.file_name().unwrap())?;
                current = Some(draft);
            }
        }
        Ok(DraftFile {
            file: path,
            note: name,
            draft: current,
        })
    }

    fn draft(&self, relative: &str) -> Result<Option<Draft>> {
        Ok(self.draft_record(relative)?.draft)
    }

    fn draft_list(&self, root: &Path) -> Result<Vec<String>> {
        let folder = self.draft_folder(root);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                let draft: Draft = serde_json::from_slice(&fs::read(&path)?)
                    .map_err(|e| invalid(&format!("Cannot read recovery draft: {e}")))?;
                if folder.join(legacy_draft_key(&draft.path)) == path
                    || folder.join(draft_key(&Self::draft_name(root, &draft.path)?)) == path
                {
                    paths.push(draft.path);
                }
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    pub fn put_draft(&self, relative: &str, text: &str, base: &Note) -> Result<()> {
        #[cfg(windows)]
        {
            if base.read_only {
                return Err(encrypted_note());
            }
            self.resolve(relative)?;
            match self.selected()?.open()?.read_file(Path::new(relative)) {
                Ok(file) if directory::note_encrypted(&file)? => return Err(encrypted_note()),
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        let record = self.draft_record(relative)?;
        let draft = Draft {
            path: record.note,
            text: text.into(),
            revision: base.revision.clone(),
            crlf: base.crlf,
            bom: base.bom,
            fingerprint: None,
        };
        let folder = record.file.parent().unwrap();
        fs::create_dir_all(folder)?;
        write_staged(
            &record.file,
            &serde_json::to_vec(&draft).map_err(|e| invalid(&e.to_string()))?,
        )?;
        #[cfg(unix)]
        for parent in folder.canonicalize()?.ancestors().skip(1) {
            Directory::open(parent)?.sync()?;
        }
        Ok(())
    }

    pub fn discard_draft(
        &self,
        root: &str,
        relative: &str,
        revision: &str,
        draft_fingerprint: Option<&str>,
    ) -> Result<Note> {
        let changed = || {
            Error {
            kind: "conflict",
            message: "The vault, note or recovery draft changed. Refresh and review it again before discarding.".into(),
        }
        };
        if self.selected_root()? != root {
            return Err(changed());
        }
        let mut note = self.open_note(relative)?;
        if note.revision != revision
            || note
                .draft
                .as_ref()
                .and_then(|draft| draft.fingerprint.as_deref())
                != draft_fingerprint
        {
            return Err(changed());
        }
        if note.draft.is_some() {
            self.remove_draft(relative)?;
            note.draft = None;
        }
        Ok(note)
    }

    fn remove_draft(&self, relative: &str) -> Result<()> {
        let record = self.draft_record(relative)?;
        if record.draft.is_some() {
            fs::remove_file(record.file)?;
        }
        Ok(())
    }

    pub fn save_note(&mut self, relative: &str, text: &str, revision: &str) -> Result<Note> {
        let (parent, name) = self.note_parent(relative)?;
        let note = self.open_note(relative)?;
        let mut base = note.clone();
        if let Some(draft) = &note.draft {
            base.crlf = draft.crlf;
            base.bom = draft.bom;
        }
        base.revision = revision.into();
        self.put_draft(relative, text, &base)?;
        if note.missing || note.revision != revision {
            return Err(Error {
                kind: "conflict",
                message:
                    "The file changed or was deleted on disk. Your edits have not been written."
                        .into(),
            });
        }
        #[cfg(unix)]
        parent.check_recovery_space(parent.read_child(name)?.metadata()?.len())?;
        #[cfg(windows)]
        let file = match parent.read_child(name) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error {
                    kind: "conflict",
                    message: "The file was deleted on disk. Your draft is retained.".into(),
                });
            }
            Err(e) => return Err(e.into()),
        };
        #[cfg(windows)]
        if file.metadata()?.permissions().readonly() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "The note is read-only.",
            )
            .into());
        }
        #[cfg(windows)]
        if directory::note_encrypted(&file)? {
            return Err(encrypted_note());
        }
        #[cfg(windows)]
        drop(file);
        let mut staged = parent.stage(&encode(text, base.crlf, base.bom), true)?;
        staged.replace(name, revision)?;
        self.finish_save(relative, staged.revision())
    }

    pub fn restore_deleted(&mut self, relative: &str, text: &str) -> Result<Note> {
        let (parent, name) = self.note_parent(relative)?;
        let draft = self
            .draft(relative)?
            .ok_or_else(|| invalid("No recovery draft exists."))?;
        #[cfg(windows)]
        match parent.read_child(name) {
            Ok(file) if directory::note_encrypted(&file)? => return Err(encrypted_note()),
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let mut staged = parent.stage(&encode(text, draft.crlf, draft.bom), false)?;
        staged.publish(name)?;
        self.finish_save(relative, staged.revision())
    }

    fn finish_save(&self, relative: &str, revision: &str) -> Result<Note> {
        let mut saved = self.open_note(relative)?;
        if saved.missing || saved.revision != revision {
            return Err(Error {
                kind: "conflict",
                message: "The saved file changed before verification. Your draft is retained."
                    .into(),
            });
        }
        self.remove_draft(relative)?;
        saved.draft = None;
        Ok(saved)
    }
}

#[cfg(windows)]
fn encrypted_note() -> Error {
    Error {
        kind: "read_only",
        message: "This Windows-encrypted note is read-only. Tezcatl cannot preserve its encryption when saving edits or recovery drafts.".into(),
    }
}

fn relative_path(input: &str) -> Result<&Path> {
    let path = Path::new(input);
    if input
        .split(['/', '\\'])
        .any(|part| !valid_component(part) || excluded(Path::new(part)))
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid("Use a vault-relative path with valid Windows names: no reserved device names, traversal, excluded folders, trailing dots/spaces or forbidden characters."));
    }
    Ok(path)
}

fn draft_key(name: &str) -> String {
    format!("v2-{:x}.json", Sha256::digest(name.as_bytes()))
}

fn legacy_draft_key(name: &str) -> String {
    format!(
        "{:x}.json",
        Sha256::digest(name.replace('\\', "/").to_lowercase().as_bytes())
    )
}

fn encode(text: &str, crlf: bool, bom: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\n");
    let text = if crlf {
        normalized.replace('\n', "\r\n")
    } else {
        normalized
    };
    let mut bytes = if bom {
        vec![0xef, 0xbb, 0xbf]
    } else {
        Vec::new()
    };
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

fn ensure_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(collision()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn collision() -> Error {
    Error {
        kind: "collision",
        message: "A file or folder already exists at the destination. Choose a different path."
            .into(),
    }
}

fn markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn excluded(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        directory::recovery_name(name)
            || [
                ".git",
                ".tezcatl-trash",
                crate::legacy::TRASH,
                "node_modules",
                "target",
                "dist",
                "build",
                ".venv",
            ]
            .iter()
            .any(|value| name.eq_ignore_ascii_case(value))
    })
}

fn note_name(relative: &Path) -> String {
    relative
        .iter()
        .map(|s| s.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn tree_cancellable(
    directory: &Directory,
    relative: &Path,
    check: &mut dyn FnMut() -> bool,
) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    directory.visit_entries(|name, is_dir| {
        if !check() {
            return Err(Error {
                kind: "cancelled",
                message: "Note scan cancelled.".into(),
            });
        }
        let path = relative.join(name);
        if excluded(&path) || (!is_dir && !markdown(&path)) {
            return Ok(());
        }
        entries.push(Entry {
            name: name.to_string_lossy().into_owned(),
            path: note_name(&path),
            directory: is_dir,
            children: if is_dir {
                tree_cancellable(&directory.child(name)?, &path, check)?
            } else {
                Vec::new()
            },
        });
        Ok(())
    })?;
    entries.sort_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

pub(crate) fn valid_component(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !part.is_empty()
        && part != "."
        && part != ".."
        && !part.ends_with(['.', ' '])
        && !part
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*".contains(c))
        && ![
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
            "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
        ]
        .contains(&stem.as_str())
}

// Notes larger than this are refused before they are parsed, indexed or shown.
pub(crate) const NOTE_LIMIT: u64 = 16 * 1024 * 1024;
pub(crate) fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn write_staged(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("No parent directory."))?;
    let mut staged = NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|e| Error::from(e.error))?;
    #[cfg(unix)]
    Directory::open(&parent.canonicalize()?)?.sync()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_and_publication_follow_the_resolved_directory() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        let moved = fixture.path().join("moved");
        fs::create_dir_all(root.join("sub")).unwrap();
        let mut app = Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let (parent, name) = app.note_parent("sub/note.md").unwrap();
        fs::rename(root.join("sub"), &moved).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        let mut staged = parent.stage(b"synthetic note", false).unwrap();
        staged.publish(name).unwrap();
        drop(staged);
        assert_eq!(fs::read(moved.join("note.md")).unwrap(), b"synthetic note");
        assert_eq!(fs::read_dir(root.join("sub")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(moved).unwrap().count(), 1);
    }

    #[test]
    fn a_save_verifies_the_displaced_revision_and_keeps_its_draft_on_conflict() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        fs::create_dir(&root).unwrap();
        let mut app = Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let path = "note.md";
        let base = app
            .create_note_with_text(path, "Reviewed", false, false)
            .unwrap();
        app.put_draft(path, "My draft", &base).unwrap();
        let (parent, name) = app.note_parent(path).unwrap();
        let mut staged = parent.stage(b"My draft", true).unwrap();
        fs::write(root.join(path), "New saved revision").unwrap();
        assert_eq!(
            staged.replace(name, &base.revision).unwrap_err().kind,
            "conflict"
        );
        drop(staged);
        let note = app.open_note(path).unwrap();
        assert_eq!(note.text, "New saved revision");
        assert_eq!(note.draft.unwrap().text, "My draft");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn creating_a_folder_uses_the_pinned_parent() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        let (parent, name) =
            Workspace::file_parent(Directory::open(&root).unwrap(), Path::new("sub/ideas"))
                .unwrap();
        fs::rename(root.join("sub"), root.join("renamed")).unwrap();
        fs::create_dir(root.join("sub")).unwrap();

        parent.create_child(name).unwrap();
        assert!(root.join("renamed/ideas").is_dir());
        assert!(fs::read_dir(root.join("sub")).unwrap().next().is_none());
    }

    #[test]
    fn trash_manifest_reads_and_cleanup_use_the_original_handles() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let vault = Directory::open(&root).unwrap();
        let trash = Workspace::trash_directory(&vault, true).unwrap().unwrap();
        fs::rename(root.join(".tezcatl-trash"), root.join("moved-trash")).unwrap();
        let folder = trash.unique_child("bg-").unwrap();
        let id = folder
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let record = RemovedNote {
            id: id.clone(),
            path: "original.md".into(),
            revision: "fixture".into(),
            removed_at: 0,
        };
        let manifest = OsStr::new("record.json");
        let bytes = serde_json::to_vec(&record).unwrap();
        let replacement = root.join(".tezcatl-trash").join(&id);
        fs::create_dir_all(&replacement).unwrap();
        fs::write(replacement.join(manifest), b"fixture record").unwrap();

        folder
            .stage(&bytes, false)
            .unwrap()
            .publish(manifest)
            .unwrap();
        assert_eq!(
            Workspace::removed_record(&folder, &id).unwrap().path,
            "original.md"
        );
        folder.remove_file(manifest).unwrap();
        trash.remove_child_directory(&folder).unwrap();
        drop(folder);
        assert!(!root.join("moved-trash").join(&id).exists());
        assert_eq!(
            fs::read(replacement.join(manifest)).unwrap(),
            b"fixture record"
        );
    }

    #[test]
    fn a_mismatched_saved_revision_keeps_the_draft() {
        let vault = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let mut app = Workspace::new(data.path().into());
        app.select_vault(vault.path()).unwrap();
        let note = app.create_note("note.md").unwrap();
        app.put_draft("note.md", "Author's draft", &note).unwrap();

        assert_eq!(
            app.finish_save("note.md", "another revision")
                .unwrap_err()
                .kind,
            "conflict"
        );
        assert_eq!(
            app.open_note("note.md").unwrap().draft.unwrap().text,
            "Author's draft"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_in_progress_tree_read_stays_with_the_approved_root() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        let other = fixture.path().join("other");
        for (dir, note) in [(&root, "approved.md"), (&other, "unselected.md")] {
            fs::create_dir_all(dir.join("sub")).unwrap();
            fs::write(dir.join("sub").join(note), "").unwrap();
        }
        let mut app = Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let mut switched = false;
        let (_, entries) = app
            .note_tree(&mut || {
                if !switched {
                    fs::rename(&root, fixture.path().join("original")).unwrap();
                    std::os::unix::fs::symlink(&other, &root).unwrap();
                    switched = true;
                }
                true
            })
            .unwrap();
        assert_eq!(entries[0].children[0].path, "sub/approved.md");
        assert!(app.reopen_vault(0).is_err());
    }

    #[test]
    fn the_move_commit_refuses_an_inode_that_appeared_at_the_destination() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("notes");
        fs::create_dir(&root).unwrap();
        let mut app = Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let source = app.resolve("source.md").unwrap();
        let target = app.resolve("target.md").unwrap();
        fs::write(&source, "reviewed").unwrap();
        ensure_absent(&target).unwrap();
        fs::write(&target, "other editor").unwrap();
        assert!(app.move_without_overwrite(&source, &target).is_err());
        assert_eq!(fs::read(source).unwrap(), b"reviewed");
        assert_eq!(fs::read(target).unwrap(), b"other editor");
    }

    #[test]
    fn search_scan_opens_skip_recovery_dir_budget_walks() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("vault");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "# Note\n\nBody\n").unwrap();
        let mut app = Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let note = app.open_note("note.md").unwrap();
        let saved = app
            .save_note("note.md", "# Note\n\nEdited\n", &note.revision)
            .unwrap();
        let full = app.open_note("note.md").unwrap();
        if cfg!(unix) {
            assert_eq!(saved.recovery_storage.as_ref().unwrap().revisions, 1);
            assert_eq!(full.recovery_storage.as_ref().unwrap().revisions, 1);
        }
        let scanned = app.open_note_for_scan("note.md").unwrap();
        assert!(scanned.recovery_storage.is_none());
        let index = crate::search::NoteSearch::scan(&app).unwrap();
        assert_eq!(index.query("Edited", "", "").len(), 1);
    }
}
