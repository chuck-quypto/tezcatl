use std::fs;
use tezcatl_lib::{
    extraction::Extraction,
    handoff::{Input, Section},
    sessions::Sessions,
    vault::Workspace,
};

fn archive(data: &std::path::Path, source: &std::path::Path) -> (Extraction, Sessions) {
    fs::write(
        source.join("log.jsonl"),
        include_bytes!("fixtures/codex.jsonl"),
    )
    .unwrap();
    let sessions = Sessions::new(data.into()).unwrap();
    sessions.enable(source).unwrap();
    sessions.scan(|_| true).unwrap();
    (
        Extraction::new(data.into(), sessions.clone()).unwrap(),
        sessions,
    )
}

#[test]
fn releasing_a_preview_allows_edits_but_an_interrupted_completed_export_reconciles_once() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, sessions) = archive(data.path(), source.path());
    let hit = sessions.search("日本語").unwrap().remove(0);
    let preview = review.preview(std::slice::from_ref(&hit.id)).unwrap();
    let draft = review.create_handoff(&[hit.id], &preview.id).unwrap();
    let mut input = Input {
        title: "Continue navigation".into(),
        sections: draft.sections.clone(),
        included: draft.included.clone(),
    };
    input.sections[0].text = "Test the current navigation first.".into();
    let saved = review
        .save_handoff(&draft.id, draft.revision, input.clone())
        .unwrap();
    assert!(review
        .save_handoff(&draft.id, draft.revision, input.clone())
        .unwrap_err()
        .message
        .contains("changed"));
    let prepared = review.prepare_handoff(&saved.id, saved.revision).unwrap();
    assert!(review
        .save_handoff(&saved.id, prepared.draft.revision, input.clone())
        .is_err());
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let released = review
        .release_handoff(&workspace, &saved.id, prepared.draft.revision)
        .unwrap();
    input.sections[5].text = "Keep the useful result.".into();
    let saved = review
        .save_handoff(&released.id, released.revision, input.clone())
        .unwrap();
    let prepared = review.prepare_handoff(&saved.id, saved.revision).unwrap();
    let proposal = prepared.proposal.unwrap();
    let plan = review
        .preview_adoption(&workspace, &proposal.id, "Handoff.md", false)
        .unwrap();
    assert_eq!(plan.after, prepared.markdown.unwrap());
    assert!(!vault.path().join("Handoff.md").exists());
    review.write_adoption(&mut workspace, &plan).unwrap();
    let restarted = Extraction::new(data.path().into(), sessions).unwrap();
    restarted.reconcile_adoptions(&workspace).unwrap();
    let exported = restarted.handoffs().unwrap().remove(0);
    assert_eq!(exported.proposal.unwrap().state, "adopted");
    let note = restarted
        .apply_adoption(&mut workspace, &plan)
        .unwrap()
        .note;
    assert_eq!(note.text, plan.after);
    assert_eq!(
        note.text
            .matches(&format!("<!-- tezcatl-adoption:{} -->", proposal.id))
            .count(),
        1
    );
    assert!(restarted
        .release_handoff(&workspace, &saved.id, exported.draft.revision)
        .is_err());
    assert!(restarted
        .save_handoff(&saved.id, exported.draft.revision, input)
        .is_err());
}

#[test]
fn owner_edits_and_context_choices_survive_restart_and_prepare_exact_portable_markdown() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let (review, sessions) = archive(data.path(), source.path());
    let hit = sessions.search("日本語").unwrap().remove(0);
    let preview = review.preview(std::slice::from_ref(&hit.id)).unwrap();
    let draft = review
        .create_handoff(std::slice::from_ref(&hit.id), &preview.id)
        .unwrap();
    let mut sections = draft.sections.clone();
    sections[0] = Section {
        key: "objective".into(),
        text: "Continue the navigation work.".into(),
        included: true,
    };
    // A section with text is included whatever its flag says; clearing the text leaves it out.
    sections[1].text = "Parser half done.".into();
    sections[1].included = false;
    sections[2].text = "   ".into();
    sections[5].text = "Read the existing parser before changing it.".into();
    let saved = review
        .save_handoff(
            &draft.id,
            draft.revision,
            Input {
                title: "Navigation handoff".into(),
                sections,
                included: vec![],
            },
        )
        .unwrap();
    let restarted = Extraction::new(data.path().into(), sessions).unwrap();
    let retained = restarted.handoffs().unwrap().remove(0);
    assert_eq!(
        retained.draft.sections[0].text,
        "Continue the navigation work."
    );
    assert!(retained.proposal.is_none());
    let prepared = restarted
        .prepare_handoff(&saved.id, saved.revision)
        .unwrap();
    let markdown = prepared.markdown.unwrap();
    assert!(markdown.contains("# Navigation handoff\n"));
    assert!(markdown.contains("## Objective\n\nContinue the navigation work."));
    assert!(markdown.contains("## Next action\n\nRead the existing parser before changing it."));
    assert!(markdown.contains(
        "## Current state

Parser half done."
    ));
    assert!(!markdown.contains("## Decisions"));
    assert!(!markdown.contains("Research the moon"));
    assert!(markdown.contains("3 sections and 1 excerpt omitted"));
    assert!(markdown.contains("log.jsonl:2"));
    assert!(markdown.contains("tezcatl://insight/"));
    assert!(!markdown.contains("Generated interpretation"));
    assert!(restarted.pending().unwrap().is_empty());
    assert_eq!(
        fs::read(source.path().join("log.jsonl")).unwrap(),
        include_bytes!("fixtures/codex.jsonl")
    );
}

#[test]
fn handoff_text_limits_count_unicode_characters_and_rejected_edits_preserve_the_draft() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let (review, sessions) = archive(data.path(), source.path());
    let id = sessions.search("日本語").unwrap().remove(0).id;
    let preview = review.preview(std::slice::from_ref(&id)).unwrap();
    let draft = review.create_handoff(&[id], &preview.id).unwrap();
    let input = |title_len, section_len| {
        let mut sections = draft.sections.clone();
        sections[0].text = "🌒".repeat(section_len);
        Input {
            title: "月".repeat(title_len),
            sections,
            included: vec![],
        }
    };
    let saved = review
        .save_handoff(&draft.id, draft.revision, input(160, 8_000))
        .unwrap();
    for (title_len, section_len) in [(161, 8_000), (160, 8_001)] {
        assert!(review
            .save_handoff(&draft.id, saved.revision, input(title_len, section_len))
            .is_err());
    }
    let retained = review.handoff(&draft.id).unwrap();
    assert_eq!(retained.revision, saved.revision);
    assert_eq!(retained.title, "月".repeat(160));
    assert_eq!(retained.sections[0].text, "🌒".repeat(8_000));
}

#[test]
fn omitted_quote_text_still_requires_current_source_warning_and_destination_acceptance() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (review, sessions) = archive(data.path(), source.path());
    let hit = sessions.search("日本語").unwrap().remove(0);
    assert!(review
        .create_handoff(std::slice::from_ref(&hit.id), "unreviewed")
        .is_err());
    assert!(review.handoffs().unwrap().is_empty());
    let preview = review.preview(std::slice::from_ref(&hit.id)).unwrap();
    let draft = review.create_handoff(&[hit.id], &preview.id).unwrap();
    let mut sections = draft.sections.clone();
    sections[0].text = "Continue with the reviewed constraints.".into();
    let saved = review
        .save_handoff(
            &draft.id,
            draft.revision,
            Input {
                title: draft.title,
                sections,
                included: vec![],
            },
        )
        .unwrap();
    let prepared = review.prepare_handoff(&saved.id, saved.revision).unwrap();
    let proposal = prepared.proposal.unwrap();
    assert!(review
        .edit(
            &proposal.id,
            "Changed without draft review",
            "Forged context"
        )
        .is_err());
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let plan = review
        .preview_adoption(&workspace, &proposal.id, "Handoff.md", false)
        .unwrap();
    fs::write(source.path().join("log.jsonl"), "changed externally\n").unwrap();
    assert!(review
        .apply_adoption(&mut workspace, &plan)
        .unwrap_err()
        .message
        .contains("source status changed"));
    assert!(!vault.path().join("Handoff.md").exists());
    let current = review
        .preview_adoption(&workspace, &proposal.id, "Handoff.md", false)
        .unwrap();
    assert!(!current.source_warnings.is_empty());
    workspace.select_vault(other.path()).unwrap();
    assert!(review.apply_adoption(&mut workspace, &current).is_err());
    assert!(!other.path().join("Handoff.md").exists());
    workspace.select_vault(vault.path()).unwrap();
    fs::write(vault.path().join("Handoff.md"), "Owner's unrelated file\n").unwrap();
    assert!(review.apply_adoption(&mut workspace, &current).is_err());
    assert_eq!(
        fs::read_to_string(vault.path().join("Handoff.md")).unwrap(),
        "Owner's unrelated file\n"
    );
    let accepted = review
        .preview_adoption(&workspace, &proposal.id, "Reviewed.md", false)
        .unwrap();
    let outcome = review.apply_adoption(&mut workspace, &accepted).unwrap();
    assert_eq!(outcome.note.text, prepared.markdown.unwrap());
    assert!(!outcome.note.text.contains("Research the moon"));
}
