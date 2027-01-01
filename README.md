<p align="center">
  <img src="src/presence/app_icon/glacier.png" width="144" height="144" alt="Icebow's icon: a small dome of ice with two eyes under a pale rainbow, its hands on a workbench">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  One workspace for all your coding agents, on all your computers.
</p>

<p align="center">
  <a href="https://icebow.dev">Website</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">Download</a> ·
  <a href="CHANGELOG.md">What's new</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">Issues</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="Latest release"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="Checks"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Apache License 2.0"></a>
  <a href="#requirements"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 or later"></a>
  <a href="#requirements"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 or 11"></a>
  <a href="#phones-and-tablets"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS and Android, betas coming soon"></a>
</p>

<p align="center">
  <b>English</b> ·
  <a href="docs/readme/README.zh-Hans.md">简体中文</a> ·
  <a href="docs/readme/README.zh-Hant.md">繁體中文</a> ·
  <a href="docs/readme/README.ja.md">日本語</a> ·
  <a href="docs/readme/README.ko.md">한국어</a> ·
  <a href="docs/readme/README.fr.md">Français</a> ·
  <a href="docs/readme/README.es.md">Español</a>
</p>

Say what you want, pick an agent, and watch it work. Icebow runs the agents you already use, Claude Code,
Codex, agy and others, side by side in one app that is not an IDE. They run on your own computers, in a host
that carries on when you close the window. Look in on them, answer them or start new work from any computer or
phone you have paired, and when you change desks, take the session with you.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/changes-dark.webp">
  <img alt="Icebow with a finished session open: the list of sessions from two computers on the left, the agent's answer in the middle and the lines it changed on the right." src="docs/screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/glance-dark.webp">
  <img alt="Overview: every running session as a card, with what each agent is doing now." src="docs/screenshots/glance-light.webp">
</picture>

**Overview** shows what every agent is doing now.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/approval-dark.webp">
  <img alt="An agent asks to run a command, with buttons to allow it, always allow it or deny it." src="docs/screenshots/approval-light.webp">
</picture>

**Approvals** wait in one place, and on your phone.

</td>
  </tr>
</table>

## Features

### Start here, finish there

**Move a live session to another of your computers and go on there.** Its conversation, files, unpushed commits and
canvases go along, and so does the message you had not sent yet. Claude Code and agy keep their own memory of the work.
Any other agent starts from a recap of what was said and done.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/move-demo-dark.webp">
  <img alt="Moving a live session with its conversation, uncommitted diffs and canvases from This Mac to Attic server." src="docs/screenshots/move-demo-light.webp">
</picture>

- Move now, or when the turn is over. The first computer keeps its copy for a week, so moving back is quick.
- Pair computers and phones with a code. They talk over your local network first, then Tailscale or a relay, and what
  they say is encrypted from end to end.
- A project that is on two computers is one project, and you can start work on either from the other.
- You or the team lead can move teammates between paired computers. The lead does it with the `move_session` tool, and
  asks you first unless you let it move them to that computer by itself. Board posts, mentions and messages still reach a
  teammate that moved. The lead stays with the board.

### One agent, or a whole team

**Give a large job to a team.** A lead splits it up, starts teammates and brings their work together, on a **Team
Board** you can all see: tasks with an owner, a reviewer, a status and what they wait for, and news as it happens.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/team-demo-dark.webp">
  <img alt="Walking through a live Agent Team: roster across paired computers, shared Team Board with @mentions, segmented task list, and full-window 4-column Kanban board." src="docs/screenshots/team-demo-light.webp">
</picture>

- Choose the models and efforts the lead may use. It starts as many of each as the work needs, with a folder of its own
  for each where that helps.
- Say for each provider whether agents may start it by themselves, have to ask you, or leave it to you.
- For a second opinion, ask another agent in a side chat with `@`, or ask something on the side with `/btw`, without
  disturbing the work.

### Your computers in your pocket

**Work from your phone, with no extra remote-desktop app.** Follow sessions, answer Guardian approvals, manage teams and
control your computers directly from iPhone, iPad or Android.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/mobile-dark.webp">
  <img alt="Icebow on iPhone showing the live session list across paired computers, a Guardian approval card, and the mobile Agent Team tasks sheet." src="docs/screenshots/mobile-light.webp">
</picture>

- **Built-in remote screen & OS prompt control.** See and click your Mac or Windows screen directly inside Icebow—no
  RustDesk, UU Remote or TeamViewer needed—so you can approve macOS TCC privacy dialogs and Windows UAC/security prompts
  remotely. If a Mac is locked, one Face ID on your iPhone unlocks it, and an agent that needs the screen can ask you to.
- **Built-in simulator control.** Use the iOS Simulator and Android Emulator your agent is working in: tap, take a
  screenshot, rotate, lock, switch light and dark, and open the app switcher.
- **Sealed push notices & Rex terminals.** Hear when a session finishes or needs you and allow or deny from the notice,
  and follow persistent Rex server terminals from any device over Tailscale.

### Every agent, and a way on when one runs out

**All 20 agents Icebow knows, and any other that speaks the [Agent Client Protocol](https://agentclientprotocol.com):**
Claude Code, Codex, agy (Google's Antigravity CLI), OpenCode, Grok Build, GitHub Copilot, Pi, Factory Droid, Amp, Trae,
OMP, Kiro, Qwen Code, Kimi Code, Cline, Auggie, Kilo Code, Mistral Vibe, Junie and Devin.

- Your own sign-ins and plans, with the copy of each agent you have installed, or for most of them one that Icebow keeps
  up to date.
- Rings show what is left of your Claude Code, Codex and agy plans. When an agent runs out, the session goes on with the
  next one in the order you set, or waits and asks you first.
- Bring in the sessions you already have from Claude Code and Codex.

### Work you can follow, rewind and ship

- **Follow it.** Overview shows what every agent is doing now. In a session you see each step, command, edit, plan and
  picture as it happens.
- **Keep work apart.** Each session can have a folder of its own (a git worktree), so several can work in one repository
  at once.
- **Rewind.** Go back to an earlier message, with the files as they were then.
- **Ship it.** Commit, push, open a pull request, discard or stash without asking the agent. Read, review and merge on
  GitHub, GitLab, Codeberg, Gitea, Forgejo, Bitbucket and, with its plugin, Azure DevOps. PR Watch follows the checks,
  wakes the agent when one fails, and merges once they pass if you told it to.
- **Beside the session:** files you can edit, [Ghostty](https://ghostty.org)'s terminal, a preview of your dev server
  with built-in HTTPS **Preview Tunnel** (private to your tailnet via Tailscale Serve, or public via Cloudflare Tunnel),
  and **Canvases**, interactive pages an agent makes for you.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/stage-demo-dark.webp">
  <img alt="Icebow's side panel cycling through an interactive agent-built Canvas simulator, built-in Preview Tunnel with private Tailscale and public Cloudflare HTTPS URLs, inline Changes diff, and embedded Ghostty terminal running tests." src="docs/screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/canvas-dark.webp">
  <img alt="Interactive Tide Simulator Canvas built by an agent right beside the session." src="docs/screenshots/canvas-light.webp">
</picture>

**Interactive Canvases** let agents build live simulators, charts and prototypes right beside chat.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/tunnel-dark.webp">
  <img alt="Built-in Preview Tunnel panel showing private Tailscale and public Cloudflare HTTPS URLs for local dev servers." src="docs/screenshots/tunnel-light.webp">
</picture>

**Built-in Preview Tunnels** share local dev servers over HTTPS—privately to your tailnet or publicly—with one click.

</td>
  </tr>
</table>

- **Find it again.** Search one conversation or all of them. Agents can look back too, to see what was decided and why.
- **On a schedule.** Start a session every weekday at 9:00, or every few hours within the hours you set. A quick check
  first can skip a run that has nothing to do, and a quiet one tells you only when something needs you.
- **Settings by asking.** Tell an agent what you want different in Icebow. Harmless settings change at once, with an
  Undo, and the rest ask you first.

### Plugins, kept in their place

Twelve come with Icebow:

| | |
|---|---|
| **Linear**, **Notion**, **Figma**, **Jira and Confluence** | Look up issues, pages and designs from a session, create issues and pages, and comment on designs |
| **Slack** and **Discord** | Talk to an agent from a channel or a direct message. Discord shows its steps as they happen |
| **Azure DevOps** | Its repositories and pull requests beside those of your other code hosts |
| **Mobile OTA Installer** | Build your `.ipa` or `.apk` and install it on your phone from a link or QR code |
| **Preview Tunnel** | Open a dev server over HTTPS, for your tailnet alone or for anyone with the link |
| **Soniox** | Dictation that shows your words as you speak |
| **Speech Server** | Dictation by a speech server of your own, such as Whisper, or any with OpenAI's API |
| **TV Remote** | Drive Icebow from the sofa with a Xiaomi or Android TV remote, with keys you can change |

Or write your own. A plugin can add tools, buttons, canvases, schedules, sounds and notices, hear from other services by
webhook, and turn speech into text. Its programs run in a sandbox, and reach only the servers it asked for, which you
see before you install it: [what a plugin can do](docs/plugin-abilities.md).

### You decide what runs

- **Guardian** lets safe local work through (reads, edits, builds and tests) and asks you about the rest. Merges,
  force-pushes and deletions always ask.
- **Yours alone.** Your code, sessions and keys stay on your computers. There is no Icebow account, and Icebow collects
  nothing about you: [PRIVACY.md](PRIVACY.md).

### Made to fit in

- Native on every platform, and usable by keyboard and screen reader.
- On a Linux server the host runs with no screen, and any host can open Icebow in a browser, where there is no app to
  install.
- **Keep awake** holds the computer awake while agents work, and the display too if you like.
- Light and dark, your accent colour, a choice of themes, a picture of your own behind it all, and separate fonts for
  Latin text, for Chinese, Japanese and Korean, and for code.
- In English, 简体中文, 繁體中文, 日本語, 한국어, Français and Español.

## Install

Download Icebow from [icebow.dev](https://icebow.dev) or the
[latest release](https://github.com/tacshi/Icebow/releases/latest):

| | File |
|---|---|
| **Mac**, Apple silicon | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**, x64 | `Icebow-<version>-windows-x64-setup.exe` |

The Windows installer is not signed yet, so SmartScreen asks first: choose **More info**, then **Run anyway**.
Icebow updates itself after that, from releases signed with its own key.

Then open Icebow. It finds the agents on your computer, helps you sign in to them, and brings in earlier
sessions if you like. To add a phone or a second computer, open **Settings → Devices** and pair it.

### A Linux computer or server

Run the host there, with no screen, and use it from Icebow on your other devices:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

It starts on its own and prints a code to pair with. More in [running parts of Icebow yourself](docs/self-hosting.md).

### Phones and tablets

Betas for iPhone and iPad (through TestFlight) and for Android (as an APK) are on their way.
[icebow.dev/download](https://icebow.dev/download) says when each is open and how to get it. They show and drive the
sessions on your computers, and need one to pair with.

### Requirements

- macOS 14 or later, or Windows 10 (1809) or later
- For the phone and tablet betas: iOS or iPadOS 15 or later, or Android 8 or later
- [Git](https://git-scm.com), and an account with at least one agent

## Documentation

- [What a plugin can do](docs/plugin-abilities.md), and [speech recognition plugins](docs/speech-plugins.md)
- [Running parts of Icebow yourself](docs/self-hosting.md): a host on a server, a relay of your own, and the
  push, sign-in and webhook services
- [Developing Icebow](docs/development.md): run it from source, how it is laid out, and how each platform is built
- [Releasing](docs/releasing.md): how a version goes out

## Contributing

Bug reports and ideas are welcome as [issues](https://github.com/tacshi/Icebow/issues), and changes as pull
requests: [CONTRIBUTING.md](CONTRIBUTING.md) says how. For a security problem, please
[report it privately](SECURITY.md).

## Thanks

Icebow is built with [NSH](https://nsh.dev), [Ghostty](https://ghostty.org)'s terminal,
[iroh](https://iroh.computer), [Tailscale](https://tailscale.com) and the
[Agent Client Protocol](https://agentclientprotocol.com), and the libraries in
[THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

## License

[Apache License 2.0](LICENSE). The names and logos of the agents and services Icebow works with belong to their
owners, who are not affiliated with Icebow.
