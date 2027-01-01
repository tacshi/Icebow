<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="Icebow 图标：一个长着两只眼睛的小冰穹，头顶一道淡淡的彩虹，双手搭在工作台上">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  一个工作区，汇集你所有电脑上的所有编程智能体。
</p>

<p align="center">
  <a href="https://icebow.dev">官网</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">下载</a> ·
  <a href="../../CHANGELOG.md">更新内容</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">问题反馈</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="最新版本"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="检查"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Apache 许可证 2.0"></a>
  <a href="#系统要求"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 或更高版本"></a>
  <a href="#系统要求"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 或 11"></a>
  <a href="#手机和平板"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS 和 Android 测试版即将推出"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <b>简体中文</b> ·
  <a href="README.zh-Hant.md">繁體中文</a> ·
  <a href="README.ja.md">日本語</a> ·
  <a href="README.ko.md">한국어</a> ·
  <a href="README.fr.md">Français</a> ·
  <a href="README.es.md">Español</a>
</p>

说出你想要什么，选一个智能体，然后看着它工作。Icebow 让你已经在用的智能体（Claude Code、Codex、agy 等）在同一个应用里并肩运行，而它并不是 IDE。智能体运行在你自己的电脑上，由一个主机承载，关掉窗口也会继续工作。你可以从任何已配对的电脑或手机上查看它们、回复它们或开始新的工作；换到另一张桌子时，把会话一起带走。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="Icebow 中一个已完成的会话：左侧是两台电脑上的会话列表，中间是智能体的回答，右侧是它改动的代码行。" src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="概览：每个运行中的会话都是一张卡片，显示各个智能体正在做什么。" src="../screenshots/glance-light.webp">
</picture>

**概览**显示每个智能体正在做什么。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="智能体请求运行一条命令，并提供允许、始终允许和拒绝按钮。" src="../screenshots/approval-light.webp">
</picture>

**审批**集中在一处等你处理，手机上也能看到。

</td>
  </tr>
</table>

## 功能

### 在这里开始，在那里完成

**把进行中的会话移到你的另一台电脑，在那里继续。** 对话、文件、未推送的提交和画布都会一起带走，连你还没发出的消息也不例外。Claude Code 和 agy 会保留自己对工作的记忆，其他智能体则从一份前情回顾开始。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="把一个进行中的会话连同对话、未提交的改动和画布，从这台 Mac 移到 Attic 服务器。" src="../screenshots/move-demo-light.webp">
</picture>

- 可以立即移动，也可以等这一轮结束再移动。原来的电脑会把副本保留一周，所以移回来也很快。
- 用配对码配对电脑和手机。它们优先通过本地网络通信，其次是 Tailscale 或中继，通信内容全程端到端加密。
- 同一个项目在两台电脑上仍是一个项目，你可以从任意一台电脑在其中任何一台上开始工作。
- 你或团队负责人可以在已配对的电脑之间移动队友。负责人使用 `move_session` 工具来移动，并且会先问你，除非你允许它自行把队友移到那台电脑。看板帖子、提及和消息仍会送达移走的队友。负责人则留在看板所在的电脑上。

### 一个智能体，或一整个团队

**把大任务交给团队。** 负责人拆分任务、启动队友并汇总成果，一切都在大家都能看到的**团队看板**上进行：每项任务都有执行者、审查者、状态和它在等待的事项，最新进展也会随时出现。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="浏览一个运行中的智能体团队：分布在多台已配对电脑上的成员、支持 @提及的共享团队看板、分段任务列表，以及占满窗口的四列看板。" src="../screenshots/team-demo-light.webp">
</picture>

- 选择负责人可以使用的模型和推理强度。它会按工作需要启动相应数量的队友，并在有帮助时为每个队友分配独立的文件夹。
- 为每个提供商分别设置：智能体可以自行启动、必须先问你，还是只能由你启动。
- 想听听不同意见时，用 `@` 在副会话中询问另一个智能体；或者用 `/btw` 顺便问点别的，都不会打断手头的工作。

### 把电脑装进口袋

**用手机工作，无需额外的远程桌面应用。** 直接在 iPhone、iPad 或 Android 上跟进会话、处理守护审核的审批、管理团队并控制你的电脑。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="iPhone 上的 Icebow：已配对电脑上的实时会话列表、一张守护审核审批卡片，以及移动端的智能体团队任务面板。" src="../screenshots/mobile-light.webp">
</picture>

- **内置远程屏幕与系统提示控制。** 直接在 Icebow 里查看和点击 Mac 或 Windows 的屏幕，无需 RustDesk、UU 远程或 TeamViewer，这样你就能远程处理 macOS TCC 隐私对话框和 Windows UAC/安全提示。如果 Mac 已锁定，在 iPhone 上用一次 Face ID 即可解锁；需要使用屏幕的智能体也可以请你解锁。
- **内置模拟器控制。** 操作智能体正在使用的 iOS 模拟器和 Android 模拟器：点按、截屏、旋转、锁屏、切换浅色和深色模式，以及打开应用切换器。
- **加密推送通知与 Rex 终端。** 会话完成或需要你时会收到通知，并可直接在通知里允许或拒绝；还能通过 Tailscale 在任何设备上查看持久运行的 Rex 服务器终端。

### 所有智能体，额度用完也能继续

**支持 Icebow 认识的全部 20 个智能体，以及任何其他支持 [Agent Client Protocol](https://agentclientprotocol.com) 的智能体：** Claude Code、Codex、agy（Google 的 Antigravity CLI）、OpenCode、Grok Build、GitHub Copilot、Pi、Factory Droid、Amp、Trae、OMP、Kiro、Qwen Code、Kimi Code、Cline、Auggie、Kilo Code、Mistral Vibe、Junie 和 Devin。

- 使用你自己的登录和套餐，以及你已安装的各个智能体；其中大多数也可以改用由 Icebow 保持更新的版本。
- 圆环显示 Claude Code、Codex 和 agy 套餐的剩余额度。某个智能体额度用完时，会话会按你设定的顺序换下一个继续，或者先停下来问你。
- 导入你在 Claude Code 和 Codex 中已有的会话。

### 可跟进、可回退、可交付的工作

- **跟进。** 概览显示每个智能体正在做什么。在会话中，你能实时看到每个步骤、命令、编辑、计划和图片。
- **互不干扰。** 每个会话都可以有自己的文件夹（一个 git 工作树），所以多个会话能同时在一个仓库里工作。
- **回退。** 回到之前的某条消息，文件也恢复到当时的样子。
- **交付。** 提交、推送、创建拉取请求、放弃或贮藏改动，都不必麻烦智能体。在 GitHub、GitLab、Codeberg、Gitea、Forgejo、Bitbucket 上阅读、审查和合并，借助插件还支持 Azure DevOps。PR 监视会跟进检查，在检查失败时唤醒智能体，并在检查通过后合并（如果你这样吩咐过）。
- **会话旁边：** 可编辑的文件、[Ghostty](https://ghostty.org) 的终端、开发服务器的预览，内置 HTTPS **预览隧道**（通过 Tailscale Serve 仅对你的 tailnet 开放，或通过 Cloudflare Tunnel 公开），以及**画布**，即智能体为你制作的交互式页面。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="Icebow 的侧面板依次展示：智能体制作的交互式画布模拟器、带有 Tailscale 私有和 Cloudflare 公开 HTTPS 网址的内置预览隧道、内联的改动对比，以及正在运行测试的内嵌 Ghostty 终端。" src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="智能体在会话旁边制作的交互式潮汐模拟器画布。" src="../screenshots/canvas-light.webp">
</picture>

**交互式画布**让智能体在对话旁边直接制作实时模拟器、图表和原型。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="内置预览隧道面板，显示本地开发服务器的 Tailscale 私有和 Cloudflare 公开 HTTPS 网址。" src="../screenshots/tunnel-light.webp">
</picture>

**内置预览隧道**一键通过 HTTPS 分享本地开发服务器，可以仅对你的 tailnet 开放，也可以公开。

</td>
  </tr>
</table>

- **再找回来。** 搜索一个或所有对话。智能体也能回顾过去，了解当时决定了什么、为什么这样决定。
- **定时运行。** 每个工作日 9:00 启动一个会话，或在你设定的时段内每隔几小时启动一次。可以先做一次快速检查，没事可做就跳过；安静的任务只在有事需要你时才通知你。
- **开口就能改设置。** 告诉智能体你想让 Icebow 有什么不同。无害的设置会立即更改，并可撤销；其余的会先问你。

### 插件，各守本分

Icebow 自带十二个插件：

| | |
|---|---|
| **Linear**、**Notion**、**Figma**、**Jira 和 Confluence** | 在会话中查找事项、页面和设计，创建事项和页面，并对设计发表评论 |
| **Slack** 和 **Discord** | 在频道或私信中与智能体对话。Discord 会实时显示它的步骤 |
| **Azure DevOps** | 它的仓库和拉取请求，与你其他代码托管平台的并列显示 |
| **移动端 OTA 安装器** | 构建你的 `.ipa` 或 `.apk`，通过链接或二维码安装到手机上 |
| **预览隧道** | 通过 HTTPS 打开开发服务器，仅供你的 tailnet 使用，或供任何拿到链接的人使用 |
| **Soniox** | 边说边显示文字的听写 |
| **语音识别服务器** | 使用你自己的语音识别服务器听写，例如 Whisper，或任何兼容 OpenAI API 的服务器 |
| **TV Remote** | 坐在沙发上用小米或 Android TV 遥控器操作 Icebow，按键可自定义 |

也可以自己编写。插件可以添加工具、按钮、画布、定时任务、声音和通知，通过 Webhook 接收其他服务的消息，还能把语音转成文字。插件的程序在沙盒中运行，只能访问它申请的服务器，安装前你就能看到是哪些：[插件能做什么](../plugin-abilities.md)。

### 运行什么，由你决定

- **守护审核（Guardian）** 会放行安全的本地操作（读取、编辑、构建和测试），其余的都会问你。合并、强制推送和删除始终会询问。
- **只属于你。** 你的代码、会话和密钥都留在你的电脑上。没有 Icebow 账户，Icebow 也不收集任何关于你的信息：[PRIVACY.md](../../PRIVACY.md)。

### 融入你的环境

- 在每个平台上都是原生应用，可用键盘和屏幕阅读器操作。
- 在 Linux 服务器上，主机无需屏幕即可运行；任何主机都能在浏览器中打开 Icebow，无需安装应用。
- **保持唤醒**会在智能体工作时让电脑保持唤醒，如果你愿意，也可以让显示器保持点亮。
- 浅色和深色模式、你喜欢的强调色、多种主题、自选背景图片，并可为拉丁文字、中日韩文字和代码分别设置字体。
- 提供 English、简体中文、繁體中文、日本語、한국어、Français 和 Español。

## 安装

从 [icebow.dev](https://icebow.dev) 或[最新版本](https://github.com/tacshi/Icebow/releases/latest)页面下载 Icebow：

| | 文件 |
|---|---|
| **Mac**，Apple 芯片 | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**，x64 | `Icebow-<version>-windows-x64-setup.exe` |

Windows 安装程序尚未签名，所以 SmartScreen 会先询问：选择**更多信息**，然后选择**仍要运行**。此后 Icebow 会自行更新，更新包均由它自己的密钥签名。

然后打开 Icebow。它会找到你电脑上的智能体，帮你登录，并可按需导入以前的会话。要添加手机或第二台电脑，请打开**设置 → 设备**进行配对。

### Linux 电脑或服务器

在那里运行主机，无需屏幕，然后从其他设备上的 Icebow 使用它：

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

它会自行启动，并显示一个用于配对的代码。详见[自行运行 Icebow 的各个部分](../self-hosting.md)。

### 手机和平板

iPhone 和 iPad 测试版（通过 TestFlight）以及 Android 测试版（APK）即将推出。[icebow.dev/download](https://icebow.dev/download) 会说明各版本何时开放以及如何获取。它们用来显示和操作你电脑上的会话，因此需要与一台电脑配对。

### 系统要求

- macOS 14 或更高版本，或 Windows 10（1809）或更高版本
- 手机和平板测试版：iOS 或 iPadOS 15 或更高版本，或 Android 8 或更高版本
- [Git](https://git-scm.com)，以及至少一个智能体的账户

## 文档

以下文档为英文。

- [插件能做什么](../plugin-abilities.md)，以及[语音识别插件](../speech-plugins.md)
- [自行运行 Icebow 的各个部分](../self-hosting.md)：服务器上的主机、你自己的中继，以及推送、登录和 Webhook 服务
- [开发 Icebow](../development.md)：从源代码运行、代码结构，以及各平台的构建方式
- [发布](../releasing.md)：一个版本如何发布

## 参与贡献

欢迎通过 [issue](https://github.com/tacshi/Icebow/issues) 报告问题和提出想法，也欢迎通过拉取请求提交改动，方法见 [CONTRIBUTING.md](../../CONTRIBUTING.md)。如果发现安全问题，请[私下报告](../../SECURITY.md)。

## 致谢

Icebow 基于 [NSH](https://nsh.dev)、[Ghostty](https://ghostty.org) 的终端、[iroh](https://iroh.computer)、[Tailscale](https://tailscale.com) 和 [Agent Client Protocol](https://agentclientprotocol.com) 构建，并使用了 [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt) 中列出的库。

## 许可证

[Apache 许可证 2.0](../../LICENSE)。Icebow 所支持的智能体和服务的名称与标志归各自所有者所有，这些所有者与 Icebow 没有关联。
