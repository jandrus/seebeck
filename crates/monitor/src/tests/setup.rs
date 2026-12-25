use clap::Parser;

use super::*;
use crate::cli::Cli;
use crate::config::{MonitorConfig, MonitorConfigError};
use crate::setup::{
    MonitorSetupOptions, TelegramInput, guess_dashboard_url, merge_telegram, read_secret, run_setup,
};

fn options(dir: &std::path::Path) -> MonitorSetupOptions {
    MonitorSetupOptions {
        config_path: dir.join("monitor.toml"),
        bind: Some("127.0.0.1:8080".into()),
        db_path: Some(dir.join("state/m.db")),
        poll_interval_sec: Some(15),
        admin_user: Some("james".into()),
        admin_password: Some("a good password".into()),
        nodes: vec!["rig-01=http://127.0.0.1:1".into()],
        telegram_token: Some(TOKEN.into()),
        telegram_chat_id: Some("-100123".into()),
        dashboard_url: None,
        allow_anonymous_view: Some(false),
        non_interactive: true,
    }
}

#[tokio::test]
async fn headless_setup_can_be_repeated() {
    let dir = tempfile::tempdir().unwrap();
    run_setup(options(dir.path())).await.unwrap();
    let mut again = options(dir.path());
    again.bind = None;
    again.admin_password = Some("something else".into());
    again.nodes = vec![
        "rig-01=http://127.0.0.1:2".into(),
        "http://10.0.1.7:9110".into(),
    ];
    let cfg = run_setup(again).await.unwrap();
    assert_eq!(
        (cfg.bind.as_str(), cfg.poll_interval_sec),
        ("127.0.0.1:8080", 15)
    );

    let b = Bench::on(Storage::open(&cfg.db_path).unwrap());
    let nodes = b.core.storage.list_nodes().unwrap();
    let nodes: Vec<_> = nodes
        .iter()
        .map(|n| (n.config.name.as_str(), n.config.url.as_str()))
        .collect();
    assert_eq!(
        nodes,
        [
            ("10.0.1.7", "http://10.0.1.7:9110"),
            ("rig-01", "http://127.0.0.1:2")
        ]
    );
    assert!(
        b.core
            .login("james", "a good password")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !b.core
            .storage
            .get_access_settings()
            .unwrap()
            .allow_anonymous_view
    );
}

#[tokio::test]
async fn setup_leaves_a_config_alone_that_already_says_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let written = format!(
        "# my notes\ndb_path = \"{}\"\n",
        dir.path().join("state/m.db").display()
    );
    std::fs::write(dir.path().join("monitor.toml"), &written).unwrap();
    let mut opts = options(dir.path());
    (opts.bind, opts.db_path, opts.poll_interval_sec) = (None, None, None);
    run_setup(opts).await.unwrap();
    let now = std::fs::read_to_string(dir.path().join("monitor.toml")).unwrap();
    assert_eq!(now, written);
}

#[test]
fn a_config_managed_by_the_system_says_where_to_change_it() {
    let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
    let read_only = std::io::Error::from(std::io::ErrorKind::ReadOnlyFilesystem);
    let path = std::path::Path::new("/etc/seebeck/monitor.toml");
    let text = MonitorConfigError::write(path, full).to_string();
    assert!(!text.contains("NixOS"), "{text}");
    let text = MonitorConfigError::write(path, read_only).to_string();
    assert!(text.contains("/etc/seebeck/monitor.toml"), "{text}");
    assert!(text.contains("services.seebeck-monitor.settings"), "{text}");
}

#[tokio::test]
async fn setup_refuses_an_unreadable_config_and_leaves_it_alone() {
    let dir = tempfile::tempdir().unwrap();
    let opts = options(dir.path());
    let broken = "bind = [not toml";
    std::fs::write(&opts.config_path, broken).unwrap();
    let path = opts.config_path.clone();
    assert!(run_setup(opts).await.is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
}

#[tokio::test]
async fn setup_without_a_password_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path());
    opts.admin_password = None;
    let e = run_setup(opts).await.err().unwrap();
    assert!(e.contains("SEEBECK_ADMIN_PASSWORD"), "{e}");
}

// SB-28
#[test]
fn a_new_token_keeps_the_other_telegram_settings() {
    let b = Bench::with_telegram();
    let input = TelegramInput {
        token: Some("1:NEW".into()),
        chat_id: None,
        dashboard_url: None,
    };
    merge_telegram(&b.core, input, "0.0.0.0:8080").unwrap();
    let t = b.core.storage.get_telegram_runtime().unwrap();
    assert_eq!(
        (t.bot_token.as_str(), t.chat_id.as_str()),
        ("1:NEW", "-100123")
    );
    assert_eq!(t.dashboard_url, "http://10.0.1.5:8080");
}

// SB-28
#[test]
fn the_dashboard_link_is_one_a_browser_can_open() {
    for wildcard in ["0.0.0.0:8080", "[::]:8080"] {
        let url = guess_dashboard_url(wildcard);
        assert!(url.is_none_or(|u| !u.contains("0.0.0.0") && !u.contains("[::]")));
    }
    let fixed = |bind: &str| guess_dashboard_url(bind).unwrap();
    assert_eq!(fixed("10.0.1.5:8080"), "http://10.0.1.5:8080");
    assert_eq!(fixed("monitor.lan:80"), "http://monitor.lan:80");
}

// SB-27
#[test]
fn documented_setup_flags_are_accepted() {
    let args = "seebeck setup --non-interactive --telegram-chat-id -1001234567890 --interval 10 \
                --admin-password-file /x --node a=http://a:1 --node b=http://b:1";
    Cli::try_parse_from(args.split_whitespace()).unwrap();
}

// SB-27
#[test]
fn secrets_can_come_from_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret");
    std::fs::write(&path, "s3cret pass \n").unwrap();
    assert_eq!(
        read_secret(None, Some(&path)).unwrap().unwrap(),
        "s3cret pass "
    );
    std::fs::write(&path, "\n").unwrap();
    assert!(read_secret(None, Some(&path)).is_err());
    assert_eq!(read_secret(Some(String::new()), None).unwrap(), None);
}

#[test]
fn a_v0_1_0_config_still_loads_and_mistakes_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.toml");
    let v1 = include_str!("../../../../packaging/config/monitor.toml");
    std::fs::write(&path, v1).unwrap();
    let cfg = MonitorConfig::load_or_default(&path).unwrap();
    assert_eq!(cfg.alert_retention_days, 365);
    for bad in [
        "poll_interval = 5",
        "bind = \"8080\"",
        "raw_retention_days = 0",
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(MonitorConfig::load_or_default(&path).is_err(), "{bad}");
    }
    // Not absent, but out of reach.
    assert!(MonitorConfig::load_or_default(&path.join("monitor.toml")).is_err());
}
