use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
use vanta_core::SecureStorageProvider;
use vanta_daemon::{
    credentials::Vault,
    ipc::{serve, Host},
    platform,
    profiles::{Mode, Profiles, Runtime, MAX_RUNTIME},
    sdk::Sdk,
};

fn ipc_dir() -> io::Result<PathBuf> {
    let root = match env::var_os("VANTA_IPC_DIR") {
        Some(path) => PathBuf::from(path),
        None if cfg!(windows) => {
            PathBuf::from(env::var_os("APPDATA").ok_or_else(platform::denied)?).join("Vanta/ipc")
        }
        None => PathBuf::from(env::var_os("HOME").ok_or_else(platform::denied)?)
            .join("Library/Application Support/Vanta/ipc"),
    };
    if !root.is_absolute() {
        return Err(platform::denied());
    }
    fs::create_dir_all(root.parent().ok_or_else(platform::denied)?)?;
    platform::private_dir(&root)?;
    Ok(root)
}

fn browser() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("VANTA_BROWSER_BIN") {
        return Ok(path.into());
    }
    let exe = env::current_exe()?;
    let relative = if cfg!(windows) {
        "kernel/chrome.exe"
    } else {
        "kernel/Chromium.app/Contents/MacOS/Chromium"
    };
    Ok(exe.parent().ok_or_else(platform::denied)?.join(relative))
}

fn lock(root: &Path) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("daemon.lock"))?;
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

async fn shutdown(owned: bool) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    if owned {
        std::thread::spawn(move || {
            let mut b = [0; 1];
            let _ = io::stdin().read(&mut b);
            let _ = tx.send(());
        });
    }
    #[cfg(unix)]
    let terminate = async {
        let mut sig = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM");
        sig.recv().await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {_=tokio::signal::ctrl_c()=>(),_=terminate=>(),_=rx,if owned=>()}
}

async fn run() -> io::Result<()> {
    #[cfg(unix)]
    if env::args().nth(1).as_deref() == Some("--guard-browser-group") {
        return platform::guard_browser_group();
    }
    let root = ipc_dir()?;
    let mut args = env::args().skip(1);
    let cmd = args.next();
    let vault = Arc::new(Vault::new(&root)?);
    if matches!(cmd.as_deref(), Some("set-runtime" | "clear-runtime")) {
        let id = args
            .next()
            .and_then(|s| Uuid::parse_str(&s).ok())
            .filter(|id| !id.is_nil())
            .ok_or_else(platform::denied)?;
        if args.next().is_some() {
            return Err(platform::denied());
        }
        if cmd.as_deref() == Some("clear-runtime") {
            return vault
                .delete_secret(format!("local-profile/{id}"))
                .map_err(io::Error::other);
        }
        let mut bytes = vec![];
        io::stdin()
            .take(MAX_RUNTIME as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_RUNTIME {
            return Err(platform::denied());
        }
        let runtime: Runtime = serde_json::from_slice(&bytes)?;
        runtime.validate()?;
        return vault
            .set_secret(format!("local-profile/{id}"), bytes)
            .map_err(io::Error::other);
    }
    let owned = cmd.as_deref() == Some("--parent-stdio");
    if (!owned && cmd.is_some()) || args.next().is_some() {
        return Err(platform::denied());
    }
    let _lock = lock(&root)?;
    let mode = match env::var("VANTA_BROWSER_MODE").as_deref() {
        Ok("stock") => Mode::Stock,
        Ok("custom") | Err(env::VarError::NotPresent) => Mode::Custom,
        _ => return Err(platform::denied()),
    };
    let sdk = Sdk::open(&root, vault.clone()).await?;
    let catalog = vanta_daemon::catalog::Catalog::new(sdk.api_origin(), sdk.api_ca())
        .map_err(io::Error::other)?;
    let profiles = Arc::new(
        Profiles::new(
            root.join("local-profiles"),
            browser()?,
            mode,
            env::current_exe()?,
        )?
        .with_bookmarks(sdk.bookmarks()),
    );
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(io::Error::other)?;
    platform::atomic_write(&root.join("daemon.key"), &key)?;
    serve(
        root,
        key,
        Arc::new(Host {
            profiles,
            vault,
            sdk,
            catalog,
        }),
        shutdown(owned),
    )
    .await
}
#[tokio::main(worker_threads = 2)]
async fn main() -> std::process::ExitCode {
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "Vanta daemon could not complete the operation ({:?})",
                e.kind()
            );
            std::process::ExitCode::FAILURE
        }
    }
}
