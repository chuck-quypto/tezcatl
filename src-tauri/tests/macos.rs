#![cfg(target_os = "macos")]

use tezcatl_lib::{cli, local_time, runner_process};

#[test]
fn mac_uses_local_days_including_daylight_saving() {
    // This test executable has only one time-zone test; no other thread reads TZ.
    std::env::set_var("TZ", "America/New_York");
    let offset = |date| {
        local_time::offset_minutes(
            chrono::DateTime::parse_from_rfc3339(date)
                .unwrap()
                .timestamp_millis(),
        )
    };
    assert_eq!(offset("2026-01-15T12:00:00Z"), -300);
    assert_eq!(offset("2026-07-15T12:00:00Z"), -240);
    assert_eq!(offset("2026-03-08T06:59:00Z"), -300);
    assert_eq!(offset("2026-03-08T07:00:00Z"), -240);
}

#[test]
fn cli_shares_the_desktop_application_support_folder() {
    let expected = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
        .join("Library/Application Support/net.chuckdudley.tezcatl");
    assert_eq!(cli::default_data().unwrap(), expected);
}

#[test]
fn restricted_runners_keep_home_for_subscription_auth() {
    let output = runner_process::command(std::path::Path::new("/usr/bin/env"), &[])
        .output()
        .unwrap();
    let env = String::from_utf8(output.stdout).unwrap();
    assert!(env
        .lines()
        .any(|line| line == format!("HOME={}", std::env::var("HOME").unwrap())));
    // Claude's macOS Keychain account lookup uses USER as well as HOME.
    assert!(env
        .lines()
        .any(|line| line == format!("USER={}", std::env::var("USER").unwrap())));
    assert!(!env.contains("OPENAI_API_KEY="));
    assert!(!env.contains("ANTHROPIC_API_KEY="));
}
