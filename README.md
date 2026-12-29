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
  <a href="#phones-and-tablets"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta-8a8fa3" alt="iOS and Android, in beta"></a>
</p>

Say what you want, pick an agent, and watch it work. Icebow runs the agents you already use, Claude
Code, Codex, Antigravity and others, side by side in one app that is not an IDE. They run on your own
computers, in a host that carries on when you close the window, and you can look in on them, answer them
or start new work from any computer or phone you have paired.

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

### Every agent in one place

- Claude Code, Codex, Antigravity, OpenCode, Grok Build, GitHub Copilot, Pi, Factory Droid, Amp, Trae, OMP,
  Gemini CLI, Kiro, Qwen Code, Kimi Code, Cline, Auggie, Kilo Code, Mistral Vibe, Junie and Devin, and any other agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com). Icebow uses
  the copy you have installed, or keeps one of its own up to date.
- Your own sign-ins and plans. Each account shows what it has left, and a session can carry on with another
  agent when one runs out.
- Ask a second agent from inside a session with `@`, or let several work as a team with a shared board.
- Bring in the sessions you already have from Claude Code and Codex.

### Work you can follow

- Each session's steps, commands, edits, plans and pictures as they happen, and the files, changes and pages it
  leaves behind.
- A folder of its own for each session (a git worktree), so several can work in one repository at once.
- Commit, push and open a pull request without asking the agent. Discard or stash what you do not want, or go back to
  an earlier message with the files as they were then.
- Find words in a conversation, or in all of them. Agents can look back at earlier sessions too, to see what was
  decided and why, which sessions changed a file, and whether an error came up before.
- Work that begins by itself at the times you choose, such as every weekday at 9:00.
- Terminals, a file browser you can edit in, a preview of your dev server and Canvases, pages an agent draws for you, beside
  the session.
- Pull requests and issues of GitHub, GitLab, Codeberg, Gitea, Forgejo and Bitbucket: read, review, watch the
  checks, and merge.

### All your computers as one

- Pair devices with a code. They find each other on your network, over Tailscale, or through a relay, and what
  they say is encrypted from end to end.
- Start work on any of them from any other. A project that is on two computers is one project.
- Open a computer's sessions in a browser, where there is no app to install.
- Phones hear when a session finishes or needs you, and you can answer from the notice.

### You decide what runs

- Guardian lets safe local work through (reads, edits, builds and tests) and asks you about the rest. Merges,
  force-pushes and deletions always ask.
- Your code, sessions and keys stay on your computers. There is no Icebow account, and Icebow collects nothing
  about you: [PRIVACY.md](PRIVACY.md).

### Made to fit in

- Native on every platform, in light and dark, with your accent colour, a choice of themes or a picture of your own behind
  it all, and usable by keyboard and screen reader.
- In English, 简体中文, 繁體中文, 日本語, 한국어, Français and Español.
- Plugins for Linear, Notion, Slack, Discord, Figma, Jira and Confluence, Azure DevOps and more, or your own.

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

The iPhone, iPad and Android apps are in beta. They show and drive the sessions on your computers, and need one
to pair with. The [website](https://icebow.dev/download) has the current way to get each.

### Requirements

- macOS 14 or later, or Windows 10 (1809) or later
- For the betas: iOS or iPadOS 15 or later, or Android 8 or later
- [Git](https://git-scm.com), and an account with at least one agent

## Documentation

- [Running parts of Icebow yourself](docs/self-hosting.md): a host on a server, a relay of your own, and the
  push and sign-in services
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
