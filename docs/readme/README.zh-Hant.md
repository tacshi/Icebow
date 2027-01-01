<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="Icebow 圖示：一個長著兩隻眼睛的小冰穹，頭頂一道淡淡的彩虹，雙手搭在工作台上">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  一個工作區，匯集你所有電腦上的所有程式設計代理。
</p>

<p align="center">
  <a href="https://icebow.dev">官網</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">下載</a> ·
  <a href="../../CHANGELOG.md">更新內容</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">問題回報</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="最新版本"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="檢查"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Apache 授權條款 2.0"></a>
  <a href="#系統需求"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 或以上版本"></a>
  <a href="#系統需求"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 或 11"></a>
  <a href="#手機和平板"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS 和 Android 測試版即將推出"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <a href="README.zh-Hans.md">简体中文</a> ·
  <b>繁體中文</b> ·
  <a href="README.ja.md">日本語</a> ·
  <a href="README.ko.md">한국어</a> ·
  <a href="README.fr.md">Français</a> ·
  <a href="README.es.md">Español</a>
</p>

說出你想要什麼，選一個代理，然後看著它工作。Icebow 讓你已經在用的代理（Claude Code、Codex、agy 等）在同一個應用程式裡並肩執行，而它並不是 IDE。代理在你自己的電腦上執行，由一個主機承載，關掉視窗也會繼續工作。你可以從任何已配對的電腦或手機上查看它們、回覆它們或開始新的工作；換到另一張桌子時，把工作階段一起帶走。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="Icebow 中一個已完成的工作階段：左側是兩部電腦上的工作階段列表，中間是代理的回答，右側是它變更的程式碼行。" src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="總覽：每個執行中的工作階段都是一張卡片，顯示各個代理正在做什麼。" src="../screenshots/glance-light.webp">
</picture>

**總覽**顯示每個代理正在做什麼。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="代理要求執行一個指令，並提供允許、一律允許和拒絕按鈕。" src="../screenshots/approval-light.webp">
</picture>

**核准**要求集中在一處等你處理，手機上也看得到。

</td>
  </tr>
</table>

## 功能

### 在這裡開始，在那裡完成

**將進行中的工作階段移到你的另一部電腦，在那裡繼續。** 對話、檔案、未推送的提交和畫布都會一起帶走，連你還沒送出的訊息也不例外。Claude Code 和 agy 會保留自己對工作的記憶，其他代理則從一份前情回顧開始。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="將一個進行中的工作階段連同對話、未提交的變更和畫布，從這部 Mac 移到 Attic 伺服器。" src="../screenshots/move-demo-light.webp">
</picture>

- 可以立即移動，也可以等這一輪結束再移動。原來的電腦會將副本保留一週，所以移回來也很快。
- 用配對碼配對電腦和手機。它們優先透過區域網路通訊，其次是 Tailscale 或中繼，通訊內容全程端對端加密。
- 同一個專案在兩部電腦上仍是一個專案，你可以從任一部電腦在其中任何一部上開始工作。
- 你或團隊負責人可以在已配對的電腦之間移動隊友。負責人使用 `move_session` 工具來移動，並且會先問你，除非你允許它自行將隊友移到那部電腦。看板貼文、提及和訊息仍會送達移走的隊友。負責人則留在看板所在的電腦上。

### 一個代理，或一整個團隊

**把大任務交給團隊。** 負責人拆分任務、啟動隊友並彙整成果，一切都在大家都看得到的**團隊看板**上進行：每項任務都有執行者、審查者、狀態和它在等待的事項，最新進展也會隨時出現。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="瀏覽一個執行中的代理團隊：分布在多部已配對電腦上的成員、支援 @提及的共用團隊看板、分段任務列表，以及占滿視窗的四欄看板。" src="../screenshots/team-demo-light.webp">
</picture>

- 選擇負責人可以使用的模型和推理強度。它會依工作需要啟動相應數量的隊友，並在有幫助時為每個隊友分配獨立的資料夾。
- 為每個供應商分別設定：代理可以自行啟動、必須先問你，還是只能由你啟動。
- 想聽聽不同意見時，用 `@` 在副工作階段中詢問另一個代理；或者用 `/btw` 順便問點別的，都不會打斷手邊的工作。

### 把電腦裝進口袋

**用手機工作，無須額外的遠端桌面應用程式。** 直接在 iPhone、iPad 或 Android 上追蹤工作階段、處理守護審核的核准要求、管理團隊並控制你的電腦。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="iPhone 上的 Icebow：已配對電腦上的即時工作階段列表、一張守護審核核准卡片，以及行動版的代理團隊任務面板。" src="../screenshots/mobile-light.webp">
</picture>

- **內建遠端螢幕與系統提示控制。** 直接在 Icebow 裡查看和點按 Mac 或 Windows 的螢幕，無須 RustDesk、UU 遠端或 TeamViewer，這樣你就能遠端處理 macOS TCC 隱私權對話框和 Windows UAC/安全性提示。如果 Mac 已鎖定，在 iPhone 上用一次 Face ID 即可解鎖；需要使用螢幕的代理也可以請你解鎖。
- **內建模擬器控制。** 操作代理正在使用的 iOS 模擬器和 Android 模擬器：點按、截圖、旋轉、鎖定、切換淺色和深色模式，以及打開應用程式切換器。
- **加密推播通知與 Rex 終端機。** 工作階段完成或需要你時會收到通知，並可直接在通知中允許或拒絕；還能透過 Tailscale 在任何裝置上查看持續執行的 Rex 伺服器終端機。

### 所有代理，額度用完也能繼續

**支援 Icebow 認識的全部 20 個代理，以及任何其他支援 [Agent Client Protocol](https://agentclientprotocol.com) 的代理：** Claude Code、Codex、agy（Google 的 Antigravity CLI）、OpenCode、Grok Build、GitHub Copilot、Pi、Factory Droid、Amp、Trae、OMP、Kiro、Qwen Code、Kimi Code、Cline、Auggie、Kilo Code、Mistral Vibe、Junie 和 Devin。

- 使用你自己的登入和方案，以及你已安裝的各個代理；其中大多數也可以改用由 Icebow 保持更新的版本。
- 圓環顯示 Claude Code、Codex 和 agy 方案的剩餘額度。某個代理額度用完時，工作階段會依你設定的順序換下一個繼續，或者先停下來問你。
- 匯入你在 Claude Code 和 Codex 中已有的工作階段。

### 可追蹤、可倒回、可交付的工作

- **追蹤。** 總覽顯示每個代理正在做什麼。在工作階段中，你能即時看到每個步驟、指令、編輯、計畫和圖片。
- **互不干擾。** 每個工作階段都可以有自己的資料夾（一個 git 工作樹），所以多個工作階段能同時在一個儲存庫裡工作。
- **倒回。** 回到先前的某則訊息，檔案也恢復成當時的樣子。
- **交付。** 提交、推送、建立拉取請求、捨棄或暫存（stash）變更，都不必麻煩代理。在 GitHub、GitLab、Codeberg、Gitea、Forgejo、Bitbucket 上閱讀、審查和合併，借助外掛還支援 Azure DevOps。PR 監看會追蹤檢查，在檢查失敗時喚醒代理，並在檢查通過後合併（如果你這樣吩咐過）。
- **工作階段旁邊：** 可編輯的檔案、[Ghostty](https://ghostty.org) 的終端機、開發伺服器的預覽，內建 HTTPS **預覽通道**（透過 Tailscale Serve 僅對你的 tailnet 開放，或透過 Cloudflare Tunnel 公開），以及**畫布**，也就是代理為你製作的互動式頁面。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="Icebow 的側邊面板依序展示：代理製作的互動式畫布模擬器、帶有 Tailscale 私人和 Cloudflare 公開 HTTPS 網址的內建預覽通道、內嵌的變更對照，以及正在執行測試的內嵌 Ghostty 終端機。" src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="代理在工作階段旁邊製作的互動式潮汐模擬器畫布。" src="../screenshots/canvas-light.webp">
</picture>

**互動式畫布**讓代理在對話旁邊直接製作即時模擬器、圖表和原型。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="內建預覽通道面板，顯示本機開發伺服器的 Tailscale 私人和 Cloudflare 公開 HTTPS 網址。" src="../screenshots/tunnel-light.webp">
</picture>

**內建預覽通道**一鍵透過 HTTPS 分享本機開發伺服器，可以僅對你的 tailnet 開放，也可以公開。

</td>
  </tr>
</table>

- **再找回來。** 搜尋一個或所有對話。代理也能回顧過去，了解當時決定了什麼、為什麼這樣決定。
- **依排程執行。** 每個工作日 9:00 啟動一個工作階段，或在你設定的時段內每隔幾小時啟動一次。可以先做一次快速檢查，沒事可做就跳過；安靜的任務只在有事需要你時才通知你。
- **開口就能改設定。** 告訴代理你想讓 Icebow 有什麼不同。無害的設定會立即變更，並可還原；其餘的會先問你。

### 外掛，各守本分

Icebow 內建十二個外掛：

| | |
|---|---|
| **Linear**、**Notion**、**Figma**、**Jira 和 Confluence** | 在工作階段中查詢議題、頁面和設計，建立議題和頁面，並對設計留言 |
| **Slack** 和 **Discord** | 在頻道或私訊中與代理對話。Discord 會即時顯示它的步驟 |
| **Azure DevOps** | 它的儲存庫和拉取請求，與你其他程式碼託管平台的並列顯示 |
| **行動裝置 OTA 安裝器** | 建置你的 `.ipa` 或 `.apk`，透過連結或 QR code 安裝到手機上 |
| **預覽通道** | 透過 HTTPS 開啟開發伺服器，僅供你的 tailnet 使用，或供任何拿到連結的人使用 |
| **Soniox** | 邊說邊顯示文字的聽寫 |
| **語音辨識伺服器** | 使用你自己的語音辨識伺服器聽寫，例如 Whisper，或任何相容 OpenAI API 的伺服器 |
| **TV Remote** | 坐在沙發上用小米或 Android TV 遙控器操作 Icebow，按鍵可自訂 |

也可以自己撰寫。外掛可以加入工具、按鈕、畫布、排程、音效和通知，透過 Webhook 接收其他服務的訊息，還能將語音轉成文字。外掛的程式在沙箱中執行，只能存取它所要求的伺服器，安裝前你就能看到是哪些：[外掛能做什麼](../plugin-abilities.md)。

### 執行什麼，由你決定

- **守護審核（Guardian）** 會放行安全的本機操作（讀取、編輯、建置和測試），其餘的都會問你。合併、強制推送和刪除一律會詢問。
- **只屬於你。** 你的程式碼、工作階段和金鑰都留在你的電腦上。沒有 Icebow 帳號，Icebow 也不收集任何關於你的資訊：[PRIVACY.md](../../PRIVACY.md)。

### 融入你的環境

- 在每個平台上都是原生應用程式，可用鍵盤和螢幕閱讀器操作。
- 在 Linux 伺服器上，主機無須螢幕即可執行；任何主機都能在瀏覽器中開啟 Icebow，無須安裝應用程式。
- **保持喚醒**會在代理工作時讓電腦保持喚醒，如果你願意，也可以讓顯示器保持開啟。
- 淺色和深色模式、你喜歡的強調色、多種主題、自選背景圖片，並可為拉丁文字、中日韓文字和程式碼分別設定字型。
- 提供 English、简体中文、繁體中文、日本語、한국어、Français 和 Español。

## 安裝

從 [icebow.dev](https://icebow.dev) 或[最新版本](https://github.com/tacshi/Icebow/releases/latest)頁面下載 Icebow：

| | 檔案 |
|---|---|
| **Mac**，Apple 晶片 | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**，x64 | `Icebow-<version>-windows-x64-setup.exe` |

Windows 安裝程式尚未簽署，所以 SmartScreen 會先詢問：選擇**其他資訊**，然後選擇**仍要執行**。此後 Icebow 會自行更新，更新檔均由它自己的金鑰簽署。

然後開啟 Icebow。它會找到你電腦上的代理，協助你登入，並可視需要匯入以前的工作階段。要加入手機或第二部電腦，請打開**設定 → 裝置**進行配對。

### Linux 電腦或伺服器

在那裡執行主機，無須螢幕，然後從其他裝置上的 Icebow 使用它：

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

它會自行啟動，並顯示一組用於配對的代碼。詳見[自行執行 Icebow 的各個部分](../self-hosting.md)。

### 手機和平板

iPhone 和 iPad 測試版（透過 TestFlight）以及 Android 測試版（APK）即將推出。[icebow.dev/download](https://icebow.dev/download) 會說明各版本何時開放以及如何取得。它們用來顯示和操作你電腦上的工作階段，因此需要與一部電腦配對。

### 系統需求

- macOS 14 或以上版本，或 Windows 10（1809）或以上版本
- 手機和平板測試版：iOS 或 iPadOS 15 或以上版本，或 Android 8 或以上版本
- [Git](https://git-scm.com)，以及至少一個代理的帳號

## 文件

以下文件為英文。

- [外掛能做什麼](../plugin-abilities.md)，以及[語音辨識外掛](../speech-plugins.md)
- [自行執行 Icebow 的各個部分](../self-hosting.md)：伺服器上的主機、你自己的中繼，以及推播、登入和 Webhook 服務
- [開發 Icebow](../development.md)：從原始碼執行、程式碼結構，以及各平台的建置方式
- [發布](../releasing.md)：一個版本如何發布

## 參與貢獻

歡迎透過 [issue](https://github.com/tacshi/Icebow/issues) 回報問題和提出想法，也歡迎透過拉取請求提交變更，方法見 [CONTRIBUTING.md](../../CONTRIBUTING.md)。如果發現安全性問題，請[私下回報](../../SECURITY.md)。

## 致謝

Icebow 以 [NSH](https://nsh.dev)、[Ghostty](https://ghostty.org) 的終端機、[iroh](https://iroh.computer)、[Tailscale](https://tailscale.com) 和 [Agent Client Protocol](https://agentclientprotocol.com) 打造，並使用了 [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt) 中列出的函式庫。

## 授權條款

[Apache 授權條款 2.0](../../LICENSE)。Icebow 所支援的代理和服務的名稱與標誌歸各自擁有者所有，這些擁有者與 Icebow 沒有關聯。
