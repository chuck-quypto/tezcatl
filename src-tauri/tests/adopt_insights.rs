use std::{fs, sync::atomic::AtomicBool};
use tezcatl_lib::{
    extraction::{Extraction, Invocation, Runner},
    sessions::Sessions,
    vault::{Error, Workspace},
};

struct ProposalFixture;
impl Runner for ProposalFixture {
    fn run(&self, input: &Invocation, _: &AtomicBool) -> Result<String, Error> {
        Ok(serde_json::json!({"proposals":[{"category":"decision","title":"Keep notes portable","body":"Keep Markdown files authoritative and store derived indices outside the vault.","evidence":[{"id":input.preview.excerpts[0].id,"quote":"Markdown files remain authoritative"}]}]}).to_string())
    }
}

fn extract(data: &std::path::Path, source: &std::path::Path) -> (Extraction, Sessions) {
    fs::write(source.join("sanitized.jsonl"), "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Decision: Markdown files remain authoritative; indices live outside the vault.\"}]}}\n").unwrap();
    let sessions = Sessions::new(data.into()).unwrap();
    sessions.enable(source).unwrap();
    sessions.scan(|_| true).unwrap();
    let extraction = Extraction::new(data.into(), sessions.clone()).unwrap();
    let preview = extraction
        .preview(&[sessions.search("authoritative").unwrap()[0].id.clone()])
        .unwrap();
    extraction
        .extract(
            &preview,
            "fixture-model",
            &ProposalFixture,
            &AtomicBool::new(false),
        )
        .unwrap();
    (extraction, sessions)
}

#[test]
fn edited_and_rejected_proposals_survive_restart_and_reindex_with_retained_stale_evidence() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let (review, sessions) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    let edited = review
        .edit(
            &proposal.id,
            "Portable notes",
            "Keep ordinary Markdown authoritative.",
        )
        .unwrap();
    assert_eq!(edited.title, "Portable notes");
    assert_eq!(
        edited.evidence[0].quote,
        "Markdown files remain authoritative"
    );
    review.reject(&proposal.id).unwrap();
    sessions.rebuild().unwrap();
    sessions.scan(|_| true).unwrap();
    let restarted = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    assert!(restarted.pending().unwrap().is_empty());
    let proposal = restarted.reviews().unwrap().remove(0);
    assert_eq!(proposal.state, "rejected");
    assert_eq!(proposal.body, "Keep ordinary Markdown authoritative.");
    let preview = restarted
        .preview(&[sessions.search("authoritative").unwrap()[0].id.clone()])
        .unwrap();
    assert!(restarted
        .extract(
            &preview,
            "fixture-model",
            &ProposalFixture,
            &AtomicBool::new(false)
        )
        .unwrap()
        .is_empty());
    assert_eq!(restarted.reviews().unwrap().len(), 1);
    fs::write(source.path().join("sanitized.jsonl"), "Replaced externally").unwrap();
    let context = restarted.open_evidence(&proposal.id, 0).unwrap();
    assert!(context.stale);
    assert!(context.messages[0]
        .text
        .contains("Markdown files remain authoritative"));
}

#[test]
fn an_owner_reviewed_new_note_is_previewed_before_writing_and_contains_retained_source_provenance()
{
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, _) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Portable.md", false)
        .unwrap();
    assert_eq!(preview.before, "");
    assert!(preview.after.starts_with(&format!(
        "<!-- tezcatl-adoption:{} -->\n# Keep notes portable",
        proposal.id
    )));
    assert!(preview
        .after
        .contains("Markdown files remain authoritative"));
    assert!(preview
        .after
        .contains(&format!("tezcatl://insight/{}/0", proposal.id)));
    assert!(!vault.path().join("Portable.md").exists());
    let adopted = review.apply_adoption(&mut workspace, &preview).unwrap();
    assert_eq!(adopted.proposal.state, "adopted");
    assert_eq!(adopted.note.text, preview.after);
    assert_eq!(
        workspace.open_note("Portable.md").unwrap().text,
        preview.after
    );
    assert!(review.pending().unwrap().is_empty());
    assert!(workspace.refresh().unwrap().drafts.is_empty());
}

#[test]
fn a_note_opened_without_its_review_store_explains_missing_retained_evidence() {
    let original_data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (original, _) = extract(original_data.path(), source.path());
    let proposal = original.pending().unwrap().remove(0);
    let mut workspace = Workspace::new(original_data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = original
        .preview_adoption(&workspace, &proposal.id, "Portable.md", false)
        .unwrap();
    original.apply_adoption(&mut workspace, &preview).unwrap();

    let other_data = tempfile::tempdir().unwrap();
    let other = Extraction::new(
        other_data.path().into(),
        Sessions::new(other_data.path().into()).unwrap(),
    )
    .unwrap();
    let failure = other.open_evidence(&proposal.id, 0).unwrap_err();
    assert_eq!(failure.message, "Retained evidence is not available in this Tezcatl data store. Any quotations saved in the note are still readable. Open the note with the original review data to see its retained source context.");
    assert_eq!(
        fs::read_to_string(vault.path().join("Portable.md")).unwrap(),
        preview.after
    );
    assert!(!original.open_evidence(&proposal.id, 0).unwrap().stale);
}

#[test]
fn append_review_rejects_external_changes_then_preserves_unknown_frontmatter_bom_crlf_and_other_files(
) {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, _) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    let original = b"\xef\xbb\xbf---\r\nunknown: keep\r\n---\r\n# My notes\r\n[[Other]]\r\n";
    fs::write(vault.path().join("Existing.md"), original).unwrap();
    fs::write(vault.path().join("Other.md"), "Other note").unwrap();
    fs::write(vault.path().join("image.bin"), [1, 2, 3]).unwrap();
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Existing.md", true)
        .unwrap();
    assert_eq!(
        fs::read(vault.path().join("Existing.md")).unwrap(),
        original
    );
    let changed =
        b"\xef\xbb\xbf---\r\nunknown: keep\r\n---\r\n# My notes\r\n[[Other]]\r\nExternal edit\r\n";
    fs::write(vault.path().join("Existing.md"), changed).unwrap();
    assert_eq!(
        review
            .apply_adoption(&mut workspace, &preview)
            .unwrap_err()
            .kind,
        "conflict"
    );
    assert_eq!(review.pending().unwrap().len(), 1);
    assert_eq!(fs::read(vault.path().join("Existing.md")).unwrap(), changed);
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Existing.md", true)
        .unwrap();
    let adopted = review.apply_adoption(&mut workspace, &preview).unwrap();
    assert!(adopted
        .note
        .text
        .starts_with("---\nunknown: keep\n---\n# My notes\n[[Other]]\nExternal edit\n"));
    let bytes = fs::read(vault.path().join("Existing.md")).unwrap();
    assert!(bytes.starts_with(changed));
    assert!(!bytes
        .windows(2)
        .any(|pair| pair[1] == b'\n' && pair[0] != b'\r'));
    assert_eq!(fs::read(vault.path().join("image.bin")).unwrap(), [1, 2, 3]);
    let index = tezcatl_lib::search::NoteSearch::scan(&workspace).unwrap();
    assert_eq!(index.query("authoritative", "", "")[0].path, "Existing.md");
    assert_eq!(
        index.link_context("Other.md", "Other note").backlinks[0].path,
        "Existing.md"
    );
}

#[test]
fn restarting_after_the_note_write_reconciles_its_marker_and_retry_never_duplicates_the_adoption() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, sessions) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Adopted.md", false)
        .unwrap();
    review.write_adoption(&mut workspace, &preview).unwrap();
    assert_eq!(review.proposal(&proposal.id).unwrap().state, "pending");
    let written = fs::read(vault.path().join("Adopted.md")).unwrap();
    drop(review);
    let restarted = Extraction::new(data.path().into(), sessions.clone()).unwrap();
    restarted.reconcile_adoptions(&workspace).unwrap();
    assert_eq!(restarted.proposal(&proposal.id).unwrap().state, "adopted");
    sessions.rebuild().unwrap();
    sessions.scan(|_| true).unwrap();
    assert_eq!(restarted.proposal(&proposal.id).unwrap().state, "adopted");
    restarted.apply_adoption(&mut workspace, &preview).unwrap();
    assert_eq!(fs::read(vault.path().join("Adopted.md")).unwrap(), written);
    assert_eq!(
        workspace
            .open_note("Adopted.md")
            .unwrap()
            .text
            .matches(&format!("<!-- tezcatl-adoption:{} -->", proposal.id))
            .count(),
        1
    );
}

#[cfg(windows)]
#[test]
fn a_failed_windows_write_keeps_the_proposal_pending_and_retries_its_prepared_recovery_after_restart(
) {
    use std::os::windows::fs::OpenOptionsExt;
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, sessions) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    fs::write(vault.path().join("Existing.md"), "# Existing\n").unwrap();
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Existing.md", true)
        .unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(vault.path().join("Existing.md"))
        .unwrap();
    assert_eq!(
        review
            .apply_adoption(&mut workspace, &preview)
            .unwrap_err()
            .kind,
        "io"
    );
    assert_eq!(review.proposal(&proposal.id).unwrap().state, "pending");
    assert_eq!(
        fs::read_to_string(vault.path().join("Existing.md")).unwrap(),
        "# Existing\n"
    );
    assert!(review
        .edit(&proposal.id, "Changed title", "Changed body")
        .is_err());
    assert!(review
        .preview_adoption(&workspace, &proposal.id, "Other.md", false)
        .is_err());
    drop(lock);
    drop(review);
    let restarted = Extraction::new(data.path().into(), sessions).unwrap();
    let preview = restarted
        .preview_adoption(&workspace, &proposal.id, "Existing.md", true)
        .unwrap();
    let adopted = restarted.apply_adoption(&mut workspace, &preview).unwrap();
    assert_eq!(adopted.note.text, preview.after);
    assert!(workspace.refresh().unwrap().drafts.is_empty());
    assert!(restarted.pending().unwrap().is_empty());
}

#[test]
fn a_source_change_after_preview_requires_reviewing_the_retained_warning_before_adoption() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, _) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Reviewed.md", false)
        .unwrap();
    fs::write(source.path().join("sanitized.jsonl"), "Changed externally").unwrap();
    assert!(review.apply_adoption(&mut workspace, &preview).is_err());
    assert!(!vault.path().join("Reviewed.md").exists());
    assert_eq!(review.proposal(&proposal.id).unwrap().state, "pending");
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Reviewed.md", false)
        .unwrap();
    assert!(!preview.source_warnings.is_empty());
    review.apply_adoption(&mut workspace, &preview).unwrap();
}

#[cfg(windows)]
#[test]
fn the_owner_can_release_a_failed_preparation_and_reject_without_losing_the_recovery_draft() {
    use std::os::windows::fs::OpenOptionsExt;
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let (review, _) = extract(data.path(), source.path());
    let proposal = review.pending().unwrap().remove(0);
    fs::write(vault.path().join("Existing.md"), "# Existing\n").unwrap();
    let mut workspace = Workspace::new(data.path().into());
    workspace.select_vault(vault.path()).unwrap();
    let preview = review
        .preview_adoption(&workspace, &proposal.id, "Existing.md", true)
        .unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(vault.path().join("Existing.md"))
        .unwrap();
    assert!(review.apply_adoption(&mut workspace, &preview).is_err());
    review.release_adoption(&workspace, &proposal.id).unwrap();
    assert_eq!(review.reject(&proposal.id).unwrap().state, "rejected");
    assert_eq!(
        workspace
            .open_note("Existing.md")
            .unwrap()
            .draft
            .unwrap()
            .text,
        preview.after
    );
    assert_eq!(
        fs::read_to_string(vault.path().join("Existing.md")).unwrap(),
        "# Existing\n"
    );
    drop(lock);
}
