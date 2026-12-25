#!/usr/bin/env python3
"""Publishes an Icebow release to GitHub, where installed copies find their updates.

  scripts/publish.py 0.2.0                 build here, add it to the draft, and publish once the draft
                                           has a build for every platform
  scripts/publish.py 0.2.0 --dry-run       check everything and show the notes; build and send nothing
  scripts/publish.py 0.2.0 --no-upload     build only
  scripts/publish.py 0.2.0 --allow-branch  release a branch other than main
  scripts/publish.py --set-version 0.2.0   write the version, and the next build number, where they go

A Mac and a PC each build their own part, so a release is this command run on both, in either order, at
the same pushed commit. The first makes a draft release and leaves it; the second finds the draft
complete, writes and signs the updates' manifest, tags the commit and publishes. Anything that stops on the
way can be run again: what the draft already has is not built twice (--rebuild builds it again).

Mac:      the .dmg and the updates' .tar.gz, signed and notarized (scripts/build-macos.sh --help), and the
          Android beta's .apk when ICEBOW_ANDROID_KEYSTORE names its key (docs/releasing.md).
Windows:  the installer and the updates' .zip (scripts/build-windows.ps1 --help). They are signed when
          ICEBOW_WIN_SIGN_CERT names a certificate.

The notes are the version's section of CHANGELOG.md; what the app itself shows is release-notes/, in each
language. The key that signs updates is ICEBOW_UPDATE_KEY, else ~/.icebow-release/updater.secret: only the
computer that publishes needs it.
"""

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "build"
LANGUAGES = ["zh-Hans", "zh-Hant", "ja", "ko", "fr", "es"]
VERSION = re.compile(r"\d+\.\d+\.\d+")


def mac_files(version):
    return [f"Icebow-{version}-macos-arm64.dmg", f"Icebow-{version}-macos-aarch64.tar.gz",
            f"Icebow-{version}-macos-arm64-symbols.tar.gz"]


def windows_files(version):
    return [f"Icebow-{version}-windows-x64-setup.exe", f"Icebow-{version}-windows-x86_64.zip",
            f"Icebow-{version}-windows-x64-symbols.zip"]


def apk(version):
    return f"Icebow-{version}-android-aarch64.apk"


def is_update(name):
    """Whether an installed copy updates itself from this file."""
    return bool(re.fullmatch(r"Icebow-[\d.]+-(macos-(aarch64|x86_64)\.tar\.gz|windows-(aarch64|x86_64)\.zip|android-\w+\.apk)", name))


def die(why):
    sys.exit(f"publish.py: {why}")


def info(what):
    print(f"==> {what}", flush=True)


def ask(*args, cwd=ROOT):
    """What a command says, or None with why it failed."""
    try:
        done = subprocess.run([str(a) for a in args], cwd=cwd, capture_output=True, text=True, encoding="utf-8")
    except FileNotFoundError:
        return None, f"there is no {args[0]} here"
    return (done.stdout.strip(), "") if done.returncode == 0 else (None, done.stderr.strip() or done.stdout.strip())


def git(*args):
    said, why = ask("git", *args)
    if said is None:
        die(f"git {args[0]} failed: {why}")
    return said


def run(*args):
    done = subprocess.run([str(a) for a in args], cwd=ROOT)
    if done.returncode:
        die(f"{Path(str(args[0])).name} {' '.join(str(a) for a in args[1:3])} failed")


def section(version):
    """The version's notes in CHANGELOG.md, without its heading, each paragraph one line: GitHub breaks a
    release's notes wherever the file breaks a line."""
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    found = re.search(rf"^## {re.escape(version)}\b[^\n]*\n(.*?)(?=^## |\Z)", text, re.S | re.M)
    return re.sub(r"(?<=\S)\n[ ]*(?=[^\s*#-])", " ", found[1].strip()) if found else ""


def numbers(version):
    return tuple(int(part) for part in version.split("."))


def written_versions():
    app = json.loads((ROOT / "nsh.json").read_text(encoding="utf-8"))["version"]
    said = {"nsh.json": app}
    for path in [ROOT / "Cargo.toml", *sorted((ROOT / "crates").glob("*/Cargo.toml"))]:
        found = re.search(r'^version = "([^"]+)"', path.read_text(encoding="utf-8"), re.M)
        if found:
            said[path.relative_to(ROOT).as_posix()] = found[1]
    return said


def set_version(version):
    path = ROOT / "nsh.json"
    text = path.read_text(encoding="utf-8")
    build = json.loads(text).get("build", 0) + 1
    text = re.sub(r'("version": )"[^"]+"', rf'\g<1>"{version}"', text, count=1)
    text = re.sub(r'("build": )\d+', rf"\g<1>{build}", text, count=1)
    path.write_text(text, encoding="utf-8", newline="\n")
    before = written_versions()
    names = []
    for name in before:
        if name == "nsh.json":
            continue
        path = ROOT / name
        text = path.read_text(encoding="utf-8")
        names.append(re.search(r'^name = "([^"]+)"', text, re.M)[1])
        path.write_text(re.sub(r'^version = "[^"]+"', f'version = "{version}"', text, count=1, flags=re.M),
                        encoding="utf-8", newline="\n")
    lock = ROOT / "Cargo.lock"
    text = lock.read_text(encoding="utf-8")
    for name in names:
        text = re.sub(rf'(\[\[package\]\]\nname = "{re.escape(name)}"\nversion = )"[^"]+"', rf'\g<1>"{version}"', text)
    lock.write_text(text, encoding="utf-8", newline="\n")
    print(f"Icebow is {version}, build {build}. Next: its section of CHANGELOG.md and release-notes/ in each language.")


class Release:
    def __init__(self, options):
        self.version, self.options = options.version.removeprefix("v"), options
        self.tag = f"v{self.version}"
        self.repo = json.loads((ROOT / "nsh.json").read_text(encoding="utf-8"))["updater"]["github"]
        self.commit = git("rev-parse", "HEAD")
        self.branch = git("branch", "--show-current")
        self.system = {"Darwin": "mac", "Windows": "windows"}.get(platform.system())
        self.key = Path(os.environ.get("ICEBOW_UPDATE_KEY") or Path.home() / ".icebow-release" / "updater.secret")
        self.problems = []

    def problem(self, why):
        if not self.options.dry_run:
            die(why)
        print(f"problem: {why}", file=sys.stderr)
        self.problems.append(why)

    def published(self):
        """The release on GitHub, or None. Not being told is not the same as there being none."""
        said, why = ask("gh", "release", "view", self.tag, "--repo", self.repo, "--json", "isDraft,targetCommitish,assets")
        if said is not None:
            return json.loads(said)
        if "release not found" in why.lower():
            return None
        die(f"could not ask GitHub for the release {self.tag}: {why}")

    def files_here(self):
        if self.system == "mac":
            return mac_files(self.version) + ([apk(self.version)] if os.environ.get("ICEBOW_ANDROID_KEYSTORE") else [])
        return windows_files(self.version)

    def check(self):
        info(f"Icebow {self.version} from {self.branch or 'a detached HEAD'} at {self.commit[:7]}, as {self.tag} of {self.repo}")
        if self.system is None:
            die("a release is built on a Mac and on a Windows PC")
        for name, said in written_versions().items():
            if said != self.version:
                self.problem(f"{name} says {said}, not {self.version}: run scripts/publish.py --set-version {self.version} and commit it")
                break
        if not section(self.version):
            self.problem(f'CHANGELOG.md has no "## {self.version}" section')
        for tag in ["en", *LANGUAGES]:
            if not (ROOT / f"release-notes/{tag}.md").read_text(encoding="utf-8").strip():
                self.problem(f"release-notes/{tag}.md is empty")
        if git("status", "--porcelain", "--untracked-files=normal"):
            self.problem("the checkout has changes: commit them first, so that the tag has what was built")
        if self.branch != "main" and not self.options.allow_branch:
            self.problem(f"releases are made from main, and this is {self.branch or 'a detached HEAD'} (--allow-branch allows it)")
        self.check_signing()
        said, why = ask(sys.executable, ROOT / "scripts/notices.py", "--check")
        if said is None:
            self.problem(why)
        if self.options.no_upload:
            return
        said, why = ask("gh", "auth", "status")
        if said is None:
            die(f"the GitHub command line, gh, is not signed in: {why.splitlines()[0] if why else 'run gh auth login'}")
        said, why = ask("git", "ls-remote", "origin", f"refs/heads/{self.branch}", "refs/tags/v*")
        if said is None:
            die(f"could not reach origin: {why}")
        refs = dict(reversed(line.split("\t")) for line in said.splitlines())
        if refs.get(f"refs/heads/{self.branch}") != self.commit:
            self.problem(f"origin's {self.branch} is not at this commit: push or pull first")
        tagged = refs.get(f"refs/tags/{self.tag}^{{}}") or refs.get(f"refs/tags/{self.tag}")
        if tagged and tagged != self.commit:
            self.problem(f"{self.tag} already names another commit, {tagged[:7]}")
        others = [name.removeprefix("refs/tags/v") for name in refs if re.fullmatch(r"refs/tags/v\d+\.\d+\.\d+", name)]
        newest = max((numbers(name) for name in others if name != self.version), default=None)
        if newest and numbers(self.version) <= newest:
            self.problem(f"{self.version} does not come after {'.'.join(map(str, newest))}, which is released")
        if newest:
            before = "v" + ".".join(map(str, newest))
            if ask("git", "diff", "--quiet", before, "--", "release-notes")[0] is not None:
                self.problem(f"release-notes/ is as it was in {before}, so the app would show the old notes as new")
        draft = self.published()
        if draft and not draft["isDraft"]:
            die(f"{self.tag} is already published; what changes now needs a new version")
        if draft and draft["targetCommitish"] != self.commit:
            self.problem(f"the draft {self.tag} is of {draft['targetCommitish'][:7]}, not this commit; delete it "
                         f"(gh release delete {self.tag}) to begin again, or check out that commit")

    def check_signing(self):
        if self.system == "windows":
            if not os.environ.get("ICEBOW_WIN_SIGN_CERT"):
                print("note: ICEBOW_WIN_SIGN_CERT is not set, so the Windows build is not signed and SmartScreen will ask")
            return
        if not (os.environ.get("ICEBOW_MAC_SIGN_IDENTITY") or os.environ.get("DEVELOPER_ID_APPLICATION")):
            self.problem('no signing identity: set DEVELOPER_ID_APPLICATION to "Developer ID Application: …" '
                         "(security find-identity -v -p codesigning lists yours)")
        profile = os.environ.get("ICEBOW_NOTARY_PROFILE", "Icebow")
        if ask("xcrun", "notarytool", "history", "--keychain-profile", profile)[0] is None:
            self.problem(f"the notarytool profile {profile} does not work: xcrun notarytool store-credentials {profile}")
        if platform.machine() != "arm64":
            self.problem("the Mac build is for Apple silicon, and this Mac is not")
        if not os.environ.get("ICEBOW_ANDROID_KEYSTORE"):
            print("note: ICEBOW_ANDROID_KEYSTORE is not set, so this release has no Android beta")
        elif not os.environ.get("ICEBOW_ANDROID_KEYSTORE_PASS") or not os.environ.get("ICEBOW_ANDROID_KEY_ALIAS"):
            self.problem("ICEBOW_ANDROID_KEYSTORE needs ICEBOW_ANDROID_KEYSTORE_PASS and ICEBOW_ANDROID_KEY_ALIAS")

    def build(self, wanted):
        android = [name for name in wanted if name.endswith(".apk")]
        if len(wanted) > len(android):
            if self.system == "mac":
                run("bash", ROOT / "scripts/build-macos.sh", "release")
            else:
                shell = shutil.which("pwsh") or shutil.which("powershell")
                run(shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ROOT / "scripts/build-windows.ps1", "release")
        for name in android:
            run("bash", ROOT / "scripts/run-apk.sh", "--release", "--abi", "arm64-v8a", "--apk", OUT / name)
        missing = [name for name in wanted if not (OUT / name).is_file()]
        if missing:
            die(f"the build made no {', '.join(missing)}")
        if git("rev-parse", "HEAD") != self.commit or git("status", "--porcelain", "--untracked-files=normal"):
            die("the checkout changed while it was built, so what was built is not this commit; nothing was sent")

    def upload(self, paths):
        run("gh", "release", "upload", self.tag, "--repo", self.repo, "--clobber", *paths)

    def add_build(self, draft):
        have = set() if self.options.rebuild or not draft else {asset["name"] for asset in draft["assets"]}
        wanted = [name for name in self.files_here() if name not in have]
        if not wanted:
            info("the draft already has this computer's builds")
            return
        self.build(wanted)
        if not self.published():
            with tempfile.TemporaryDirectory() as folder:
                notes = Path(folder) / "notes.md"
                notes.write_text(section(self.version) + "\n", encoding="utf-8", newline="\n")
                run("gh", "release", "create", self.tag, "--repo", self.repo, "--draft", "--target", self.commit,
                    "--title", f"Icebow {self.version}", "--notes-file", notes)
        info(f"adding {len(wanted)} files to the draft")
        self.upload([OUT / name for name in wanted])

    def missing(self, draft):
        have = {asset["name"] for asset in draft["assets"]}
        return [name for name in mac_files(self.version) + windows_files(self.version) if name not in have]

    def finish(self, draft):
        """Signs the manifest of the draft's own files, tags the commit and publishes."""
        if not self.key.is_file():
            die(f"there is no update key at {self.key}, and installed copies refuse a manifest it did not sign. "
                "Run this on the computer that has it, or name it in ICEBOW_UPDATE_KEY")
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            files, made = folder / "files", folder / "made"
            files.mkdir()
            made.mkdir()
            info("downloading the draft's files, to sign what people will get")
            run("gh", "release", "download", self.tag, "--repo", self.repo, "--dir", files, "--pattern", "Icebow-*")
            updates = sorted(path for path in files.iterdir() if is_update(path.name))
            notes = ["--notes", ROOT / "release-notes/en.md"]
            for tag in LANGUAGES:
                notes += ["--notes", f"{tag}={ROOT / f'release-notes/{tag}.md'}"]
            run("nsh", "update-manifest", "--entry", ROOT, "--key", self.key, *notes, "--base-url",
                f"https://github.com/{self.repo}/releases/download/{self.tag}", "--out", made, *updates)
            manifest = json.loads((made / "latest.json").read_text(encoding="utf-8"))
            if manifest["version"] != self.version or len(manifest["platforms"]) != len(updates) or not (made / "latest.json.sig").is_file():
                die("the manifest is not of this release")
            sums = [f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}" for path in sorted(files.iterdir())
                    if "-symbols." not in path.name]
            (made / "SHA256SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8", newline="\n")
            self.upload(sorted(made.iterdir()))
        if ask("git", "rev-parse", "-q", "--verify", f"refs/tags/{self.tag}")[0] is None:
            run("git", "tag", "-a", self.tag, "-m", f"Icebow {self.version}", self.commit)
        run("git", "push", "origin", self.tag)
        run("gh", "release", "edit", self.tag, "--repo", self.repo, "--draft=false", "--latest", "--tag", self.tag)
        info(f"published https://github.com/{self.repo}/releases/tag/{self.tag}")

    def publish(self):
        self.check()
        if self.options.dry_run:
            print(f"\n--- notes of {self.version} ---\n{section(self.version) or '(none)'}\n---\n")
            print("would build here: " + ", ".join(self.files_here()))
            if self.problems:
                die(f"{len(self.problems)} problem(s) above would stop this release")
            info("dry run: nothing stops this release; nothing was built or sent")
            return
        if self.options.no_upload:
            self.build(self.files_here())
            info(f"built into {OUT}; nothing was sent")
            return
        self.add_build(self.published())
        draft = self.published()
        missing = self.missing(draft)
        if missing:
            other = "the PC" if any("windows" in name for name in missing) else "the Mac"
            info(f"the draft still needs {', '.join(missing)}: run this on {other}, at {self.commit[:7]}, to publish")
            return
        self.finish(draft)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
                                     usage="scripts/publish.py <version> [options]")
    parser.add_argument("version", nargs="?", help="the version, such as 0.2.0")
    parser.add_argument("-n", "--dry-run", action="store_true", help="check and show, build and send nothing")
    parser.add_argument("--no-upload", action="store_true", help="build only")
    parser.add_argument("--rebuild", action="store_true", help="build again what the draft already has")
    parser.add_argument("--allow-branch", action="store_true", help="release a branch other than main")
    parser.add_argument("--set-version", metavar="VERSION", help="write the version where it goes, and do nothing else")
    options = parser.parse_args()
    version = options.set_version or options.version
    if not version or (options.set_version and options.version):
        parser.error("name one version, such as 0.2.0")
    if not VERSION.fullmatch(version.removeprefix("v")):
        die(f"a version looks like 1.2.3, not {version}")
    if options.set_version:
        set_version(version.removeprefix("v"))
    else:
        Release(options).publish()


if __name__ == "__main__":
    main()
