use std::fs;
use tezcatl_lib::{search::NoteSearch, vault::Workspace};

#[cfg(windows)]
#[test]
fn a_failed_reference_write_reports_the_completed_move_and_retains_all_remaining_edits_after_restart(
) {
    use std::os::windows::fs::OpenOptionsExt;
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::write(vault.path().join("Moon.md"), "Moon").unwrap();
    for path in ["A.md", "Z.md"] {
        fs::write(vault.path().join(path), "[[Moon]]\n").unwrap();
    }
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let revision = app.open_note("Moon.md").unwrap().revision;
    let plan = app.preview_move("Moon.md", "Moved.md", &revision).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(vault.path().join("A.md"))
        .unwrap();
    let outcome = app.apply_move(&plan).unwrap();
    assert_eq!(outcome.note.path, "Moved.md");
    assert!(outcome.error.is_some());
    assert_eq!(outcome.updated, 0);
    assert_eq!(outcome.remaining, ["A.md", "Z.md"]);
    assert!(!vault.path().join("Moon.md").exists());
    let mut restarted = Workspace::new(data.path().to_owned());
    restarted.reopen_vault(0).unwrap();
    for path in ["A.md", "Z.md"] {
        let note = restarted.open_note(path).unwrap();
        assert_eq!(note.text, "[[Moon]]\n");
        assert_eq!(note.draft.unwrap().text, "[[/Moved]]\n");
    }
    drop(lock);
    for path in ["A.md", "Z.md"] {
        let note = restarted.open_note(path).unwrap();
        restarted
            .save_note(path, &note.draft.unwrap().text, &note.revision)
            .unwrap();
    }
    assert!(restarted.refresh().unwrap().drafts.is_empty());
}

#[test]
fn stale_move_review_cannot_write_or_move_after_a_reference_edit_or_new_ambiguous_target() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(vault.path().join("A")).unwrap();
    fs::write(vault.path().join("Moon.md"), "Moon").unwrap();
    fs::write(vault.path().join("Source.md"), "[[Moon]]").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let revision = app.open_note("Moon.md").unwrap().revision;
    let plan = app.preview_move("Moon.md", "Moved.md", &revision).unwrap();
    fs::write(vault.path().join("Source.md"), "External edit [[Moon]]").unwrap();
    assert_eq!(app.apply_move(&plan).unwrap_err().kind, "conflict");
    assert!(vault.path().join("Moon.md").exists());
    assert!(!vault.path().join("Moved.md").exists());
    assert_eq!(
        app.open_note("Source.md").unwrap().text,
        "External edit [[Moon]]"
    );
    let plan = app.preview_move("Moon.md", "Moved.md", &revision).unwrap();
    fs::write(vault.path().join("A/Moon.md"), "A second moon").unwrap();
    assert_eq!(app.apply_move(&plan).unwrap_err().kind, "conflict");
    assert!(vault.path().join("Moon.md").exists());
    assert!(app.refresh().unwrap().drafts.is_empty());
}

#[test]
fn reviewed_move_rewrites_only_resolved_links_and_preserves_aliases_code_and_note_bytes() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(vault.path().join("A")).unwrap();
    fs::create_dir(vault.path().join("B")).unwrap();
    fs::write(
        vault.path().join("A/Moon.md"),
        b"\xef\xbb\xbf# Moon\r\n[[#Moon]] [[A/Moon|Self]]\r\n",
    )
    .unwrap();
    fs::write(vault.path().join("B/Moon.md"), "Other moon").unwrap();
    let incoming = "🌒 [[A/Moon.md#Moon|Shown]] [[Moon]] `[[A/Moon]]`\n";
    fs::write(vault.path().join("Source.md"), incoming).unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let note = app.open_note("A/Moon.md").unwrap();
    let plan = app
        .preview_move("A/Moon.md", "Renamed.md", &note.revision)
        .unwrap();
    assert_eq!(plan.changes.len(), 2);
    assert_eq!(plan.ambiguous.len(), 1);
    assert_eq!(app.open_note("Source.md").unwrap().text, incoming);
    assert!(!vault.path().join("Renamed.md").exists());
    let result = app.apply_move(&plan).unwrap();
    assert!(result.error.is_none());
    assert_eq!(result.updated, 2);
    assert!(!vault.path().join("A/Moon.md").exists());
    assert_eq!(
        fs::read(vault.path().join("Renamed.md")).unwrap(),
        b"\xef\xbb\xbf# Moon\r\n[[#Moon]] [[/Renamed|Self]]\r\n"
    );
    assert_eq!(
        app.open_note("Source.md").unwrap().text,
        "🌒 [[/Renamed.md#Moon|Shown]] [[Moon]] `[[A/Moon]]`\n"
    );
    assert!(app.refresh().unwrap().drafts.is_empty());
}

#[test]
fn live_links_resolve_explicit_paths_unique_names_aliases_and_headings_without_reading_code_as_links(
) {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    for folder in ["A", "B"] {
        fs::create_dir(vault.path().join(folder)).unwrap();
    }
    fs::write(
        vault.path().join("A/Moon.md"),
        "# Moon\n\n## Useful heading\n",
    )
    .unwrap();
    fs::write(vault.path().join("B/Moon.MD"), "Other moon").unwrap();
    fs::write(vault.path().join("Unique.md"), "Unique note").unwrap();
    fs::write(vault.path().join("Source.md"), "Disk text without links").unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let index = NoteSearch::scan(&app).unwrap();
    let text = "🌒 [[Moon]] [[a/moon.md#Useful heading|Shown label]] [[unique.md]] [[Missing]]\n`[[Ignored]]`\n\n~~~md\n[[Also ignored]]\n~~~\n\n    [[Indented code]]\n";
    let context = index.link_context("Source.md", text);
    assert_eq!(context.outgoing.len(), 4);
    assert_eq!(
        context.outgoing[0]
            .candidates
            .iter()
            .map(|note| note.path.as_str())
            .collect::<Vec<_>>(),
        ["A/Moon.md", "B/Moon.MD"]
    );
    assert_eq!(context.outgoing[1].candidates[0].path, "A/Moon.md");
    assert_eq!(context.outgoing[1].candidates[0].line, Some(3));
    assert_eq!(context.outgoing[1].reference.label, "Shown label");
    assert_eq!(context.outgoing[2].candidates[0].path, "Unique.md");
    assert!(context.outgoing[3].candidates.is_empty());
    assert_eq!(
        &text.encode_utf16().collect::<Vec<_>>()
            [context.outgoing[0].reference.start..context.outgoing[0].reference.end],
        &"[[Moon]]".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        app.open_note("Source.md").unwrap().text,
        "Disk text without links"
    );
}

#[test]
fn self_links_resolve_formatted_headings_in_the_current_editor_text() {
    for newline in ["\n", "\r\n"] {
        let text = [
            "# Draft",
            "## **Moon** `Map`",
            "🌒 [[#moon-map|Map]] ![[Image]]",
            "[[#Unknown]]",
        ]
        .join(newline);
        let context = NoteSearch::default().link_context("Draft.md", &text);
        assert_eq!(context.outgoing.len(), 2);
        for (outgoing, label, source_line, target_line) in [
            (&context.outgoing[0], "Map", 3, Some(2)),
            (&context.outgoing[1], "#Unknown", 4, None),
        ] {
            assert_eq!(outgoing.reference.label, label);
            assert_eq!(outgoing.reference.line, source_line);
            assert_eq!(outgoing.candidates.len(), 1);
            let target = &outgoing.candidates[0];
            assert_eq!(target.path, "Draft.md");
            assert_eq!(target.line, target_line);
            assert_eq!(target.heading_missing, target_line.is_none());
        }
    }
}

#[test]
fn confirmed_backlinks_stay_distinct_from_ambiguous_references_and_follow_external_refresh() {
    let vault = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(vault.path().join("A")).unwrap();
    fs::write(vault.path().join("Moon.md"), "# Root moon").unwrap();
    fs::write(vault.path().join("A/Moon.md"), "# Nested moon").unwrap();
    fs::write(
        vault.path().join("Inbound.md"),
        "[[/Moon]] [[Moon]] `[[/Moon]]`",
    )
    .unwrap();
    let mut app = Workspace::new(data.path().to_owned());
    app.select_vault(vault.path()).unwrap();
    let index = NoteSearch::scan(&app).unwrap();
    let context = index.link_context("Moon.md", "# Current heading\n[[#Current heading]]");
    assert_eq!(context.outgoing[0].candidates[0].line, Some(1));
    assert_eq!(
        context
            .backlinks
            .iter()
            .map(|link| link.path.as_str())
            .collect::<Vec<_>>(),
        ["Inbound.md", "Moon.md"]
    );
    assert_eq!(context.ambiguous_backlinks.len(), 1);
    assert_eq!(context.ambiguous_backlinks[0].path, "Inbound.md");
    fs::write(vault.path().join("New.md"), "[[/Moon#Root moon|Reference]]").unwrap();
    let index = index
        .refresh(&app, &["New.md".into()], |_, _| true)
        .unwrap();
    assert_eq!(
        index.link_context("Moon.md", "# Root moon").backlinks.len(),
        2
    );
    fs::write(vault.path().join("Inbound.md"), "Removed reference").unwrap();
    fs::remove_file(vault.path().join("New.md")).unwrap();
    let index = index
        .refresh(&app, &["Inbound.md".into(), "New.md".into()], |_, _| true)
        .unwrap();
    let context = index.link_context("Moon.md", "# Root moon");
    assert!(context.backlinks.is_empty());
    assert!(context.ambiguous_backlinks.is_empty());
}
