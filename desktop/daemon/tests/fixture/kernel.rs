// Tiny native child used to exercise the inherited-pipe protocol on both platforms.
use std::{
    fs,
    io::{self, BufRead, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--helper") {
        let lock = fs::File::create(&args[2]).unwrap();
        lock.lock().unwrap();
        fs::write(&args[3], b"ready").unwrap();
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }
    let arg = |prefix: &str| args.iter().find_map(|s| s.strip_prefix(prefix)).unwrap();
    let id = arg("--vanta-launch-id=");
    let dir = PathBuf::from(arg("--user-data-dir="));
    #[cfg(unix)]
    assert_eq!(dir, dir.canonicalize().unwrap());
    let mode = fs::read_to_string(dir.join("behavior")).unwrap_or_default();
    if mode == "exit" {
        return;
    }
    let pid = std::process::id();
    let hello = if mode == "wrong" { "wrong" } else { id };
    let hello_pid = if mode == "wrong-pid" { 0 } else { pid };
    println!("{{\"hello\":\"{hello}\",\"pid\":{hello_pid}}}");
    io::stdout().flush().unwrap();
    let mut runtime = String::new();
    io::stdin().lock().read_line(&mut runtime).unwrap();
    if runtime.is_empty() {
        return;
    }
    assert!(runtime.contains(id));
    for marker in ["fixture-secret", "fixture-private-token", "fr-CA"] {
        assert!(!args.iter().any(|s| s.contains(marker)));
    }
    assert!(std::env::var_os("VANTA_TEST_SECRET").is_none());
    if runtime.contains("fixture-secret") {
        assert!(runtime.contains("fixture-private-token") && runtime.contains("fr-CA"));
        fs::write(dir.join("private-config-received"), b"ok").unwrap();
    }
    let _helper = Command::new(std::env::current_exe().unwrap())
        .arg("--helper")
        .arg(dir.join("helper.lock"))
        .arg(dir.join("helper.ready"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !dir.join("helper.ready").exists() {
        thread::sleep(Duration::from_millis(5));
    }
    let mut flags = String::new();
    if runtime.contains("\"schema_version\":1") && mode != "old-kernel" {
        flags.push_str(",\"fingerprintVersion\":1");
    }
    if runtime.contains("\"webrtcPolicyVersion\":1") && mode != "legacy-webrtc" {
        flags.push_str(",\"webrtcPolicyVersion\":1");
    }
    if runtime.contains("\"cssLocalFontPolicyVersion\":1") && mode != "legacy-css-fonts" {
        flags.push_str(",\"cssLocalFontPolicyVersion\":1");
    }
    println!("{{\"ready\":\"{id}\",\"pid\":{pid}{flags}}}");
    io::stdout().flush().unwrap();
    println!("{{\"account\":\"{id}\",\"pid\":{pid}}}");
    io::stdout().flush().unwrap();
    while !dir.join("exit-now").exists() {
        thread::sleep(Duration::from_millis(10));
    }
}
