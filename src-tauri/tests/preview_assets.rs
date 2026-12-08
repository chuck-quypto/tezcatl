use std::fs;
use tezcatl_lib::vault::Workspace;

#[cfg(windows)]
#[test]
fn preview_images_cannot_read_through_a_windows_junction() {
    use std::os::windows::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let bytes = b"\x89PNG\r\n\x1a\nprivate fixture";
    fs::write(
        root.path().join("note.md"),
        "![Outside](escape/private.png)",
    )
    .unwrap();
    fs::write(outside.path().join("private.png"), bytes).unwrap();
    let script = format!(
        "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
        root.path().join("escape").display(),
        outside.path().display()
    );
    assert!(std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .unwrap()
        .success());
    let mut vault = Workspace::new(data.path().into());
    vault.select_vault(root.path()).unwrap();
    assert!(vault
        .read_image("note.md", "escape/private.png")
        .unwrap_err()
        .message
        .contains("Junctions"));
    assert_eq!(fs::read(outside.path().join("private.png")).unwrap(), bytes);
}

#[test]
fn external_opening_accepts_only_http_and_https_urls() {
    assert_eq!(
        tezcatl_lib::checked_web_url("https://example.com/notes?q=moon#intro").unwrap(),
        "https://example.com/notes?q=moon#intro"
    );
    for url in [
        "javascript:alert(1)",
        "file:///C:/Windows/system32/cmd.exe",
        "data:text/html,hello",
        "custom:action",
        "//example.com/",
        "https://user:password@example.com/",
        "https://example.com/\n",
    ] {
        assert!(tezcatl_lib::checked_web_url(url).is_err(), "{url}");
    }
}

#[test]
fn preview_reads_relative_raster_images_without_changing_vault_bytes() {
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("ideas")).unwrap();
    fs::create_dir(root.path().join("assets")).unwrap();
    let markdown = b"# Moon\n![Moon](../assets/moon%20image.png)\n";
    fs::write(root.path().join("ideas/note.md"), markdown).unwrap();
    let png = b"\x89PNG\r\n\x1a\nfixture";
    fs::write(root.path().join("assets/moon image.png"), png).unwrap();
    let mut vault = Workspace::new(data.path().into());
    vault.select_vault(root.path()).unwrap();
    let image = vault
        .read_image("ideas/note.md", "../assets/moon%20image.png")
        .unwrap();
    assert_eq!(image, "data:image/png;base64,iVBORw0KGgpmaXh0dXJl");
    assert_eq!(
        fs::read(root.path().join("ideas/note.md")).unwrap(),
        markdown
    );
    assert_eq!(
        fs::read(root.path().join("assets/moon image.png")).unwrap(),
        png
    );
}

#[test]
fn preview_rejects_escape_remote_excluded_executable_and_oversized_images() {
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("ideas")).unwrap();
    fs::create_dir(root.path().join(".git")).unwrap();
    fs::write(
        root.path().join("ideas/note.md"),
        "![unchanged](../../outside.png)",
    )
    .unwrap();
    fs::write(root.path().join("active.svg"), "<svg onload='alert(1)'/>").unwrap();
    fs::write(root.path().join("large.png"), vec![0; 8_388_609]).unwrap();
    let mut vault = Workspace::new(data.path().into());
    vault.select_vault(root.path()).unwrap();
    for reference in [
        "../../outside.png",
        "%2e%2e/%2e%2e/outside.png",
        "C:/outside.png",
        "//server/image.png",
        "https://example.com/image.png",
        "file:///C:/outside.png",
        "data:image/svg+xml,svg",
        "../.git/hidden.png",
        "../active.svg",
        "../large.png",
    ] {
        assert!(
            vault.read_image("ideas/note.md", reference).is_err(),
            "{reference}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.path().join("ideas/note.md")).unwrap(),
        "![unchanged](../../outside.png)"
    );
}
