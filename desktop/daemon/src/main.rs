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
    diagnostics::export_database,
    ipc::serve,
    mcp, platform,
    profiles::{Mode, Runtime, MAX_RUNTIME},
    workspace::{Desktop, Sources},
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
    if env::args_os()
        .nth(1)
        .as_deref()
        .is_some_and(|arg| arg == "--guard-browser-group")
    {
        return platform::guard_browser_group();
    }
    let mut args = env::args_os().skip(1);
    let cmd = args.next();
    let cmd = cmd
        .as_deref()
        .map(|value| value.to_str().ok_or_else(platform::denied))
        .transpose()?;
    if cmd == Some("export-crashpad") {
        let database = args.next().ok_or_else(platform::denied)?;
        let output = args.next().ok_or_else(platform::denied)?;
        if args.next().is_some() {
            return Err(platform::denied());
        }
        return export_database(Path::new(&database), Path::new(&output));
    }
    let root = ipc_dir()?;
    if cmd == Some("mcp") && args.next().is_none() {
        return mcp::stdio(&root).await;
    }
    if matches!(cmd, Some("set-runtime" | "clear-runtime")) {
        let vault = Vault::new(&Sources::load(&root)?.data_root(&root)?)?;
        let id = args
            .next()
            .and_then(|s| s.to_str().and_then(|s| Uuid::parse_str(s).ok()))
            .filter(|id| !id.is_nil())
            .ok_or_else(platform::denied)?;
        if args.next().is_some() {
            return Err(platform::denied());
        }
        if cmd == Some("clear-runtime") {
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
    let owned = cmd == Some("--parent-stdio");
    if (!owned && cmd.is_some()) || args.next().is_some() {
        return Err(platform::denied());
    }
    let _lock = lock(&root)?;
    let mode = match env::var("VANTA_BROWSER_MODE").as_deref() {
        Ok("stock") => Mode::Stock,
        Ok("custom") | Err(env::VarError::NotPresent) => Mode::Custom,
        _ => return Err(platform::denied()),
    };
    let desktop = Arc::new(Desktop::open(root.clone(), browser()?, mode).await?);
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(io::Error::other)?;
    platform::atomic_write(&root.join("daemon.key"), &key)?;
    serve(root, key, desktop, shutdown(owned)).await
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
