use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Barrier, OnceLock},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use vanta_daemon::{
    platform::private_dir,
    profiles::{Mode, ProfilePreferences, Profiles, Proxy, Runtime, WebRtcPolicy},
};

fn binary() -> PathBuf {
    static BUILD: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    BUILD
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir
                .path()
                .join(format!("kernel{}", std::env::consts::EXE_SUFFIX));
            assert!(Command::new("rustc")
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/kernel.rs"))
                .arg("-o")
                .arg(&path)
                .status()
                .unwrap()
                .success());
            (dir, path)
        })
        .1
        .clone()
}
fn helper_reaped(dir: &Path) {
    let f = fs::OpenOptions::new()
        .write(true)
        .open(dir.join("helper.lock"))
        .unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        if f.try_lock().is_ok() {
            break;
        }
        assert!(Instant::now() < until, "descendant still running");
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn isolated_concurrent_lifecycle_and_private_bootstrap() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().join("profiles");
    #[cfg(unix)]
    let root = {
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        alias.join("profiles")
    };
    let pool = Arc::new(
        Profiles::new(
            root,
            binary(),
            Mode::Custom,
            env!("CARGO_BIN_EXE_vanta-daemon").into(),
        )
        .unwrap(),
    );
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let barrier = Arc::new(Barrier::new(3));
    let ids = [first, first, second];
    let handles = ids.map(|id| {
        let p = pool.clone();
        let b = barrier.clone();
        thread::spawn(move || {
            b.wait();
            p.start(
                id,
                Runtime {
                    proxy: Some(Proxy {
                        scheme: "https".into(),
                        host: "localhost".into(),
                        port: 1234,
                        username: Some("test".into()),
                        password: Some("fixture-secret".into()),
                    }),
                    access_token: Some("fixture-private-token".into()),
                    fingerprint: Some(ProfilePreferences {
                        schema_version: 1,
                        languages: Some(vec!["fr-CA".into()]),
                        timezone: None,
                        webrtc_policy: None,
                        user_agent: None,
                        font_families: None,
                    }),
                },
            )
            .unwrap()
        })
    });
    let [a, b, c] = handles.map(|h| h.join().unwrap());
    assert_eq!(a.generation, b.generation);
    assert_eq!(a.pid, b.pid);
    assert_ne!(a.pid, c.pid);
    let path = dir.path().join("profiles").join(first.to_string());
    assert!(path.join("private-config-received").exists());
    let prefs = fs::read_to_string(path.join("Default/Preferences")).unwrap();
    for sensitive in ["fixture-secret", "fixture-private-token", "fr-CA"] {
        assert!(!prefs.contains(sensitive));
    }
    let until = Instant::now() + Duration::from_secs(1);
    while !pool.take_account_request() {
        assert!(Instant::now() < until, "account action was lost");
        thread::sleep(Duration::from_millis(10));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    fs::write(path.join("exit-now"), b"").unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while pool.status(first).status == "running" {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    }
    pool.reap();
    helper_reaped(&path);
    assert_eq!(pool.status(second).pid, c.pid);
    fs::remove_file(path.join("exit-now")).unwrap();
    fs::remove_file(path.join("helper.ready")).unwrap();
    assert_ne!(
        pool.start(first, Runtime::default()).unwrap().generation,
        a.generation
    );
    assert_eq!(pool.stop(first).status, "stopped");
    assert_eq!(pool.stop(first).pid, None);
    helper_reaped(&path);
    pool.stop(second);
}
#[test]
fn bad_launches_release_the_slot() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let pool = Profiles::new(
        profiles.clone(),
        binary(),
        Mode::Custom,
        env!("CARGO_BIN_EXE_vanta-daemon").into(),
    )
    .unwrap();
    let id = Uuid::new_v4();
    let path = profiles.join(id.to_string());
    private_dir(&path).unwrap();
    for mode in ["wrong", "wrong-pid", "exit"] {
        fs::write(path.join("behavior"), mode).unwrap();
        assert!(pool.start(id, Runtime::default()).is_err());
        assert_eq!(pool.status(id).status, "stopped");
    }
    fs::remove_file(path.join("behavior")).unwrap();
    assert!(pool.start(id, Runtime::default()).is_ok());
    pool.stop(id);
    let missing = Profiles::new(
        profiles,
        dir.path().join("absent"),
        Mode::Stock,
        env!("CARGO_BIN_EXE_vanta-daemon").into(),
    )
    .unwrap();
    assert!(missing.start(id, Runtime::default()).is_err());
    assert!(missing.status(id).pid.is_none());
}

#[test]
fn configured_launch_requires_kernel_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("profiles");
    let pool = Profiles::new(
        root.clone(),
        binary(),
        Mode::Custom,
        env!("CARGO_BIN_EXE_vanta-daemon").into(),
    )
    .unwrap();
    let id = Uuid::new_v4();
    let path = root.join(id.to_string());
    private_dir(&path).unwrap();
    fs::write(path.join("behavior"), "old-kernel").unwrap();
    let runtime = Runtime {
        fingerprint: Some(ProfilePreferences {
            schema_version: 1,
            languages: Some(vec!["de-DE".into()]),
            timezone: None,
            webrtc_policy: Some(WebRtcPolicy::Disabled),
            user_agent: None,
            font_families: None,
        }),
        ..Runtime::default()
    };
    assert!(pool.start(id, runtime.clone()).is_err());
    assert_eq!(pool.status(id).status, "stopped");
    assert!(!path.join("vanta-first-window").exists());
    helper_reaped(&path);
    fs::write(path.join("behavior"), "legacy-webrtc").unwrap();
    fs::remove_file(path.join("helper.ready")).unwrap();
    assert!(pool.start(id, runtime.clone()).is_err());
    assert_eq!(pool.status(id).status, "stopped");
    helper_reaped(&path);
    fs::write(path.join("behavior"), "legacy-css-fonts").unwrap();
    fs::remove_file(path.join("helper.ready")).unwrap();
    assert_eq!(pool.start(id, runtime.clone()).unwrap().status, "running");
    assert_eq!(pool.stop(id).status, "stopped");
    helper_reaped(&path);

    let mut runtime = runtime;
    runtime.fingerprint.as_mut().unwrap().font_families = Some(vec![]);
    fs::remove_file(path.join("helper.ready")).unwrap();
    assert!(pool.start(id, runtime.clone()).is_err());
    assert_eq!(pool.status(id).status, "stopped");
    helper_reaped(&path);
    fs::remove_file(path.join("behavior")).unwrap();
    fs::remove_file(path.join("helper.ready")).unwrap();
    assert_eq!(pool.start(id, runtime).unwrap().status, "running");
    pool.stop(id);
}

#[test]
fn profile_settings_reject_unsupported_and_malformed_inputs() {
    use serde_json::json;
    for fingerprint in [
        json!({"schema_version": 2}),
        json!({"schema_version": 1, "languages": []}),
        json!({"schema_version": 1, "languages": ["en-US\r\nother: injected"]}),
        json!({"schema_version": 1, "timezone": "../etc/localtime"}),
        json!({"schema_version": 1, "timezone": "Invalid/Missing"}),
        json!({"schema_version": 1, "webrtc_policy": "proxy_only"}),
        json!({"schema_version": 1, "webrtc_policy": "unknown"}),
        json!({"schema_version": 1, "user_agent": {
            "platform": "Android", "product_version":"1.2.0", "chromium_major":159 }}),
        json!({"schema_version": 1, "user_agent": {
            "platform": "macOS", "product_version":"1.2.0", "chromium_major":158 }}),
        json!({"schema_version": 1, "user_agent": {
            "platform": "macOS", "product_version":"1.2.0\r\nHeader: injected", "chromium_major":159 }}),
        json!({"schema_version": 1, "font_families": [""]}),
        json!({"schema_version": 1, "font_families": ["Menlo\nMonaco"]}),
        json!({"schema_version": 1, "unknown": true}),
    ] {
        let parsed = serde_json::from_value::<Runtime>(json!({"fingerprint": fingerprint}));
        assert!(parsed
            .and_then(|r| r.validate().map_err(serde_json::Error::io))
            .is_err());
    }
}

#[test]
fn timezone_fingerprint_is_accepted_on_every_supported_platform() {
    use serde_json::json;
    for zone in ["UTC", "America/Toronto", "Asia/Tokyo", "Europe/Paris"] {
        let parsed = serde_json::from_value::<Runtime>(json!({
            "fingerprint": {"schema_version": 1, "timezone": zone},
        }))
        .unwrap();
        assert!(parsed.validate().is_ok(), "canonical zone rejected: {zone}");
        assert!(vanta_daemon::profiles::supported_timezone(zone));
    }
    for zone in [
        "",
        "Invalid/Missing",
        "../etc/localtime",
        "America//Toronto",
        "America/Toronto/",
        "A",
    ] {
        assert!(
            !vanta_daemon::profiles::supported_timezone(zone),
            "malformed zone accepted: {zone}"
        );
    }
    if !cfg!(target_os = "macos") {
        // The macOS path is a case-insensitive zoneinfo lookup of installed
        // system links; the portable list holds canonical identifiers only.
        assert!(!vanta_daemon::profiles::supported_timezone("US/Eastern"));
        assert!(!vanta_daemon::profiles::supported_timezone(
            "america/toronto"
        ));
    }
}
#[cfg(unix)]
#[test]
fn directory_rejects_links_and_shared_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(private_dir(&target).is_err());
    let link = dir.path().join("link");
    symlink(&target, &link).unwrap();
    assert!(private_dir(&link).is_err());
}
