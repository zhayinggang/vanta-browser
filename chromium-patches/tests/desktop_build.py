"""Validate the desktop account patch, or build both architectures on a native host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from apply import QUEUE, apply, git, patches, pinned_revision, queue_diff, require_pin

STABLE = "159.0.8154.34"
HOOKS = {
    "chrome/app/chrome_main_delegate.cc": ["vanta::Bootstrap(", 'AppendSwitch("disable-sync")'],
    "chrome/browser/signin/account_consistency_mode_manager.cc": [
        "!BUILDFLAG(IS_WIN) && !BUILDFLAG(IS_MAC)",
        "ProfileAttributesEntry* entry) {\n#if BUILDFLAG(IS_WIN) || BUILDFLAG(IS_MAC)",
        "  return false;\n#else",
    ],
    "chrome/browser/ui/views/profiles/avatar_toolbar_button.cc": ["AvatarToolbarButton::ButtonPressed", "vanta::OpenAccount();"],
    "chrome/browser/ui/views/profiles/profile_menu_view.cc": ["params.button_action = base::BindRepeating(&vanta::OpenAccount)"],
    "chrome/browser/ui/webui/settings/people_handler.cc": ["PeopleHandler::HandleStartSignin", "vanta::OpenAccount();"],
    "chrome/browser/ui/webui/chrome_web_ui_configs.cc": ["DefaultWebUIConfig<VantaAccountUI>", "vanta::OpenAccount();"],
    "chrome/browser/ui/startup/startup_tab_provider.cc": [
        'welcome.emplace_back(GURL("chrome://account/"))', 'if (!was_stripped &&',
        '(!maybe_profile || maybe_profile->IsRegularProfile())',
        'arg == FILE_PATH_LITERAL("chrome://account/")', 'arg == FILE_PATH_LITERAL("chrome://settings/people")',
    ],
    "chrome/browser/ui/views/frame/browser_view.cc": ["vanta::WindowDidShow();"],
    "chrome/browser/chrome_content_browser_client.cc": ['url->path() == "/people"', "auth_info.is_proxy", "vanta::ProxyCredentials("],
    "chrome/common/BUILD.gn": ['"//vanta/auth_strip:host"'],
    "vanta/auth_strip/BUILD.gn": ['source_set("host")', '"launch_channel.cc"'],
    "vanta/auth_strip/launch_channel.cc": [
        'frame.Set("webrtcPolicyVersion", 1)', 'frame.Set("cssLocalFontPolicyVersion", 1)',
    ],
    "content/browser/browser_interface_binders.cc": [
        'HasSwitch("vanta-p2p-disabled")', "NoOpP2PSocketManager::Create(",
    ],
    "content/browser/network_service_instance_impl.cc": [
        '"vanta-p2p-require-proxy"', "WithExtraCommandLineSwitches(std::move(network_switches))",
    ],
    "services/network/p2p/socket_manager.cc": [
        "SendNetworkList({}, net::IPAddress(), net::IPAddress());",
        "require_proxy && !IsTcpRelaySocket(type)",
    ],
    "services/network/proxy_resolving_client_socket.cc": [
        "if (require_proxy_)", "return net::ERR_NO_SUPPORTED_PROXIES;",
    ],
    "content/browser/worker_host/worker_script_fetcher.cc": [
        "GetAllowedClientHintsFromSource(request_initiator, &hints)", "blink::AddWorkerUserAgentHeaders(",
    ],
    "third_party/blink/renderer/core/loader/worker_fetch_context.cc": [
        "AddWorkerUserAgentHeaders(", "WorkerFetchContext::GetPermissionsPolicy()",
    ],
    "components/embedder_support/user_agent_utils.cc": [
        'GetUserAgentInternal(), " Vanta/", product_version', "GetUserAgentBrandFullVersionListInternal(product_full)",
    ],
    "content/browser/font_access/font_enumeration_cache.cc": [
        "vanta::HasLocalFontAllowlist()", "vanta::IsLocalFontFamilyAllowed(font.family())",
        "allowlist->names.push_back(font.postscript_name())",
    ],
    "content/browser/renderer_host/render_process_host_impl_receiver_bindings.cc": [
        "vanta::HasLocalFontAllowlist()", "BindCssLocalFontPolicy(std::move(receiver))",
    ],
    "third_party/blink/renderer/core/css/local_font_face_source.cc": [
        "!policy->AllowsName(name)", "policy->AllowsTypeface(*typeface)", "remote_->GetAllowlist(",
    ],
    "vanta/fingerprint_engine/profile_preferences.cc": ['AppendSwitchASCII("vanta-timezone"'],
    "services/device/time_zone_monitor/time_zone_monitor.cc": [
        '"vanta-timezone"', "PinnedTimeZone()",
    ],
}

def build_args(platform, cpu):
    text = (ROOT / "gn" / platform / "args.gn").read_text(encoding="utf-8")
    values = {}
    for line in text.splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        key, value = (s.strip() for s in line.split("=", 1))
        if key in values:
            raise ValueError(f"Duplicate GN argument {key}")
        values[key] = value
    expected = {"target_os": '"mac"' if platform == "macos" else '"win"',
                "target_cpu": '"arm64"' if platform == "macos" else '"x64"',
                "is_debug": "false", "is_component_build": "false",
                "is_chrome_branded": "false", "enable_extensions": "true"}
    if any(values.get(k) != v for k, v in expected.items()) or cpu not in ("x64", "arm64"):
        raise ValueError("Unexpected desktop GN configuration")
    return re.sub(r'(?m)^target_cpu\s*=.*$', f'target_cpu = "{cpu}"', text)

def check_hooks(src):
    for filename, required in HOOKS.items():
        content = (src / filename).read_text(encoding="utf-8")
        for token in required:
            if token not in content:
                raise ValueError(f"Missing desktop hook in {filename}: {token}")

def verify_blobs(src, revision=None):
    def read_source(name):
        # Windows may check out CRLF. The pinned digests identify upstream Git blobs.
        if revision:
            return git(src, "cat-file", "blob", f"{revision}:{name}")
        return (src / name).read_bytes()

    version = dict(line.split("=", 1) for line in read_source("chrome/VERSION").decode("ascii").splitlines())
    if ".".join(version[k] for k in ("MAJOR", "MINOR", "BUILD", "PATCH")) != STABLE:
        raise ValueError("Unexpected Chromium Stable version")
    for file, digest in json.loads((ROOT / "tests/stable-files.json").read_text()).items():
        if hashlib.sha256(read_source(file)).hexdigest() != digest:
            raise ValueError(f"Unexpected upstream blob: {file}")

def preflight(upstream=None):
    for platform in ("macos", "windows"):
        for cpu in ("arm64", "x64"):
            build_args(platform, cpu)
    with tempfile.TemporaryDirectory(prefix="vanta-stable-") as tmp:
        src = Path(tmp)
        if upstream is None:
            shutil.copytree(ROOT / "tests/fixtures/stable", src, dirs_exist_ok=True)
        else:
            verify_blobs(upstream)
            for name in json.loads((ROOT / "tests/stable-files.json").read_text()):
                dest = src / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(upstream / name, dest)
        git(src, "init", "-q")
        git(src, "config", "core.autocrlf", "false")
        git(src, "add", ".")
        git(src, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "pinned source context")
        apply(src, check_only=True)
        if git(src, "status", "--porcelain"):
            raise ValueError("Preflight modified its source")
        apply(src, check_only=False)
        check_hooks(src)
    print("Desktop patch preflight passed")

def build(src, cpus):
    if src is None or not (src / "DEPS").is_file() or not (src.parent / ".gclient").is_file():
        raise ValueError("Full build requires CHROMIUM_SRC or --src pointing to a complete gclient src checkout")
    platform = {"darwin": "macos", "win32": "windows"}.get(sys.platform)
    if not platform:
        raise ValueError("Build on a native macOS or Windows host")
    require_pin(src)
    gn, ninja = shutil.which("gn"), shutil.which("autoninja")
    if not gn or not ninja:
        raise ValueError("Add depot_tools (gn and autoninja) to PATH")
    if not git(src, "status", "--porcelain"):
        verify_blobs(src, pinned_revision())
        apply(src, check_only=False)
    else:
        expected = queue_diff(src, pinned_revision(), list(patches(QUEUE)))
        if (git(src, "diff", "--cached", "--no-ext-diff", "--binary", "HEAD") != expected
                or git(src, "diff", "--name-only") or git(src, "ls-files", "--others", "--exclude-standard")):
            raise ValueError("Build checkout contains changes outside the pinned patch set")
    check_hooks(src)
    for cpu in cpus:
        out = src / "out" / f"vanta-{platform}-{cpu}"
        out.mkdir(parents=True, exist_ok=True)
        path, args = out / "args.gn", build_args(platform, cpu)
        if path.exists() and path.read_text() != args:
            raise ValueError(f"Existing {path} has different GN arguments")
        path.write_text(args)
        subdir = out.relative_to(src).as_posix()
        subprocess.run([gn, "gen", subdir, "--fail-on-unused-args"], cwd=src, check=True)
        subprocess.run([ninja, "-C", subdir, "chrome"], cwd=src, check=True)
        binary = out / ("Chromium.app/Contents/MacOS/Chromium" if platform == "macos" else "chrome.exe")
        if not binary.is_file():
            raise ValueError(f"Missing built browser: {binary}")
        print(f"Built {binary}")

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--suite", choices=["account"], required=True)
    p.add_argument("--preflight", action="store_true", help="only check patch application, GN templates and hook locations")
    p.add_argument("--source-slice", type=Path, help="official pinned source files, checked by digest before preflight")
    p.add_argument("--src", type=Path, default=os.environ.get("CHROMIUM_SRC"))
    p.add_argument("--cpu", choices=["arm64","x64"], action="append")
    args = p.parse_args()
    try:
        if args.preflight:
            preflight(args.source_slice)
        elif args.source_slice:
            p.error("--source-slice is only supported with --preflight")
        else:
            build(args.src and args.src.resolve(), args.cpu or ["arm64","x64"])
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        detail = getattr(exc, "stderr", None)
        p.exit(1, (os.fsdecode(detail) if detail else str(exc)) + "\n")

if __name__ == "__main__":
    main()
