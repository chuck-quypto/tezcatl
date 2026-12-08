use std::fs;
use tezcatl_lib::sessions::Sessions;

#[test]
fn a_harness_folder_is_offered_until_it_or_a_folder_inside_it_is_a_source_or_was_removed() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let codex = home.path().join(".codex/sessions");
    let day = codex.join("2026/10/22");
    fs::create_dir_all(&day).unwrap();
    let sessions = Sessions::new(data).unwrap();

    assert!(
        !sessions
            .offerable(&home.path().join(".pi/agent/sessions"))
            .unwrap(),
        "missing folders are not offered"
    );
    assert!(sessions.offerable(&codex).unwrap());

    let enabled = sessions.enable(&day).unwrap();
    assert!(
        !sessions.offerable(&codex).unwrap(),
        "a day folder inside it is already followed"
    );

    sessions.remove(&enabled.id).unwrap();
    assert!(sessions.offerable(&codex).unwrap());
    let enabled = sessions.enable(&codex).unwrap();
    assert!(!sessions.offerable(&codex).unwrap());
    sessions.remove(&enabled.id).unwrap();
    assert!(
        !sessions.offerable(&codex).unwrap(),
        "a folder the owner removed is not offered again"
    );
}
