# Releasing Icebow

Releases are built and signed on your own Mac and PC, so no key is ever on GitHub. GitHub only runs the checks.

## A release, step by step

1. **Set the version** and commit it: `scripts/publish.py --set-version 0.2.0` writes it everywhere. Then write its
   `## 0.2.0` section in `CHANGELOG.md` (the notes on GitHub) and `release-notes/` in each language (what the app
   shows under *What's new*). After a change of dependencies, run `scripts/notices.py`.
2. **Merge to main and push**, then run every check on that commit and wait for them to pass:
   `gh workflow run checks.yml --ref main`. A pull request only gets the quick ones.
3. **On the Mac**: `scripts/publish.py 0.2.0`. It builds, signs and notarizes the Mac app, and the Android beta if its
   key is set, and leaves them on a draft release.
4. **On the PC**, at the same commit: `python scripts\publish.py 0.2.0`. It builds the Windows app and adds it. The draft
   is then complete, so it signs the updates' manifest, tags the commit and publishes.
5. **iPhone and iPad**: `scripts/publish-testflight.sh` on the Mac.

Steps 3 and 4 work in either order: whichever comes second publishes, and needs the update key. `--dry-run` checks
everything first and sends nothing. A run that stopped can be run again.

Installed copies ask for `latest.json` of the latest release within half a day and offer the update. A release that is
bad can't be taken back from those who have it: release a newer version.

## Setting up, once

### The update key

`~/.icebow-release/updater.secret` signs every update, and its public half is in `nsh.json`. **Keep a copy somewhere
safe, such as a password manager.** Without it no installed copy can ever be updated again, and whoever has it can send
an update to everyone. Copy it to the computer that runs the last step.

### Mac

- A *Developer ID Application* certificate in the keychain, named in the shell's profile:
  `export DEVELOPER_ID_APPLICATION="Developer ID Application: …"`
- Notarizing: `xcrun notarytool store-credentials Icebow`, with your Apple ID, team and an app-specific password
- `nsh`, Rust, Go, Python 3 and `gh auth login`

### Windows

- `nsh`, Rust, Go, Python 3, [Inno Setup 6](https://jrsoftware.org/isinfo.php) and `gh auth login`
- Signing takes a code signing certificate, named in `ICEBOW_WIN_SIGN_CERT`. Without one SmartScreen warns each person
  who downloads the installer. Azure Artifact Signing and the certificate authorities sell them.

### Android beta

The APK's key is for the app's whole life: an update signed with another one won't install. Make it once, on the Mac,
and keep a copy beside the update key:

```sh
keytool -genkeypair -v -keystore ~/.icebow-release/android.keystore -alias icebow \
  -keyalg RSA -keysize 4096 -validity 10000
export ICEBOW_ANDROID_KEYSTORE=~/.icebow-release/android.keystore
export ICEBOW_ANDROID_KEY_ALIAS=icebow
export ICEBOW_ANDROID_KEYSTORE_PASS=…
```

An installed beta updates itself from each release.

Android now asks that an app's developer be [verified](https://developer.android.com/developer-verification). It began on
30 September 2026 in Brazil, Indonesia, Singapore and Thailand, with apps from participating stores, and is reaching every
country and every way to install an app in the course of 2027. Where it applies, an app that isn't registered installs only
through Android's *advanced flow*, where the person accepts the risk, or with `adb`. So register `dev.icebow.app` with this
key before the beta goes out: in the Play Console, or in the Android Developer Console for apps outside Play.

### TestFlight

1. At [developer.apple.com](https://developer.apple.com/account/resources), under **Identifiers**, make `dev.icebow.app` (with Push
   Notifications and App Groups), `dev.icebow.app.notices` and `dev.icebow.app.widgets` (with App Groups), all three in
   the group `group.dev.icebow.app`.
2. Under **Profiles**, make an *App Store Connect* profile for each, download and open them. Xcode → Settings → Accounts →
   Manage Certificates makes the *Apple Distribution* certificate they need.
3. In [App Store Connect](https://appstoreconnect.apple.com), make the app, and in **TestFlight** a group named `Beta`.
4. Install [`asc`](https://asccli.sh), run `asc auth login`, and `export ASC_APP_ID=…`, the app's Apple ID.
5. For a public link, turn it on in the group. Apple reviews the first build given to people outside your team.

App Store Connect asks about encryption with the first build. Icebow uses standard, published encryption (TLS, QUIC,
ChaCha20-Poly1305), and the answer is yours to give.

## Google Play

Not needed for the beta, which is the APK on GitHub. When you want Icebow on Google Play:

1. **Finish the account.** In the [Play Console](https://play.google.com/console), verify who you are and your device. A
   personal account made after 13 November 2023 must
   [test with 12 people for 14 days](https://support.google.com/googleplay/android-developer/answer/14151465) before it may
   publish, so begin that early (step 6). An organization's account need not.
2. **Raise the target.** New apps must
   [target Android 16](https://support.google.com/googleplay/android-developer/answer/11926878): install the SDK platform 36, add
   `"targetSdk": 36` under `"android"` in `nsh.json`, and try the app on an Android 16 phone. Windows go edge to edge there
   and the back gesture changes, so look at both.
3. **Make the app**: **Create app**, name *Icebow*, *App*, *Free*.
4. **Choose the signing key.** Under **Test and release → App integrity**, before the first upload, choose to use your own
   key and give it `android.keystore`. Google Play then signs with the key the beta has, so people can move from one to
   the other without removing the app.
5. **Build the bundle**: `scripts/run-apk.sh --aab build/Icebow.aab`.
6. **Test it.** Under **Testing → Internal testing**, make a release, upload the bundle and add yourself: it is there in
   minutes. Then **Closed testing**, with your 12 people's addresses or a Google Group, who each open the link and join.
7. **Answer the forms** under **Policy → App content**: the privacy policy is `https://icebow.dev/privacy`; no ads; data safety
   as in [PRIVACY.md](../PRIVACY.md) (nothing is collected; the push token is passed on and not kept); content rating;
   audience 18 and over is the simplest. For **App access**, say that the app needs a computer to pair with, and give the
   reviewers a video or a way to see it working. The camera reads pairing codes, and the microphone is for dictation.
8. **Write the listing**: a 512 px icon (`src/presence/app_icon/glacier-square.png`, made smaller), a 1024 × 500 picture, at
   least two phone screenshots, a short description of 80 characters and a full one.
9. **Ask for production** once the test is over: **Dashboard → Apply for production**, answer how the test went, and wait for
   the review, usually a few days. Then make a **Production** release from the same bundle, to 20% of people at first.

Each upload needs a higher `"build"` in `nsh.json`, which `scripts/publish.py --set-version` counts up. An app from Google
Play must be updated by Google Play: before step 9, that build has to leave out Icebow's own updates.

## The relay

`icebow-relay`'s programs and image are made by the *Release icebow-relay* workflow: run it by hand, or push a tag such as
`relay-v0.1.0`. `scripts/install-relay.sh` needs it run once.

## The Linux host

The packages that `scripts/install-host.sh` downloads are made by the *Release Icebow's Linux host* workflow, for amd64 and
arm64: run it by hand to update `host-latest`, or push a tag such as `host-v0.1.0`. The installer needs it run once.

## Icebow in a browser

Every host carries it, so each build of the apps and of the Linux host takes it along. `scripts/build-web.sh` makes it in
`build/web`: a Mac's release and the Linux packages run that themselves, and a Windows release stops when it is not there
or was made from other source (run it in Git Bash, or copy the whole `build/web` from another computer at the same
commit). It needs `nsh`, Rust's `wasm32-unknown-unknown` target,
and a clang that builds for it with its `llvm-ar`: `brew install llvm@22 brotli` on a Mac, as Apple's comes without one,
and `apt-get install clang llvm brotli` on Debian or Ubuntu. Without `brotli` the site is packed with gzip alone.
