#!/usr/bin/env python3
"""Build and optionally run Obtainium's offline Windows acceptance fixtures."""
import argparse
import ctypes
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
MACHINES = {"x86_64": 0x8664, "aarch64": 0xAA64}
TARGETS = tuple(f"{cpu}-pc-windows-{abi}" for cpu, abis in (
    ("x86_64", ("msvc", "gnu")), ("aarch64", ("msvc", "gnullvm"))
) for abi in abis)
INTEGRATIONS = ("age_batch", "age_preferences", "appearance", "backup_review", "discovery", "github_age_runner", "github_metadata", "github_window", "large_library", "material_library", "material_view", "release_age", "release_binding", "source_link", "config_review", "translation")
DESKTOP_CASES = (
    ("pe-msi-metadata", "acceptance_fixtures", "--include-ignored"),
    ("offline-staging", "staging_fixtures", "--include-ignored"),
    ("list-index", "list_tests"),
    ("offline-package-gui", "exact_rendered_package"),
    ("offline-age-gui", "age_foreground_worker_reply"),
    ("offline-age-routed-gui", "age_foreground_routed_worker"),
    ("offline-age-settings", "age_preference_preview_cancels"),
    ("offline-discovery-picker", "discovery_picker_stages_exact_candidate"),
    ("offline-discovery-worker", "discovery_worker_review"),
    ("offline-source-link", "source_link_stages_then_requires_add"),
    ("offline-source-copy", "source_copy_binds_visible_row_and_exact_marks"),
    ("offline-config-preview", "config_preview_is_read_only_and_redacted"),
)
MATERIAL_FONT_SHA256 = "f5a3f02c4a72f1da11c6dadf4fd78c07b2f145a34ed46eb875ed0da28cbd348c"
MATERIAL_POLICY = (
    ("material-theme-policy", ("material_slice_theme_policy_and_breakpoint_are_exact",)),
    ("material-add-geometry", ("add_dialog_has_a_centered_bounded_source_field",)),
    ("material-theme-foreground", ("system_theme_classifies_foreground",)),
    ("material-compact-viewport", ("compact_viewport_centers",)),
    ("material-compact-scroll-bounds", ("compact_detail_bounds",)),
    ("material-checked-card-commands", ("checked_card_draw_commands_keep_held_rows_absent",)),
)
MATERIAL_GUI = (
    ("material-apps-light", "material_slice_draws_native_apps_and_detail", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-apps-dark", "material_slice_draws_native_apps_and_detail", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-compact-light", "material_slice_draws_compact_apps_detail_and_back", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-compact-dark", "material_slice_draws_compact_apps_detail_and_back", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-checked-card-light", "material_slice_draws_checked_card", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-checked-card-dark", "material_slice_draws_checked_card", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-held-card-light", "material_slice_draws_held_card", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-held-card-dark", "material_slice_draws_held_card", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-multi-row-light", "material_slice_multi_row_rejects_stale_hits_and_replies", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-multi-row-dark", "material_slice_multi_row_rejects_stale_hits_and_replies", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-multi-row-automation", "material_slice_multi_row_exposes_ui_automation", {}),
    ("material-apps-system", "material_slice_draws_native_apps_and_detail", {"OBTAINIUM_QA_MATERIAL_THEME": "system"}),
    ("material-system-observer", "system_theme_reads_and_listens", {}),
    ("material-add-light", "material_slice_draws_and_edits_add_overlay", {"OBTAINIUM_QA_MATERIAL_THEME": "light"}),
    ("material-add-dark", "material_slice_draws_and_edits_add_overlay", {"OBTAINIUM_QA_MATERIAL_THEME": "dark"}),
    ("material-list-keyboard", "native_list_keeps_strings_keyboard", {}),
    ("material-list-uia", "native_list_automation_reports", {}),
    ("material-list-uia-baseline", "native_list_automation_reports", {"OBTAINIUM_QA_STANDARD_LIST": "1"}),
    ("material-list-msaa", "native_list_msaa_exposes", {}),
    ("material-list-msaa-baseline", "native_list_msaa_exposes", {"OBTAINIUM_QA_STANDARD_LIST": "1"}),
)
MATERIAL_ENV = (
    "OBTAINIUM_QA_SHOW_MATERIAL", "OBTAINIUM_QA_MATERIAL_FONT",
    "OBTAINIUM_QA_MATERIAL_THEME", "OBTAINIUM_QA_MATERIAL_SYSTEM", "OBTAINIUM_QA_MATERIAL_COMPACT_VIEW",
    "OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW",
    "OBTAINIUM_QA_STANDARD_LIST",
)
MANUAL = (
    "native launch, responsiveness, DPI, contrast, focus and keyboard traversal",
    "Material pixel review, Narrator, input methods and a real OS theme transition",
    "live publisher HTTPS metadata and Windows trust policy",
    "Attachment Services, MOTW, SmartScreen, UAC and installer prompts",
    "full MSI/MSIX installed-version and upgrade lifecycle",
    "actual power/network conditions and any later scheduler or notification work",
)


def pe_machine(path):
    with path.open("rb") as image:
        header = image.read(64)
        if len(header) < 64 or header[:2] != b"MZ":
            raise ValueError(f"not a PE image: {path}")
        image.seek(struct.unpack_from("<I", header, 60)[0])
        signature = image.read(6)
    if len(signature) != 6 or signature[:4] != b"PE\0\0":
        raise ValueError(f"PE signature missing: {path}")
    return struct.unpack_from("<H", signature, 4)[0]


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as binary:
        for chunk in iter(lambda: binary.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def native_windows():
    if sys.platform != "win32":
        raise ValueError("Native acceptance requires actual Windows; use --build-only here.")
    # Wine can identify itself as Windows. Refuse Wine explicitly rather than
    # mistaking its kernel32 machine report for Windows acceptance.
    if hasattr(ctypes.WinDLL("ntdll"), "wine_get_version"):
        raise ValueError("Wine is not native Windows acceptance; use --build-only.")
    from ctypes import wintypes
    import winreg

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    query = kernel.IsWow64Process2
    query.argtypes = (wintypes.HANDLE, ctypes.POINTER(wintypes.WORD), ctypes.POINTER(wintypes.WORD))
    query.restype = wintypes.BOOL
    process, native = wintypes.WORD(), wintypes.WORD()
    if not query(kernel.GetCurrentProcess(), ctypes.byref(process), ctypes.byref(native)):
        raise ctypes.WinError(ctypes.get_last_error())
    version = {}
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", 0,
                        winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        for field in ("EditionID", "DisplayVersion", "CurrentBuildNumber", "UBR"):
            try:
                version[field] = winreg.QueryValueEx(key, field)[0]
            except FileNotFoundError:
                version[field] = None
    return {"os": "Windows", "native_machine": native.value,
            "python_machine": process.value or native.value, "registry": version}


def fixed_local(path):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    root = ctypes.create_unicode_buffer(512)
    kernel.GetVolumePathNameW.argtypes = (ctypes.c_wchar_p, ctypes.c_wchar_p, ctypes.c_uint32)
    kernel.GetVolumePathNameW.restype = ctypes.c_int
    kernel.GetDriveTypeW.argtypes = (ctypes.c_wchar_p,)
    kernel.GetDriveTypeW.restype = ctypes.c_uint32
    if not kernel.GetVolumePathNameW(str(path), root, len(root)) or kernel.GetDriveTypeW(root.value) != 3:
        raise ValueError("Choose an existing fixed local volume for the fixture report.")


def run(argv, *, cwd=ROOT, env=None, timeout=420):
    try:
        result = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace", timeout=timeout)
        return result.returncode, result.stdout, result.stderr
    except subprocess.TimeoutExpired as failure:
        out = (failure.stdout or b"").decode("utf-8", "replace")
        err = (failure.stderr or b"").decode("utf-8", "replace")
        return 124, out, err + f"\nTimed out after {timeout} seconds.\n"
    except OSError as failure:
        return 127, "", str(failure)


def command_summary(code, stdout, expect_tests):
    summary = {"status": "Pass" if code == 0 else "Fail", "exit_code": code}
    if expect_tests:
        matches = re.findall(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", stdout, re.MULTILINE)
        word, passed, failed, ignored = ("missing", 0, 0, 0)
        if len(matches) == 1:
            word, *counts = matches[0]
            passed, failed, ignored = map(int, counts)
        summary.update(passed=passed, failed=failed, ignored=ignored)
        if word != "ok" or not passed or failed:
            summary["status"] = "Fail"
    return summary


def empty_runtime_steps(args):
    steps = dict.fromkeys((*INTEGRATIONS, *(name for name, *_ in DESKTOP_CASES),
                          *(name for name, *_ in MATERIAL_POLICY), *(name for name, *_ in MATERIAL_GUI)))
    gui_cases = {name for name, *_ in MATERIAL_GUI}
    for name in steps:
        row = {"status": "Not run"}
        if args.build_only:
            row["reason"] = "Build only"
        elif name in gui_cases and not args.material_font:
            row["reason"] = "Material GUI requires --material-font"
        steps[name] = row
    return steps


class Evidence:
    def __init__(self, folder, host, mode, target):
        self.folder = folder
        revision = run(["git", "rev-parse", "HEAD"], timeout=10)
        tree = run(["git", "status", "--porcelain", "--untracked-files=normal"], timeout=10)
        self.report = {
            "schema": 1, "mode": mode, "target": target, "host": host,
            "started_utc": datetime.now(timezone.utc).isoformat(),
            "git_commit": revision[1].strip() if revision[0] == 0 else None,
            "git_dirty": bool(tree[1].strip()) if tree[0] == 0 else None,
            "steps": {}, "binaries": {},
            "manual_acceptance": {case: "Not run" for case in MANUAL},
        }
        self.flush()

    def flush(self):
        path = self.folder / "acceptance.json"
        temp = self.folder / ".acceptance.json.tmp"
        temp.write_text(json.dumps(self.report, indent=2) + "\n", encoding="utf-8")
        temp.replace(path)

    def command(self, name, argv, *, expect_tests=False, **kwargs):
        code, stdout, stderr = run(argv, **kwargs)
        (self.folder / f"{name}.stdout.txt").write_text(stdout, encoding="utf-8")
        (self.folder / f"{name}.stderr.txt").write_text(stderr, encoding="utf-8")
        summary = command_summary(code, stdout, expect_tests)
        self.report["steps"][name] = summary
        self.flush()
        print(f"{name}: {summary['status']}", flush=True)
        return summary["status"] == "Pass", stdout

    def tools(self, cargo):
        self.report["toolchain"] = {}
        for name, command in (("cargo", [cargo, "-V"]), ("rustc", ["rustc", "-Vv"])):
            code, stdout, _ = run(command, timeout=10)
            self.report["toolchain"][name] = stdout.strip() if code == 0 else None
        self.flush()

    def binary(self, name, path, expected):
        machine = pe_machine(path)
        if machine != expected:
            raise ValueError(f"Wrong PE architecture for {name}: {machine:#x}, expected {expected:#x}")
        self.report["binaries"][name] = {"sha256": sha256(path), "machine": machine, "bytes": path.stat().st_size}
        self.flush()


def artifacts(text, *, test, names):
    found = {}
    for line in text.splitlines():
        event = json.loads(line)
        if event.get("reason") != "compiler-artifact" or event["profile"]["test"] != test:
            continue
        name = event["target"]["name"]
        exe = event.get("executable")
        if exe and name in names:
            if name in found:
                raise ValueError(f"Ambiguous executable artifact for {name}")
            found[name] = Path(exe)
    if found.keys() != set(names):
        raise ValueError("Cargo did not report all requested executables.")
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-target", choices=TARGETS, required=True)
    parser.add_argument("--output", required=True, type=Path, help="new report folder in a disposable profile")
    parser.add_argument("--llvm-bin", type=Path, help="preinstalled LLVM-MinGW tools; required to run fixtures")
    parser.add_argument("--material-font", type=Path,
                        help="opt into the offline Material GUI diagnostics with the local pinned Montserrat font")
    parser.add_argument("--build-only", action="store_true", help="compile and fingerprint only; never claim Windows runs")
    parser.add_argument("--allow-x64-on-arm", action="store_true", help="separate native Windows Arm host x64-emulation row")
    args = parser.parse_args()
    target = args.test_target
    expected = MACHINES[target.split("-", 1)[0]]
    if args.output.is_symlink():
        parser.error("--output must not be a symbolic link")
    folder = args.output.resolve()
    if folder.is_relative_to(ROOT):
        parser.error("Keep reports and fixtures outside the source tree")
    if folder.exists() or folder.is_symlink() or not folder.parent.is_dir():
        parser.error("--output must be a new folder in an existing directory")
    if args.build_only:
        if args.material_font:
            parser.error("--material-font is for native fixture runs, not --build-only")
        host = {"os": platform.system(), "machine": platform.machine()}
        mode = "Build only; Windows runtime not run"
    else:
        if not args.llvm_bin or not args.llvm_bin.is_dir():
            parser.error("--llvm-bin must point to already installed local tools")
        try:
            host = native_windows()
            fixed_local(folder.parent.resolve())
            if args.material_font:
                font = args.material_font.resolve(strict=True)
                fixed_local(font.parent)
                if not font.is_file() or sha256(font) != MATERIAL_FONT_SHA256:
                    raise ValueError("--material-font must be the exact pinned Montserrat-Regular.ttf from the Material QA README")
                args.material_font = font
        except (ValueError, OSError, AttributeError) as error:
            parser.error(str(error))
        if host["native_machine"] == expected:
            mode = "Native Windows fixture run"
        elif args.allow_x64_on_arm and expected == MACHINES["x86_64"] and host["native_machine"] == MACHINES["aarch64"]:
            mode = "Windows Arm host, x64-emulated fixture run"
        else:
            parser.error("Host and requested PE architecture differ; x64 on ARM needs the separate explicit flag")
    # Require an absolute executable discovered from PATH instead of command shell expansion.
    cargo = shutil.which("cargo.exe" if os.name == "nt" else "cargo")
    if not cargo:
        parser.error("Cargo is not installed on PATH")
    folder.mkdir()
    evidence = Evidence(folder, host, mode, target)
    result = False
    try:
        evidence.tools(cargo)
        result = check(args, cargo, evidence, expected)
    except (KeyError, TypeError, ValueError, OSError) as error:
        evidence.report["error"] = str(error)
        print(f"Acceptance could not finish: {error}", file=sys.stderr)
    finally:
        if not result:
            overall = "Incomplete or failed"
        elif args.build_only:
            overall = "Build verified; runtime not run"
        elif args.material_font:
            overall = "Automated fixtures passed; manual acceptance not run"
        else:
            overall = "Automated fixtures passed; Material GUI and manual acceptance not run"
        evidence.report["overall"] = overall
        evidence.flush()
    print(evidence.folder / "acceptance.json")
    return 0 if result else 1


def check(args, cargo, evidence, expected):
    env = dict(os.environ, CARGO_NET_OFFLINE="true")
    # Prevent an inherited interactive or user-profile fixture from becoming a test input.
    env.pop("OBTAINIUM_QA_SHOW_REVIEW", None)
    env.pop("OBTAINIUM_QA_SHOW_AGE", None)
    env.pop("OBTAINIUM_QA_SHOW_AGE_SETTINGS", None)
    env.pop("OBTAINIUM_QA_SHOW_AGE_BACKGROUND", None)
    env.pop("OBTAINIUM_QA_SHOW_ROUTED_AGE", None)
    env.pop("OBTAINIUM_QA_SHOW_DISCOVERY", None)
    env.pop("OBTAINIUM_QA_SHOW_SOURCE_LINK", None)
    env.pop("OBTAINIUM_QA_SHOW_SOURCE_COPY", None)
    env.pop("OBTAINIUM_QA_DISPOSABLE_CLIPBOARD", None)
    env.pop("OBTAINIUM_QA_SHOW_CONFIG_PREVIEW", None)
    env.pop("OBTAINIUM_ACCEPTANCE_FIXTURES", None)
    for key in MATERIAL_ENV:
        env.pop(key, None)
    evidence.report["steps"].update(empty_runtime_steps(args))
    evidence.flush()
    common = ["--locked", "--offline", "--target", args.test_target, "--message-format=json"]
    built, out = evidence.command("build-release", [cargo, "build", *common, "--release", "--bin", "obtainium-windows"], env=env)
    if not built:
        return False
    release = artifacts(out, test=False, names=["obtainium-windows"])["obtainium-windows"]
    evidence.binary("release", release, expected)
    built, out = evidence.command("build-desktop-fixture", [cargo, "test", *common, "--no-run", "--bin", "obtainium-windows", "--features", "qa-fixtures"], env=env)
    if not built:
        return False
    desktop = artifacts(out, test=True, names=["obtainium-windows"])["obtainium-windows"]
    evidence.binary("desktop-fixture", desktop, expected)
    selects = [field for name in INTEGRATIONS for field in ("--test", name)]
    built, out = evidence.command("build-integration-fixtures", [cargo, "test", *common, "--no-run", "--features", "qa-fixtures", *selects], env=env)
    if not built:
        return False
    integrations = artifacts(out, test=True, names=INTEGRATIONS)
    for name, binary in integrations.items():
        evidence.binary(name, binary, expected)
    if args.build_only:
        return True
    profile = evidence.folder / "isolated-profile"
    scratch = evidence.folder / "isolated-temp"
    profile.mkdir()
    scratch.mkdir()
    fixtures = evidence.folder / "authored-pe"
    env.update(LOCALAPPDATA=str(profile), TEMP=str(scratch), TMP=str(scratch))
    created, _ = evidence.command("author-pe-fixtures", [sys.executable, ROOT / "qa" / "fixtures" / "build-pe.py", "--llvm-bin", args.llvm_bin.resolve(), "--output", fixtures], env=env)
    if not created:
        return False
    evidence.report["fixture_manifest_sha256"] = sha256(fixtures / "manifest.json")
    evidence.flush()
    env["OBTAINIUM_ACCEPTANCE_FIXTURES"] = str(fixtures)
    results = [evidence.command(name, [desktop, *selector], env=env, expect_tests=True, timeout=90)[0]
               for name, *selector in DESKTOP_CASES]
    results.extend(evidence.command(name, [binary], env=env, expect_tests=True, timeout=90)[0]
                   for name, binary in integrations.items())
    results.extend(evidence.command(name, [desktop, *selector], env=env, expect_tests=True, timeout=30)[0]
                   for name, selector in MATERIAL_POLICY)
    if args.material_font:
        # Recheck the bytes just before the separately opted-in GUI cases.
        if sha256(args.material_font) != MATERIAL_FONT_SHA256:
            raise ValueError("The pinned Material font changed after validation")
        evidence.report["material_font_sha256"] = MATERIAL_FONT_SHA256
        evidence.flush()
        for name, selector, mode in MATERIAL_GUI:
            material_env = dict(env, OBTAINIUM_QA_MATERIAL_FONT=str(args.material_font), **mode)
            results.append(evidence.command(name, [desktop, selector, "--ignored", "--nocapture"],
                                            env=material_env, expect_tests=True, timeout=30)[0])
    return all(results)


if __name__ == "__main__":
    sys.exit(main())
