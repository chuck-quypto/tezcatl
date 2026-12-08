use std::fs;
use tezcatl_lib::{search::NoteSearch, vault::Workspace};

#[test]
fn find_real_notes_by_exact_title_title_terms_and_body_context() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(vault.path().join("Moon.md"), "A quiet evening.").unwrap();
    fs::write(vault.path().join("Moon landing.MD"), "Space notes.").unwrap();
    fs::write(
        vault.path().join("Journal.md"),
        "Before dawn, the moon rose over 日本語 hills.",
    )
    .unwrap();
    fs::write(vault.path().join("image.txt"), "moon").unwrap();
    let mut workspace = Workspace::new(data.path().to_owned());
    workspace.select_vault(vault.path()).unwrap();
    let search = NoteSearch::scan(&workspace).unwrap();
    let results = search.query("moon", "", "");
    assert_eq!(
        results.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["Moon.md", "Moon landing.MD", "Journal.md"]
    );
    assert!(results[2].context.contains("moon rose"));
    let note = workspace.open_note(&results[2].path).unwrap();
    assert!(note.text.contains("日本語"));
}

#[test]
fn find_words_across_title_and_body_with_context_around_late_unicode_matches() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(vault.path().join("Moon.md"), "A research notebook.").unwrap();
    fs::write(
        vault.path().join("Journal.md"),
        format!("{} moon research near 日本語 craters", "日".repeat(600)),
    )
    .unwrap();
    let mut workspace = Workspace::new(data.path().to_owned());
    workspace.select_vault(vault.path()).unwrap();
    let results = NoteSearch::scan(&workspace)
        .unwrap()
        .query("moon research", "", "");
    assert_eq!(
        results.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["Moon.md", "Journal.md"]
    );
    assert!(results[1].context.contains("moon research near 日本語"));
    assert!(results[1].context.chars().count() <= 240);
}

#[test]
fn search_snippets_keep_the_original_match_when_lowercasing_expands_text() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let text = format!("{}Needle\n\t{}", "İ".repeat(300), "🌙".repeat(300));
    fs::write(vault.path().join("Journal.md"), text).unwrap();
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let search = NoteSearch::scan(&workspace).unwrap();
    let hits = search.query("NEEDLE", "", "");
    let [hit] = hits.as_slice() else {
        panic!("expected the journal match")
    };
    assert_eq!(hit.path, "Journal.md");
    assert!(hit.context.starts_with('…'));
    assert!(hit.context.contains("İNeedle 🌙"));
    assert!(hit.context.chars().count() <= 240);
}

#[test]
fn metadata_keeps_valid_tags_and_the_alternate_date_when_created_is_invalid() {
    let metadata = tezcatl_lib::search::metadata(concat!(
        "\u{feff}---\n",
        "tags: [' #lunar ', lunar, '##', sky]\n",
        "created: '2025-02-29'\n",
        "creation_date: '2024-02-29'\n",
        "...\ntags: body\n"
    ));
    assert_eq!(metadata.tags, ["lunar", "sky"]);
    assert_eq!(metadata.created.as_deref(), Some("2024-02-29"));
    let [diagnostic] = metadata.diagnostics.as_slice() else {
        panic!("expected one date diagnostic")
    };
    assert!(diagnostic.contains("created"), "{diagnostic}");
}

#[test]
fn a_scan_can_pause_or_cancel_while_real_note_edits_and_the_previous_results_survive() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Original").unwrap();
    let mut workspace = Workspace::new(data.path().to_owned());
    workspace.select_vault(vault.path()).unwrap();
    let search = NoteSearch::scan(&workspace).unwrap();
    assert_eq!(
        search
            .refresh(&workspace, &[], |_, _| false)
            .err()
            .unwrap()
            .kind,
        "cancelled"
    );
    assert_eq!(search.query("original", "", "").len(), 1);
    let worker_workspace = workspace.clone();
    let (started, ready) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let scan = std::thread::spawn(move || {
        search
            .refresh(&worker_workspace, &["note.md".into()], |count, _| {
                if count == 0 {
                    started.send(()).unwrap();
                    resume.recv().unwrap();
                }
                true
            })
            .unwrap()
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let note = workspace.open_note("note.md").unwrap();
    workspace
        .save_note(&note.path, "Edited during scan", &note.revision)
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(scan.join().unwrap().query("edited", "", "").len(), 1);
    assert_eq!(
        workspace.open_note("note.md").unwrap().text,
        "Edited during scan"
    );
}

#[test]
fn search_tracks_editor_buffers_saves_and_external_changes_in_the_same_vault() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(vault.path().join("note.md"), "Old wording").unwrap();
    let mut workspace = Workspace::new(data.path().to_owned());
    workspace.select_vault(vault.path()).unwrap();
    let search = NoteSearch::scan(&workspace).unwrap();
    assert_eq!(
        search
            .query_buffer("unsaved", "", "", Some(("note.md", "Unsaved wording")))
            .len(),
        1
    );
    assert!(search
        .query_buffer("old", "", "", Some(("note.md", "Unsaved wording")))
        .is_empty());
    let note = workspace.open_note("note.md").unwrap();
    workspace
        .save_note(&note.path, "Saved wording", &note.revision)
        .unwrap();
    let search = search.refresh(&workspace, &[], |_, _| true).unwrap();
    assert_eq!(search.query("saved", "", "").len(), 1);
    fs::write(vault.path().join("note.md"), "External wording").unwrap();
    let search = search
        .refresh(&workspace, &["note.md".into()], |_, _| true)
        .unwrap();
    assert_eq!(search.query("external", "", "").len(), 1);
    assert!(search.query("saved", "", "").is_empty());
    fs::remove_file(vault.path().join("note.md")).unwrap();
    let search = search.refresh(&workspace, &[], |_, _| true).unwrap();
    assert!(search.query("external", "", "").is_empty());
}

#[test]
fn filter_yaml_tags_and_inspect_creation_dates_without_rewriting_bad_metadata() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(vault.path().join("Ideas")).unwrap();
    fs::write(vault.path().join("Ideas/Lunar.md"), "---\ntags: [science, 日本語]\ncreated: 2026-10-05T13:10:00Z\nunknown: {keep: this}\n---\nMoon research").unwrap();
    fs::write(
        vault.path().join("Scalar.md"),
        "---\ntags: science\ncreation_date: 2026-10-04\n---\nMoon report",
    )
    .unwrap();
    let bad = "---\ntags: [broken\n---\nMoon remains editable.";
    fs::write(vault.path().join("Broken.md"), bad).unwrap();
    let mut workspace = Workspace::new(data.path().to_owned());
    workspace.select_vault(vault.path()).unwrap();
    let search = NoteSearch::scan(&workspace).unwrap();
    let filtered = search.query("moon", "Ideas", "science");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].metadata.tags, ["science", "日本語"]);
    assert_eq!(
        filtered[0].metadata.created.as_deref(),
        Some("2026-10-05T13:10:00Z")
    );
    assert_eq!(search.query("moon", "", "science").len(), 2);
    let results = search.query("editable", "", "");
    assert!(!results[0].metadata.diagnostics.is_empty());
    let note = workspace.open_note("Broken.md").unwrap();
    assert_eq!(note.text, bad);
    workspace
        .save_note(
            &note.path,
            &format!("{}\nEdited", note.text),
            &note.revision,
        )
        .unwrap();
    assert_eq!(workspace.open_note("Ideas/Lunar.md").unwrap().text, "---\ntags: [science, 日本語]\ncreated: 2026-10-05T13:10:00Z\nunknown: {keep: this}\n---\nMoon research");
}
