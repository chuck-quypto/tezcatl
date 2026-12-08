#![cfg(all(unix, not(target_os = "macos")))]

use tezcatl_lib::cli;

// The only test in this executable that reads or sets XDG_DATA_HOME.
#[test]
fn cli_shares_the_desktop_data_folder() {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    std::env::remove_var("XDG_DATA_HOME");
    assert_eq!(
        cli::default_data().unwrap(),
        home.join(".local/share/net.chuckdudley.tezcatl")
    );
    std::env::set_var("XDG_DATA_HOME", "/srv/data");
    assert_eq!(
        cli::default_data().unwrap(),
        std::path::PathBuf::from("/srv/data/net.chuckdudley.tezcatl")
    );
    // A relative value is ignored, as the XDG specification requires.
    std::env::set_var("XDG_DATA_HOME", "relative");
    assert_eq!(
        cli::default_data().unwrap(),
        home.join(".local/share/net.chuckdudley.tezcatl")
    );
}
