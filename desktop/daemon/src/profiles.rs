use crate::{
    bookmarks::{BookmarkHost, MAX_FRAME},
    diagnostics::{self, Summary},
    extensions::{self, ExtensionSource, StagedExtension},
    platform::{atomic_write, browser_environment, private_dir, window_ready},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const START_LIMIT: Duration = Duration::from_secs(10);
pub const MAX_RUNTIME: usize = 64 * 1024;
const CHROMIUM_MAJOR: u32 = 159;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Runtime {
    pub proxy: Option<Proxy>,
    pub fingerprint: Option<ProfilePreferences>,
    pub access_token: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilePreferences {
    pub schema_version: u32,
    pub languages: Option<Vec<String>>,
    pub timezone: Option<String>,
    pub webrtc_policy: Option<WebRtcPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<UserAgentIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_families: Option<Vec<String>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UserAgentIdentity {
    pub product_version: String,
    pub platform: String,
    pub chromium_major: u32,
}

impl UserAgentIdentity {
    fn validate(&self) -> bool {
        let platform_matches = (cfg!(target_os = "macos") && self.platform == "macOS")
            || (cfg!(target_os = "windows") && self.platform == "Windows");
        let components = self.product_version.split('.');
        platform_matches
            && self.chromium_major == CHROMIUM_MAJOR
            && self.product_version.len() <= 32
            && components.clone().count() <= 4
            && components.into_iter().all(|part| {
                !part.is_empty()
                    && (part == "0" || !part.starts_with('0'))
                    && part.bytes().all(|c| c.is_ascii_digit())
                    && part.parse::<u32>().is_ok()
            })
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WebRtcPolicy {
    Default,
    ProxyOnly,
    Disabled,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proxy {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid profile configuration")
}

fn language_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    parts.next().is_some_and(|primary| {
        (2..=8).contains(&primary.len()) && primary.bytes().all(|c| c.is_ascii_alphabetic())
    }) && tag.len() <= 35
        && parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_alphanumeric())
        })
}

fn iana_zones() -> &'static HashSet<&'static str> {
    static ZONES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    ZONES.get_or_init(|| {
        include_str!("iana_zones.txt")
            .lines()
            .filter(|zone| !zone.is_empty())
            .collect()
    })
}

pub fn supported_timezone(zone: &str) -> bool {
    let shape = (zone == "UTC" || zone.contains('/'))
        && zone.len() <= 64
        && zone.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'+' | b'-'))
        });
    if !shape {
        return false;
    }
    if cfg!(target_os = "macos") {
        return Path::new("/usr/share/zoneinfo").join(zone).is_file();
    }
    // Windows has no zoneinfo directory; the kernel validates against the ICU
    // tzdata copy shipped in the build, and the daemon gates the same canonical
    // identifiers here so a rejected name never reaches a running profile.
    iana_zones().contains(zone)
}

impl Runtime {
    fn requires_webrtc_policy(&self) -> bool {
        matches!(
            self.fingerprint.as_ref().and_then(|p| p.webrtc_policy),
            Some(WebRtcPolicy::ProxyOnly | WebRtcPolicy::Disabled)
        )
    }

    pub fn validate(&self) -> io::Result<()> {
        if serde_json::to_vec(self)?.len() > MAX_RUNTIME {
            return Err(invalid());
        }
        if let Some(p) = &self.proxy {
            let hostname = !p.host.is_empty()
                && p.host.len() <= 253
                && p.host.split('.').all(|s| {
                    !s.is_empty()
                        && s.len() <= 63
                        && !s.starts_with('-')
                        && !s.ends_with('-')
                        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                });
            if (!hostname && p.host.parse::<std::net::Ipv6Addr>().is_err())
                || !matches!(p.scheme.as_str(), "http" | "https" | "socks5")
                || p.port == 0
                || p.username.is_some() != p.password.is_some()
            {
                return Err(invalid());
            }
            if p.scheme == "socks5" && p.username.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "kernel lacks SOCKS5 password negotiation",
                ));
            }
        }
        if let Some(config) = &self.fingerprint {
            if config.schema_version != 1
                || config.user_agent.as_ref().is_some_and(|ua| !ua.validate())
                || config.font_families.as_ref().is_some_and(|families| {
                    families.len() > 64
                        || !families.iter().all(|family| {
                            family.len() <= 128
                                && !family.trim().is_empty()
                                && family.chars().all(|c| !c.is_control())
                        })
                })
                || config.languages.as_ref().is_some_and(|tags| {
                    tags.is_empty() || tags.len() > 8 || !tags.iter().all(|tag| language_tag(tag))
                })
                || config
                    .timezone
                    .as_ref()
                    .is_some_and(|zone| !supported_timezone(zone))
                || matches!(config.webrtc_policy, Some(WebRtcPolicy::ProxyOnly))
                    && self.proxy.is_none()
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Mode {
    Custom,
    Stock,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessState {
    pub profile_id: Uuid,
    pub status: &'static str,
    pub generation: Option<Uuid>,
    pub pid: Option<u32>,
    pub ready_ms: Option<u64>,
}
impl ProcessState {
    fn stopped(id: Uuid) -> Self {
        Self {
            profile_id: id,
            status: "stopped",
            generation: None,
            pid: None,
            ready_ms: None,
        }
    }
}

struct Running {
    child: std::process::Child,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
    #[cfg(unix)]
    group: crate::platform::BrowserGroup,
    state: ProcessState,
    account_requested: Arc<std::sync::atomic::AtomicBool>,
}
impl Running {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if self.alive() {
            // Let the browser flush its profile. Force remaining helpers after the grace period.
            #[cfg(windows)]
            crate::platform::win::close_windows(self.child.id());
            #[cfg(unix)]
            unsafe {
                libc::kill(self.child.id() as i32, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(800);
            while self.alive() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(15));
            }
        }
        #[cfg(unix)]
        self.group.close();
        #[cfg(windows)]
        crate::platform::win::terminate_job(&self.job);
        let _ = self.child.wait();
    }
}

type Slot = Arc<Mutex<Option<Running>>>;

pub struct Profiles {
    root: PathBuf,
    binary: PathBuf,
    mode: Mode,
    #[cfg(unix)]
    supervisor: PathBuf,
    slots: Mutex<HashMap<Uuid, Slot>>,
    owners: Mutex<()>,
    bookmarks: Option<BookmarkHost>,
}
impl Profiles {
    pub fn new(
        root: PathBuf,
        binary: PathBuf,
        mode: Mode,
        _supervisor: PathBuf,
    ) -> io::Result<Self> {
        private_dir(&root)?;
        // Chromium resolves the profile path before matching a proxy challenge.
        // Pass the same physical path when the IPC directory uses a macOS alias.
        #[cfg(unix)]
        let root = root.canonicalize()?;
        if !binary.is_absolute() {
            return Err(invalid());
        }
        Ok(Self {
            root,
            binary,
            mode,
            #[cfg(unix)]
            supervisor: _supervisor,
            slots: Mutex::default(),
            owners: Mutex::default(),
            bookmarks: None,
        })
    }
    pub fn with_bookmarks(mut self, bookmarks: BookmarkHost) -> Self {
        self.bookmarks = Some(bookmarks);
        self
    }
    fn slot(&self, id: Uuid) -> Slot {
        self.slots.lock().unwrap().entry(id).or_default().clone()
    }
    pub fn has_local_directory(&self, id: Uuid) -> bool {
        self.root.join(id.to_string()).is_dir()
    }
    fn recorded_owner(&self, id: Uuid) -> io::Result<Option<Uuid>> {
        let path = self.root.join(id.to_string()).join("vanta-cloud-owner");
        match fs::read_to_string(path) {
            Ok(value) => Uuid::parse_str(&value).map(Some).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub fn allow_profile(&self, id: Uuid, account: Option<Uuid>, claim: bool) -> io::Result<()> {
        let _owners = self.owners.lock().unwrap();
        if let Some(owner) = self.recorded_owner(id)? {
            return if Some(owner) == account {
                Ok(())
            } else {
                Err(crate::platform::denied())
            };
        }
        if claim {
            let owner = account.ok_or_else(crate::platform::denied)?;
            let directory = self.root.join(id.to_string());
            private_dir(&directory)?;
            atomic_write(
                &directory.join("vanta-cloud-owner"),
                owner.to_string().as_bytes(),
            )?;
        }
        Ok(())
    }
    pub fn stage_extension(
        &self,
        id: Uuid,
        source: &ExtensionSource,
    ) -> io::Result<StagedExtension> {
        extensions::stage(&self.root, id, source)
    }
    pub(crate) fn diagnostic_summary(&self, account: Option<Uuid>) -> io::Result<Summary> {
        let mut summary = Summary::default();
        let _owners = self.owners.lock().unwrap();
        for entry in self.root.read_dir()? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| Uuid::parse_str(name).ok()) else {
                continue;
            };
            let profile = entry.path();
            if id.is_nil()
                || name != id.to_string().as_str()
                || !diagnostics::is_directory(&profile)?
            {
                continue;
            }
            if self
                .recorded_owner(id)?
                .is_some_and(|owner| Some(owner) != account)
            {
                continue;
            }
            let database = profile.join("Crashpad");
            if diagnostics::is_directory(&database)? {
                summary.collect(&database)?;
            }
        }
        Ok(summary)
    }
    pub fn take_account_request(&self) -> bool {
        self.slots.lock().unwrap().values().any(|slot| {
            slot.try_lock().is_ok_and(|mut guard| {
                guard.as_mut().is_some_and(|r| {
                    r.alive()
                        && r.account_requested
                            .swap(false, std::sync::atomic::Ordering::AcqRel)
                })
            })
        })
    }
    pub fn reap(&self) {
        self.slots.lock().unwrap().retain(|_, slot| {
            if let Ok(mut guard) = slot.try_lock() {
                if guard.as_mut().is_some_and(|r| !r.alive()) {
                    guard.take();
                }
                guard.is_some() || Arc::strong_count(slot) > 1
            } else {
                true
            }
        });
    }
    pub fn stop_inactive_cloud(&self, account: Option<Uuid>) {
        self.slots.lock().unwrap().iter().for_each(|(id, slot)| {
            let Ok(mut running) = slot.try_lock() else {
                return;
            };
            if running.is_some()
                && matches!(self.recorded_owner(*id), Ok(Some(owner)) if Some(owner) != account)
            {
                running.take();
            }
        });
    }
    pub fn stop(&self, id: Uuid) -> ProcessState {
        self.slot(id).lock().unwrap().take();
        ProcessState::stopped(id)
    }
    pub fn status(&self, id: Uuid) -> ProcessState {
        let slot = self.slot(id);
        let mut guard = slot.lock().unwrap();
        if let Some(r) = guard.as_mut() {
            if r.alive() {
                return r.state.clone();
            }
        }
        guard.take();
        ProcessState::stopped(id)
    }
    pub fn start(&self, id: Uuid, mut runtime: Runtime) -> io::Result<ProcessState> {
        let started = Instant::now();
        let slot = self.slot(id);
        let mut guard = slot.lock().unwrap();
        if let Some(r) = guard.as_mut() {
            if r.alive() {
                return Ok(r.state.clone());
            }
        }
        guard.take();
        runtime.validate()?;
        if let Some(proxy) = &mut runtime.proxy {
            proxy.host = match proxy.host.parse::<std::net::Ipv6Addr>() {
                Ok(ip) => ip.to_string(),
                Err(_) => proxy.host.to_ascii_lowercase(),
            };
        }
        let directory = self.root.join(id.to_string());
        private_dir(&directory)?;
        let welcome = directory.join("vanta-first-window");
        let first_custom = self.mode == Mode::Custom && !welcome.try_exists()?;
        write_proxy_preferences(&directory, &runtime, self.mode)?;
        let generation = Uuid::new_v4();
        let mut cmd = Command::new(&self.binary);
        browser_environment(&mut cmd);
        cmd.arg(format!("--user-data-dir={}", directory.display()))
            .args(["--no-first-run", "--no-default-browser-check"])
            .stderr(Stdio::null());
        match self.mode {
            Mode::Stock => {
                cmd.arg("about:blank")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null());
            }
            Mode::Custom => {
                let crashpad = directory.join("Crashpad");
                private_dir(&crashpad)?;
                cmd.env("BREAKPAD_DUMP_LOCATION", crashpad)
                    .arg(format!("--vanta-launch-id={generation}"))
                    .arg(if first_custom {
                        "chrome://account/"
                    } else {
                        "about:blank"
                    })
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped());
                // Windows cannot wrap the browser in a shell launcher like the
                // macOS tests do: the bootstrap hello must carry the child's
                // own pid, which a .cmd wrapper would break. The daemon appends
                // the same test flags the macOS wrapper injects.
                #[cfg(windows)]
                if let Ok(extra) = std::env::var("VANTA_TEST_BROWSER_ARGS") {
                    let values: Vec<String> = serde_json::from_str(&extra)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                    cmd.args(values);
                }
            }
        }
        #[cfg(windows)]
        let (child, job) = crate::platform::win::spawn_in_job(&mut cmd)?;
        #[cfg(unix)]
        let (child, group) = crate::platform::BrowserGroup::launch(&self.supervisor, &mut cmd)?;
        let pid = child.id();
        let mut process = Running {
            child,
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            group,
            account_requested: Arc::default(),
            state: ProcessState {
                profile_id: id,
                status: "running",
                generation: Some(generation),
                pid: Some(pid),
                ready_ms: None,
            },
        };
        let deadline = started + START_LIMIT;
        if self.mode == Mode::Custom {
            let mut stdin = process.child.stdin.take().ok_or_else(invalid)?;
            let stdout = process.child.stdout.take().ok_or_else(invalid)?;
            let (tx, rx) = mpsc::sync_channel(1);
            let account_requested = process.account_requested.clone();
            let bookmarks = self.bookmarks.clone();
            let profile_dir = directory.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let result = bootstrap(
                    &mut stdin,
                    &mut reader,
                    id,
                    generation,
                    pid,
                    runtime,
                    bookmarks.is_some(),
                );
                let negotiated = result.as_ref().copied().unwrap_or(false);
                let ready = result.is_ok();
                if tx.send(result.map(|_| ())).is_ok() && ready {
                    let events = if negotiated {
                        bookmarks.map(|host| host.connect(id, profile_dir, stdin))
                    } else {
                        drop(stdin);
                        None
                    };
                    let event = json!({"account":generation,"pid":pid});
                    let limit = if events.is_some() { MAX_FRAME } else { 1024 };
                    while let Ok(mut value) = frame(&mut reader, limit) {
                        if value == event {
                            account_requested.store(true, std::sync::atomic::Ordering::Release);
                            continue;
                        }
                        let Some(events) = &events else { break };
                        if value["generation"] != json!(generation) || value["pid"] != pid {
                            break;
                        }
                        let Ok(bookmark) = serde_json::from_value(value["bookmark"].take()) else {
                            break;
                        };
                        if events.blocking_send(bookmark).is_err() {
                            break;
                        }
                    }
                }
            });
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "kernel bootstrap timeout")
                })??;
        } else {
            while !window_ready(pid) {
                if !process.alive() {
                    return Err(io::Error::other("browser exited during startup"));
                }
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(Duration::from_millis(15));
            }
        }
        if Instant::now() > deadline || !process.alive() {
            return Err(io::Error::other("browser not ready"));
        }
        if first_custom {
            atomic_write(&welcome, b"1")?;
        }
        process.state.ready_ms = Some(started.elapsed().as_millis() as u64);
        let state = process.state.clone();
        *guard = Some(process);
        Ok(state)
    }
}

// Ordinary Chrome reads its non-secret network settings from its own profile.
// Reject payloads that require the custom Browser-side authenticated consumer.
fn write_proxy_preferences(directory: &Path, runtime: &Runtime, mode: Mode) -> io::Result<()> {
    #[cfg(unix)]
    if let Ok(owner) = fs::read_link(directory.join("SingletonLock")) {
        // Chromium's process singleton identifies a live owner even after a daemon restart.
        let owner = owner.to_string_lossy();
        if let Some(pid) = owner.rsplit('-').next().and_then(|p| p.parse::<i32>().ok()) {
            if pid > 1
                && (unsafe { libc::kill(pid, 0) } == 0
                    || io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied)
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "profile already in use",
                ));
            }
        }
    }
    if mode == Mode::Stock
        && (runtime.access_token.is_some()
            || runtime.fingerprint.is_some()
            || runtime
                .proxy
                .as_ref()
                .is_some_and(|p| p.username.is_some() || p.password.is_some()))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a custom kernel is required",
        ));
    }
    let dir = directory.join("Default");
    private_dir(&dir)?;
    let path = dir.join("Preferences");
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(invalid());
    }
    let mut prefs: Value = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    let proxy = match &runtime.proxy {
        None => json!({"mode":"direct"}),
        Some(p) => {
            let host = if p.host.contains(':') {
                format!("[{}]", p.host)
            } else {
                p.host.clone()
            };
            json!({"mode":"fixed_servers","server":format!("{}://{}:{}",p.scheme,host,p.port)})
        }
    };
    prefs
        .as_object_mut()
        .ok_or_else(invalid)?
        .insert("proxy".into(), proxy);
    atomic_write(&path, &serde_json::to_vec(&prefs)?)
}

fn frame(reader: &mut impl BufRead, limit: usize) -> io::Result<Value> {
    let mut bytes = vec![];
    reader
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > limit || bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
fn bootstrap(
    input: &mut impl Write,
    reader: &mut impl BufRead,
    id: Uuid,
    generation: Uuid,
    pid: u32,
    runtime: Runtime,
    bookmarks: bool,
) -> io::Result<bool> {
    // Anonymous inherited pipes are bound to this spawn, without a discoverable secret endpoint.
    let launch = generation.to_string();
    let hello = frame(reader, 1024)?;
    if hello != json!({"hello": launch, "pid":pid}) {
        return Err(crate::platform::denied());
    }
    let mut launch_frame =
        json!({"version":1,"profileId":id,"generation":generation,"runtime":runtime});
    let mut expected = json!({"ready":launch,"pid":pid});
    if runtime.fingerprint.is_some() {
        expected["fingerprintVersion"] = json!(1);
    }
    let requires_font_policy = runtime
        .fingerprint
        .as_ref()
        .is_some_and(|profile| profile.font_families.is_some());
    for (key, required) in [
        ("webrtcPolicyVersion", runtime.requires_webrtc_policy()),
        ("cssLocalFontPolicyVersion", requires_font_policy),
    ] {
        if required {
            launch_frame[key] = json!(1);
            expected[key] = json!(1);
        }
    }
    if bookmarks {
        launch_frame["bookmarkBridgeVersion"] = json!(1);
    }
    serde_json::to_writer(&mut *input, &launch_frame)?;
    input.write_all(b"\n")?;
    input.flush()?;
    let mut ready = frame(reader, 1024)?;
    let received = ready
        .as_object_mut()
        .ok_or_else(invalid)?
        .remove("bookmarkBridgeVersion");
    let negotiated = bookmarks && received == Some(json!(1));
    if ready != expected || (received.is_some() && !negotiated) {
        return Err(crate::platform::denied());
    }
    Ok(negotiated)
}
