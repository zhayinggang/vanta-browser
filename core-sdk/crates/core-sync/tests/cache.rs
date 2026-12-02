#[path = "support/bookmarks.rs"]
#[allow(dead_code)]
mod bookmarks;
#[path = "support/device.rs"]
mod device;
#[path = "support/https.rs"]
mod https;

use bookmarks::id;
use device::{Device, ACCOUNT};
use https::{Peer, Request, WAIT};
use ring::{
    digest::{digest, SHA256},
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    task::{self, JoinHandle},
    time::{sleep, timeout},
};
use uuid::Uuid;
use vanta_core::*;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const PROFILES: &str = "/api/v1/profiles";
const EXTENSIONS: &str = "/api/v1/extensions";
const OBJECT: &str = "/private/object.crx?signed=fixture-private-link";
const PASSWORD: &str = "fixture-proxy-password-never-persist";
const USERNAME: &str = "fixture-proxy-user-never-persist";
const FINGERPRINT: &str = "fixture-fingerprint-runtime-never-persist";

fn profile_id() -> Uuid {
    id(811)
}

fn profile(name: &str, has_proxy: bool) -> Value {
    json!({
        "id": profile_id(), "name": name, "fingerprint_json": {"schema_version": 1, "marker": FINGERPRINT},
        "bookmark_sync_mode": "profile_isolated", "has_proxy": has_proxy, "updated_at": "2026-12-02T12:00:00Z",
    })
}

fn proxy() -> ProxyConfig {
    ProxyConfig {
        scheme: ProxyScheme::Socks5,
        host: "proxy.example.test".into(),
        port: 1080,
        username: Some(USERNAME.into()),
        password: Some(PASSWORD.into()),
    }
}

fn request_profile(
    profile: Option<Uuid>,
    name: &str,
    proxy: Option<ProxyConfig>,
) -> UpsertProfileReq {
    UpsertProfileReq {
        id: profile.map(|id| id.to_string()),
        name: name.into(),
        bookmark_sync_mode: BookmarkSyncMode::ProfileIsolated,
        fingerprint_json: json!({"schema_version":1,"marker":FINGERPRINT}).to_string(),
        proxy,
    }
}

async fn signed_in(peer: &mut Peer, device: &Device) -> Arc<CoreClient> {
    let client = device.open(peer, true).await;
    device.login(peer, &client, ACCOUNT, "a").await;
    client
}

fn assert_bearer(request: Request, token: &str) -> Request {
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {token}").as_str())
    );
    request
}

async fn join<T>(task: JoinHandle<T>) -> T {
    timeout(WAIT, task)
        .await
        .expect("SDK job did not complete")
        .unwrap()
}

fn list(client: &Arc<CoreClient>) -> JoinHandle<Result<Vec<ProfileSummary>, SdkError>> {
    let module = client.clone().profiles();
    task::spawn(async move { module.list_profiles().await })
}

fn runtime(client: &Arc<CoreClient>) -> JoinHandle<Result<ProfileRuntimeConfig, SdkError>> {
    let module = client.clone().profiles();
    task::spawn(async move { module.get_profile_payload(profile_id().to_string()).await })
}

async fn serve_summary(peer: &mut Peer, name: &str, token: &str) {
    let mut row = profile(name, true);
    row["proxy"] = serde_json::to_value(proxy()).unwrap();
    assert_bearer(peer.request("GET", PROFILES).await, token).respond(200, json!([row]));
}

async fn logout(peer: &mut Peer, client: &Arc<CoreClient>, clear: bool) {
    let auth = client.clone().auth();
    let sign_out = task::spawn(async move { auth.logout(clear).await });
    assert_bearer(peer.expect("/api/v1/auth/logout").await, "a").respond(204, Value::Null);
    join(sign_out).await.unwrap();
}

fn files(root: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                all.extend(files(&entry.path()));
            } else {
                all.push(entry.path());
            }
        }
    }
    all
}

fn assert_no_secrets_on_disk(device: &Device) {
    let root = Path::new(&device.config.database_path).parent().unwrap();
    for path in files(root) {
        let bytes = fs::read(path).unwrap();
        for secret in [PASSWORD, USERNAME, FINGERPRINT, "fixture-private-link"] {
            assert!(!bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()));
        }
    }
}

#[tokio::test]
async fn profile_summary_is_cached_across_restart_but_runtime_credentials_are_live_only() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let catalogue = list(&client);
    serve_summary(&mut peer, "Private environment", "a").await;
    let summary = join(catalogue).await.unwrap();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].name, "Private environment");

    let payload = runtime(&client);
    let url = format!("{PROFILES}/{}/runtime", profile_id());
    let request = assert_bearer(peer.request("GET", &url).await, "a");
    assert_eq!(
        request.headers.get("cache-control").map(String::as_str),
        Some("no-store")
    );
    request.respond(
        200,
        json!({"profile": profile("Private environment", true), "proxy": proxy()}),
    );
    let payload = join(payload).await.unwrap();
    assert_eq!(payload.profile, summary[0]);
    assert_eq!(payload.proxy.unwrap().password.as_deref(), Some(PASSWORD));
    assert!(payload.fingerprint_json.contains(FINGERPRINT));
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();

    let client = device.open(&peer, false).await;
    assert_eq!(
        client.clone().profiles().list_profiles().await.unwrap(),
        summary
    );
    assert!(matches!(
        join(runtime(&client)).await,
        Err(SdkError::NetworkOffline)
    ));
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn environment_creation_and_replacement_use_the_typed_wire_and_update_safe_cache_after_ack() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let module = client.clone().profiles();
    let created = task::spawn(async move {
        module
            .save_profile(request_profile(None, "Created", Some(proxy())))
            .await
    });
    let request = assert_bearer(peer.expect(PROFILES).await, "a");
    assert_eq!(
        request.body,
        json!({
            "name":"Created","fingerprint_json":{"schema_version":1,"marker":FINGERPRINT},
            "bookmark_sync_mode":"profile_isolated","proxy":proxy(),
        })
    );
    request.respond(201, profile("Created", true));
    assert_eq!(join(created).await.unwrap().id, profile_id().to_string());

    let module = client.clone().profiles();
    let refused = task::spawn(async move {
        module
            .save_profile(request_profile(Some(profile_id()), "Rejected", None))
            .await
    });
    let edit = format!("{PROFILES}/{}", profile_id());
    let request = assert_bearer(peer.request("PUT", &edit).await, "a");
    assert!(request.body.as_object().unwrap().contains_key("proxy"));
    assert_eq!(request.body["proxy"], Value::Null);
    request.respond(503, json!({"code":"unavailable","message":PASSWORD}));
    assert_eq!(join(refused).await, Err(SdkError::Unavailable));

    client.notify_network_changed(false).unwrap();
    assert_eq!(
        client.clone().profiles().list_profiles().await.unwrap()[0].name,
        "Created"
    );
    client.notify_network_changed(true).unwrap();
    let module = client.clone().profiles();
    let updated = task::spawn(async move {
        module
            .save_profile(request_profile(Some(profile_id()), "Replaced", None))
            .await
    });
    assert_bearer(peer.request("PUT", &edit).await, "a").respond(200, profile("Replaced", false));
    assert_eq!(join(updated).await.unwrap().name, "Replaced");
    client.notify_network_changed(false).unwrap();
    assert_eq!(
        client.clone().profiles().list_profiles().await.unwrap()[0].name,
        "Replaced"
    );
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn profile_cache_cannot_override_denial_and_in_flight_runtime_is_invalidated_on_switch() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let pending = list(&client);
    serve_summary(&mut peer, "A only", "a").await;
    assert_eq!(join(pending).await.unwrap()[0].name, "A only");

    let denied = list(&client);
    assert_bearer(peer.request("GET", PROFILES).await, "a")
        .respond(403, json!({"code":"forbidden"}));
    assert_eq!(join(denied).await, Err(SdkError::Forbidden));
    let late = runtime(&client);
    let request = assert_bearer(
        peer.request("GET", &format!("{PROFILES}/{}/runtime", profile_id()))
            .await,
        "a",
    );
    logout(&mut peer, &client, false).await;
    device.login(&mut peer, &client, ACCOUNT + 1, "b").await;
    request.respond(
        200,
        json!({"profile":profile("A only", true),"proxy":proxy()}),
    );
    assert!(matches!(join(late).await, Err(SdkError::Unauthorized)));
    client.notify_network_changed(false).unwrap();
    assert_eq!(
        client.clone().profiles().list_profiles().await,
        Err(SdkError::NetworkOffline)
    );
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();
}

struct Signer {
    key: EcdsaKeyPair,
    spki: Vec<u8>,
    id: String,
}

struct Package {
    bytes: Vec<u8>,
    hash: String,
}

fn varint(dst: &mut Vec<u8>, mut number: u32) {
    while number > 127 {
        dst.push(number as u8 | 128);
        number >>= 7;
    }
    dst.push(number as u8);
}

fn field(dst: &mut Vec<u8>, tag: u32, value: &[u8]) {
    varint(dst, tag << 3 | 2);
    varint(dst, value.len() as u32);
    dst.extend_from_slice(value);
}

impl Signer {
    fn new() -> Self {
        let random = SystemRandom::new();
        let secret =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, secret.as_ref(), &random)
                .unwrap();
        // DER SubjectPublicKeyInfo for id-ecPublicKey with the P-256 parameters.
        let mut spki = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        spki.extend_from_slice(key.public_key().as_ref());
        let id: String = digest(&SHA256, &spki).as_ref()[..16]
            .iter()
            .flat_map(|byte| {
                [
                    char::from(b'a' + (byte >> 4)),
                    char::from(b'a' + (byte & 15)),
                ]
            })
            .collect();
        Self { key, spki, id }
    }

    fn build(&self, version: &str, manifest_version: u32, break_signature: bool) -> Package {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "manifest.json",
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(json!({"name":"Fixture extension","version":version,"manifest_version":manifest_version}).to_string().as_bytes()).unwrap();
        let archive = zip.finish().unwrap().into_inner();
        let mut signed_data = Vec::new();
        field(
            &mut signed_data,
            1,
            &digest(&SHA256, &self.spki).as_ref()[..16],
        );
        let mut message = b"CRX3 SignedData\0".to_vec();
        message.extend_from_slice(&(signed_data.len() as u32).to_le_bytes());
        message.extend_from_slice(&signed_data);
        message.extend_from_slice(&archive);
        let mut signature = self
            .key
            .sign(&SystemRandom::new(), &message)
            .unwrap()
            .as_ref()
            .to_vec();
        if break_signature {
            let last = signature.len() - 1;
            signature[last] ^= 0x80;
        }
        let mut proof = Vec::new();
        field(&mut proof, 1, &self.spki);
        field(&mut proof, 2, &signature);
        let mut header = Vec::new();
        field(&mut header, 3, &proof);
        field(&mut header, 10000, &signed_data);
        let mut bytes = b"Cr24\x03\0\0\0".to_vec();
        bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&archive);
        let hash = digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Package { bytes, hash }
    }
}

fn download(origin: &str, hash: &str) -> Value {
    json!({"download_url": format!("{origin}{OBJECT}"), "sha256": hash, "expires_at": "2099-01-01T00:00:00Z"})
}

fn item(
    origin: &str,
    id: &str,
    version: &str,
    hash: &str,
    assignment: u128,
    target: Option<Uuid>,
    enabled: bool,
) -> Value {
    json!({"id":bookmarks::id(assignment),"assignment":{
        "crx_id":id,"version":version, "scope":if target.is_some() {"profile"} else {"global"},
        "target_profile_id":target,"enabled":enabled,"auto_update":target.is_some(),
    }, "download":download(origin,hash)})
}

fn ensure(
    client: &Arc<CoreClient>,
    id: &str,
    version: &str,
) -> JoinHandle<Result<String, SdkError>> {
    let extensions = client.clone().extensions();
    let (id, version) = (id.to_owned(), version.to_owned());
    task::spawn(async move { extensions.ensure_crx_cached(id, version).await })
}

async fn stream_request(peer: &mut Peer, id: &str, version: &str, hash: &str) -> Request {
    let request = assert_bearer(peer.request("GET", EXTENSIONS).await, "a");
    request.respond(
        200,
        json!([item(&peer.origin, id, version, hash, 321, None, true)]),
    );
    let request = assert_bearer(
        peer.request(
            "GET",
            &format!("{EXTENSIONS}/{}/download", bookmarks::id(321)),
        )
        .await,
        "a",
    );
    request.respond(200, download(&peer.origin, hash));
    let request = peer.request("GET", OBJECT).await;
    assert!(
        request.authorization.is_none(),
        "API bearer must stay on the API"
    );
    request
}

#[tokio::test]
async fn environment_assignments_override_globals_before_filtering_disabled_items() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let extensions = client.clone().extensions();
    let listing = task::spawn(async move {
        extensions
            .list_assigned_extensions(profile_id().to_string())
            .await
    });
    let request = assert_bearer(
        peer.request("GET", &format!("{EXTENSIONS}?profile_id={}", profile_id()))
            .await,
        "a",
    );
    let hash = "1".repeat(64);
    let (a, b, c) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
    request.respond(
        200,
        json!([
            item(&peer.origin, &a, "1", &hash, 501, None, true),
            item(&peer.origin, &a, "2", &hash, 502, Some(profile_id()), false),
            item(&peer.origin, &b, "2", &hash, 503, Some(profile_id()), true),
            item(&peer.origin, &b, "1", &hash, 504, None, true),
            item(&peer.origin, &c, "1", &hash, 505, Some(id(501)), true)
        ]),
    );
    let items = join(listing).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].crx_id, b);
    assert_eq!(items[0].version, "2");
    assert!(items[0].auto_update && items[0].enabled);
    assert_eq!(items[0].scope, ExtensionScope::Profile);
    assert_eq!(items[0].target_profile_id, Some(profile_id().to_string()));
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn verified_crx_flights_deduplicate_after_caller_cancellation_and_reopen_offline() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let signer = Signer::new();
    let payload = signer.build("1.2", 3, false);
    let leader = ensure(&client, &signer.id, "1.2");
    let stream = stream_request(&mut peer, &signer.id, "1.2", &payload.hash).await;
    let one = ensure(&client, &signer.id, "1.2");
    let two = ensure(&client, &signer.id, "1.2");
    assert!(timeout(Duration::from_millis(90), peer.next())
        .await
        .is_err());
    leader.abort();
    assert!(leader.await.err().unwrap().is_cancelled());
    stream.respond_bytes(200, "application/x-chrome-extension", &payload.bytes);
    let path = join(one).await.unwrap();
    assert_eq!(join(two).await.unwrap(), path);
    assert_eq!(fs::read(&path).unwrap(), payload.bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }
    assert_no_secrets_on_disk(&device);
    let cached = ensure(&client, &signer.id, "1.2");
    assert_bearer(peer.request("GET", EXTENSIONS).await, "a").respond(
        200,
        json!([item(
            &peer.origin,
            &signer.id,
            "1.2",
            &payload.hash,
            321,
            None,
            true
        )]),
    );
    assert_eq!(join(cached).await.unwrap(), path);
    peer.idle();
    client.shutdown().await.unwrap();

    let client = device.open(&peer, false).await;
    assert_eq!(
        join(ensure(&client, &signer.id, "1.2")).await.unwrap(),
        path
    );
    fs::write(&path, b"edited local file").unwrap();
    assert_eq!(
        join(ensure(&client, &signer.id, "1.2")).await,
        Err(SdkError::CryptoError)
    );
    client.shutdown().await.unwrap();
    peer.idle();
}

#[tokio::test]
async fn hash_signature_identity_and_manifest_failures_leave_the_previous_version_intact() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let signer = Signer::new();
    let first = signer.build("1", 3, false);
    let job = ensure(&client, &signer.id, "1");
    stream_request(&mut peer, &signer.id, "1", &first.hash)
        .await
        .respond_bytes(200, "application/octet-stream", &first.bytes);
    let previous = join(job).await.unwrap();

    let valid = signer.build("2", 3, false);
    let bad_signature = signer.build("2", 3, true);
    let wrong_version = signer.build("3", 3, false);
    let mv2 = signer.build("2", 2, false);
    let unsigned_id = Signer::new().build("2", 3, false);
    for (hash, bad) in [
        ("0".repeat(64), &valid.bytes),
        (bad_signature.hash.clone(), &bad_signature.bytes),
        (wrong_version.hash.clone(), &wrong_version.bytes),
        (mv2.hash.clone(), &mv2.bytes),
        (unsigned_id.hash.clone(), &unsigned_id.bytes),
    ] {
        let job = ensure(&client, &signer.id, "2");
        stream_request(&mut peer, &signer.id, "2", &hash)
            .await
            .respond_bytes(200, "application/octet-stream", bad);
        assert_eq!(join(job).await, Err(SdkError::CryptoError));
        assert_eq!(fs::read(&previous).unwrap(), first.bytes);
        assert_eq!(
            files(Path::new(&previous).parent().unwrap()),
            vec![PathBuf::from(&previous)]
        );
    }

    let job = ensure(&client, &signer.id, "2");
    stream_request(&mut peer, &signer.id, "2", &valid.hash)
        .await
        .respond_bytes(200, "application/octet-stream", &valid.bytes);
    let current = join(job).await.unwrap();
    assert_ne!(current, previous);
    assert_eq!(fs::read(&current).unwrap(), valid.bytes);
    assert_eq!(fs::read(&previous).unwrap(), first.bytes);
    client.notify_network_changed(false).unwrap();
    assert_eq!(
        join(ensure(&client, &signer.id, "1")).await.unwrap(),
        previous
    );
    assert_eq!(
        join(ensure(&client, &signer.id, "2")).await.unwrap(),
        current
    );
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn account_change_cancels_download_and_does_not_expose_another_accounts_verified_package() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let signer = Signer::new();
    let first = signer.build("1", 3, false);
    let initial = ensure(&client, &signer.id, "1");
    stream_request(&mut peer, &signer.id, "1", &first.hash)
        .await
        .respond_bytes(200, "application/octet-stream", &first.bytes);
    let old = join(initial).await.unwrap();

    let new = signer.build("2", 3, false);
    let in_flight = ensure(&client, &signer.id, "2");
    let stream = stream_request(&mut peer, &signer.id, "2", &new.hash).await;
    logout(&mut peer, &client, false).await;
    assert_eq!(join(in_flight).await, Err(SdkError::Unauthorized));
    stream.respond_bytes(200, "application/octet-stream", &new.bytes);
    assert_eq!(
        files(Path::new(&old).parent().unwrap()),
        vec![PathBuf::from(&old)]
    );

    device.login(&mut peer, &client, ACCOUNT + 1, "b").await;
    let disallowed = ensure(&client, &signer.id, "1");
    assert_bearer(peer.request("GET", EXTENSIONS).await, "b").respond(200, json!([]));
    assert_eq!(join(disallowed).await, Err(SdkError::NotFound));
    client.notify_network_changed(false).unwrap();
    assert_eq!(
        join(ensure(&client, &signer.id, "1")).await,
        Err(SdkError::NetworkOffline)
    );
    assert_no_secrets_on_disk(&device);
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejects_expired_or_changed_download_metadata_before_fetching_bytes() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let signer = Signer::new();
    let payload = signer.build("1", 3, false);
    for (changed, error) in [
        (false, SdkError::Unavailable),
        (true, SdkError::VersionConflict),
    ] {
        let job = ensure(&client, &signer.id, "1");
        assert_bearer(peer.request("GET", EXTENSIONS).await, "a").respond(
            200,
            json!([item(
                &peer.origin,
                &signer.id,
                "1",
                &payload.hash,
                321,
                None,
                true
            )]),
        );
        let mut lease = download(&peer.origin, &payload.hash);
        if changed {
            lease["sha256"] = json!("b".repeat(64));
        } else {
            lease["expires_at"] = json!("2020-01-01T00:00:00Z");
        }
        assert_bearer(
            peer.request("GET", &format!("{EXTENSIONS}/{}/download", id(321)))
                .await,
            "a",
        )
        .respond(200, lease);
        assert_eq!(join(job).await, Err(error));
        peer.idle();
    }
    assert!(join(ensure(&client, &signer.id, "../bad")).await.is_err());
    sleep(Duration::from_millis(20)).await;
    peer.idle();
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn accepts_a_signed_pkcs1_rsa_crx3_with_the_declared_version() {
    let mut peer = Peer::new();
    let device = Device::new(&peer);
    let client = signed_in(&mut peer, &device).await;
    let id = "lgecllehjglhaloijhekmmopghkejain";
    let hash = "cbb04118df7e0e6e5c009f317858337150b21bfc43c42c90726356754e381d80";
    // Golden bundle signed with OpenSSL from a manifest-only ZIP. Only the
    // public signing proof is included in the fixture.
    let bytes = include_bytes!("support/rsa-v1.crx");
    let job = ensure(&client, id, "1.0");
    stream_request(&mut peer, id, "1.0", hash)
        .await
        .respond_bytes(200, "application/octet-stream", bytes);
    assert_eq!(fs::read(join(job).await.unwrap()).unwrap(), bytes);
    client.shutdown().await.unwrap();
}
