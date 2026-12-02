#[allow(dead_code)]
#[path = "../crates/core-sync/tests/support/https.rs"]
mod https;

use https::{Peer, WAIT};
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const DEVICE: &str = "10000000-0000-4000-8000-000000000001";

struct Smoke(Child);

impl Drop for Smoke {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn token_pair(access: &str, refresh: &str, expires_in: i64) -> Value {
    json!({
        "user_id": "30000000-0000-4000-8000-000000000001",
        "session_id": "40000000-0000-4000-8000-000000000001",
        "token_type": "Bearer",
        "access_token": access,
        "refresh_token": refresh,
        "expires_in": expires_in,
        "refresh_expires_in": 2592000
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let binary = std::env::args_os()
        .nth(1)
        .expect("path to the linked C smoke test");
    let mut peer = Peer::new();
    let dir = tempfile::tempdir().unwrap();
    let config = json!({
        "api_origin": peer.origin,
        "database_path": dir.path().join("ffi.sqlite").to_str().unwrap(),
        "device_id": DEVICE,
        "root_certificate_pem": std::str::from_utf8(&peer.certificate).unwrap()
    });
    let mut smoke = Smoke(
        Command::new(binary)
            .stdin(Stdio::piped())
            .spawn()
            .expect("start the C smoke test"),
    );
    smoke
        .0
        .stdin
        .take()
        .expect("C smoke test config pipe")
        .write_all(config.to_string().as_bytes())
        .expect("write C smoke test config");

    let login = peer.expect("/api/v1/auth/login").await;
    let platform = if cfg!(windows) { "windows" } else { "macos" };
    assert_eq!(
        login.body,
        json!({
            "method": "password", "account": "ffi-user", "password": "ffi-password",
            "device": {"device_id": DEVICE, "platform": platform}
        })
    );
    login.respond(200, token_pair("ffi-access-1", "ffi-refresh-1", 5));

    let refresh = peer.expect("/api/v1/auth/refresh").await;
    assert_eq!(refresh.body, json!({"refresh_token": "ffi-refresh-1"}));
    assert!(refresh.authorization.is_none());
    refresh.respond(200, token_pair("ffi-access-2", "ffi-refresh-2", 3600));

    let logout = peer.expect("/api/v1/auth/logout").await;
    assert_eq!(logout.authorization.as_deref(), Some("Bearer ffi-access-2"));
    assert!(logout.body.is_null());
    logout.respond(204, Value::Null);

    let status = timeout(WAIT, async {
        loop {
            if let Some(status) = smoke.0.try_wait().unwrap() {
                return status;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the C smoke test did not finish");
    assert!(status.success(), "the C smoke test exited with {status}");
    peer.idle();
}
