<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="Icebow のアイコン：淡い虹の下で作業台に手を置く、目が 2 つある小さな氷のドーム">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  すべてのコンピュータの、すべてのコーディングエージェントを、ひとつのワークスペースに。
</p>

<p align="center">
  <a href="https://icebow.dev">ウェブサイト</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">ダウンロード</a> ·
  <a href="../../CHANGELOG.md">更新内容</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">Issue</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="最新リリース"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="チェック"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Apache License 2.0"></a>
  <a href="#動作環境"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 以降"></a>
  <a href="#動作環境"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 または 11"></a>
  <a href="#スマートフォンとタブレット"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS と Android のベータ版は近日公開"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <a href="README.zh-Hans.md">简体中文</a> ·
  <a href="README.zh-Hant.md">繁體中文</a> ·
  <b>日本語</b> ·
  <a href="README.ko.md">한국어</a> ·
  <a href="README.fr.md">Français</a> ·
  <a href="README.es.md">Español</a>
</p>

やりたいことを伝え、エージェントを選んで、作業を見守りましょう。Icebow は、Claude Code、Codex、agy など、すでにお使いのエージェントをひとつのアプリで並べて動かします。IDE ではありません。エージェントはあなた自身のコンピュータ上のホストで動き、ウィンドウを閉じても作業を続けます。ペアリングしたどのコンピュータやスマートフォンからでも、様子を見たり、返事をしたり、新しい作業を始めたりできます。席を移るときは、セッションも一緒に持っていけます。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="完了したセッションを開いた Icebow：左に 2 台のコンピュータのセッション一覧、中央にエージェントの回答、右に変更された行。" src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="一覧：実行中の各セッションがカードになり、エージェントが今していることを表示。" src="../screenshots/glance-light.webp">
</picture>

**一覧**には、すべてのエージェントが今していることが表示されます。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="コマンドの実行許可を求めるエージェント。許可、常に許可、拒否のボタンがある。" src="../screenshots/approval-light.webp">
</picture>

**承認**待ちは 1 か所に集まり、スマートフォンにも届きます。

</td>
  </tr>
</table>

## 機能

### ここで始めて、あちらで仕上げる

**進行中のセッションを別のコンピュータに移して、そのまま続けられます。** 会話、ファイル、プッシュしていないコミット、キャンバスに加えて、まだ送っていないメッセージも一緒に移ります。Claude Code と agy は作業の記憶をそのまま保ちます。ほかのエージェントは、これまでのやり取りと作業の要約から始めます。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="進行中のセッションを、会話、未コミットの差分、キャンバスごと、この Mac から Attic サーバーへ移動。" src="../screenshots/move-demo-light.webp">
</picture>

- すぐに移すことも、ターンが終わってから移すこともできます。元のコンピュータはコピーを 1 週間保持するので、戻すのもすぐです。
- コンピュータとスマートフォンはコードでペアリングします。通信はまずローカルネットワーク、次に Tailscale またはリレーを使い、内容はエンドツーエンドで暗号化されます。
- 2 台のコンピュータにあるプロジェクトは 1 つのプロジェクトとして扱われ、どちらからでも、どちらのコンピュータでも作業を始められます。
- あなたやチームリーダーは、ペアリングしたコンピュータの間でメンバーを移動できます。リーダーは `move_session` ツールを使い、そのコンピュータへの移動を任せていない限り、先にあなたに確認します。移動したメンバーにも、ボードの投稿、メンション、メッセージは届きます。リーダーはボードのあるコンピュータに残ります。

### ひとりのエージェントでも、チームでも

**大きな仕事はチームに任せましょう。** リーダーが仕事を分け、メンバーを起動し、成果をまとめます。その様子は全員が見られる**チームボード**に表示されます。各タスクには担当者、レビュアー、状態、待っているものが示され、進展もその都度届きます。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="動作中のエージェントチーム：ペアリングした複数のコンピュータにまたがるメンバー、@メンションのある共有チームボード、区分されたタスク一覧、ウィンドウ全体に広がる 4 列のカンバンボード。" src="../screenshots/team-demo-light.webp">
</picture>

- リーダーが使えるモデルと思考の深さを選べます。リーダーは仕事に必要な数だけメンバーを起動し、役立つ場合はそれぞれに専用のフォルダを用意します。
- プロバイダーごとに、エージェントが自分で起動してよいか、先に確認するか、あなただけが起動するかを決められます。
- 別の意見がほしいときは `@` でサイドチャットの別のエージェントに、ちょっとした質問は `/btw` で。どちらも作業の邪魔をしません。

### コンピュータをポケットに

**別のリモートデスクトップアプリがなくても、スマートフォンから作業できます。** iPhone、iPad、Android から直接、セッションを追い、ガーディアンの承認に答え、チームを管理し、コンピュータを操作できます。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="iPhone の Icebow：ペアリングしたコンピュータのセッション一覧、ガーディアンの承認カード、モバイル版エージェントチームのタスクシート。" src="../screenshots/mobile-light.webp">
</picture>

- **リモート画面と OS の確認画面の操作を内蔵。** Mac や Windows の画面を Icebow の中で直接見てクリックできます。RustDesk、UU Remote、TeamViewer は不要で、macOS の TCC プライバシーダイアログや Windows の UAC・セキュリティ確認にも離れた場所から対応できます。Mac がロックされていても、iPhone の Face ID 1 回で解除できます。画面が必要なエージェントから解除を頼むこともできます。
- **シミュレーターの操作を内蔵。** エージェントが使っている iOS シミュレーターや Android エミュレーターを操作できます。タップ、スクリーンショット、回転、ロック、ライトとダークの切り替え、アプリスイッチャーに対応します。
- **暗号化されたプッシュ通知と Rex ターミナル。** セッションが終わったときやあなたの対応が必要なときに通知が届き、通知から許可や拒否ができます。また、動き続ける Rex サーバーのターミナルを、Tailscale 経由でどのデバイスからでも追えます。

### すべてのエージェントを、上限に達しても止めずに

**Icebow が対応する 20 のエージェントすべてと、[Agent Client Protocol](https://agentclientprotocol.com) に対応するそのほかのエージェント：** Claude Code、Codex、agy（Google の Antigravity CLI）、OpenCode、Grok Build、GitHub Copilot、Pi、Factory Droid、Amp、Trae、OMP、Kiro、Qwen Code、Kimi Code、Cline、Auggie、Kilo Code、Mistral Vibe、Junie、Devin。

- ご自身のサインインとプランをそのまま使えます。インストール済みのエージェントのほか、ほとんどのエージェントでは Icebow が最新に保つものも使えます。
- Claude Code、Codex、agy のプランの残量をリングで表示します。エージェントが上限に達すると、決めておいた順番で次のエージェントがセッションを続けるか、待機して先にあなたに確認します。
- Claude Code と Codex の既存のセッションを取り込めます。

### 追える、巻き戻せる、届けられる

- **追う。** 一覧には、すべてのエージェントが今していることが表示されます。セッションでは、手順、コマンド、編集、計画、画像がその都度見られます。
- **作業を分ける。** セッションごとに専用のフォルダ（git ワークツリー）を持てるので、1 つのリポジトリで複数のセッションが同時に作業できます。
- **巻き戻す。** 以前のメッセージに戻ると、ファイルもそのときの状態に戻ります。
- **届ける。** コミット、プッシュ、プルリクエストの作成、破棄、スタッシュを、エージェントに頼まずに行えます。GitHub、GitLab、Codeberg、Gitea、Forgejo、Bitbucket、さらにプラグインで Azure DevOps でも、閲覧、レビュー、マージができます。PR ウォッチはチェックを見守り、失敗したらエージェントを起こし、指示しておけば通過後にマージします。
- **セッションの横に：** 編集できるファイル、[Ghostty](https://ghostty.org) のターミナル、開発サーバーのプレビュー。内蔵の HTTPS **プレビュートンネル**（Tailscale Serve で自分の tailnet だけに、または Cloudflare Tunnel で一般に公開）と、エージェントが作るインタラクティブなページ、**キャンバス**もあります。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="Icebow のサイドパネル：エージェントが作ったインタラクティブなキャンバスのシミュレーター、Tailscale の非公開 URL と Cloudflare の公開 URL を持つ内蔵プレビュートンネル、変更のインライン差分、テストを実行中の内蔵 Ghostty ターミナルを順に表示。" src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="エージェントがセッションの横に作った、インタラクティブな潮汐シミュレーターのキャンバス。" src="../screenshots/canvas-light.webp">
</picture>

**インタラクティブなキャンバス**では、エージェントがチャットのすぐ横に、動くシミュレーター、グラフ、プロトタイプを作れます。

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="ローカル開発サーバーの Tailscale 非公開 URL と Cloudflare 公開 URL を表示する、内蔵プレビュートンネルのパネル。" src="../screenshots/tunnel-light.webp">
</picture>

**内蔵のプレビュートンネル**は、ローカルの開発サーバーを HTTPS でワンクリック共有します。自分の tailnet だけにも、一般にも公開できます。

</td>
  </tr>
</table>

- **もう一度見つける。** 1 つの会話、またはすべての会話を検索できます。エージェントも過去を振り返り、何がなぜ決まったのかを確かめられます。
- **スケジュールで。** 平日の 9:00 ごとに、または決めた時間帯の中で数時間おきにセッションを始められます。先に簡単な確認をして、することがなければ実行を省けます。静かな設定なら、あなたの対応が必要なときだけ知らせます。
- **頼むだけで設定変更。** Icebow をどう変えたいか、エージェントに伝えてください。影響のない設定はすぐに変わり、元に戻すこともできます。それ以外は先に確認します。

### 分をわきまえたプラグイン

Icebow には 12 のプラグインが付属します：

| | |
|---|---|
| **Linear**、**Notion**、**Figma**、**Jira と Confluence** | セッションから課題、ページ、デザインを調べ、課題やページを作成し、デザインにコメント |
| **Slack** と **Discord** | チャンネルやダイレクトメッセージからエージェントと会話。Discord では手順もその都度表示 |
| **Azure DevOps** | リポジトリとプルリクエストを、ほかのコードホストのものと並べて表示 |
| **モバイル OTA インストーラー** | `.ipa` や `.apk` をビルドし、リンクや QR コードからスマートフォンにインストール |
| **プレビュートンネル** | 開発サーバーを HTTPS で公開。自分の tailnet だけにも、リンクを知っている人にも |
| **Soniox** | 話すそばから文字が表示される音声入力 |
| **音声認識サーバー** | Whisper など自前の音声認識サーバーや、OpenAI の API に対応したサーバーによる音声入力 |
| **TV Remote** | Xiaomi や Android TV のリモコンで、ソファから Icebow を操作。キーは変更可能 |

自分で作ることもできます。プラグインは、ツール、ボタン、キャンバス、スケジュール、音、通知を追加し、Webhook でほかのサービスからの知らせを受け取り、音声を文字にできます。プログラムはサンドボックスで動き、申請したサーバーにしか接続できません。接続先はインストール前に確認できます：[プラグインにできること](../plugin-abilities.md)。

### 何を実行するかは、あなたが決める

- **ガーディアン（Guardian）** は安全なローカル作業（読み取り、編集、ビルド、テスト）を通し、それ以外はあなたに確認します。マージ、強制プッシュ、削除は必ず確認します。
- **あなただけのもの。** コード、セッション、キーはあなたのコンピュータに残ります。Icebow のアカウントはなく、Icebow があなたの情報を集めることもありません：[PRIVACY.md](../../PRIVACY.md)。

### いつもの環境になじむ

- どのプラットフォームでもネイティブで、キーボードとスクリーンリーダーで使えます。
- Linux サーバーでは画面なしでホストが動きます。どのホストでもブラウザで Icebow を開けるので、アプリのインストールは不要です。
- **スリープさせない**を使うと、エージェントの作業中はコンピュータがスリープしません。お好みでディスプレイも点灯したままにできます。
- ライトとダーク、好みのアクセントカラー、選べるテーマ、自分の背景画像に対応し、欧文、日中韓の文字、コードのフォントを別々に設定できます。
- English、简体中文、繁體中文、日本語、한국어、Français、Español に対応しています。

## インストール

[icebow.dev](https://icebow.dev) または[最新リリース](https://github.com/tacshi/Icebow/releases/latest)から Icebow をダウンロードします：

| | ファイル |
|---|---|
| **Mac**、Apple シリコン | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**、x64 | `Icebow-<version>-windows-x64-setup.exe` |

Windows のインストーラーはまだ署名されていないため、最初に SmartScreen の確認が出ます。**詳細情報**、**実行**の順に選んでください。その後は、Icebow 独自のキーで署名されたリリースから自動で更新されます。

続いて Icebow を開きます。コンピュータにあるエージェントを見つけ、サインインを手伝い、必要なら以前のセッションを取り込みます。スマートフォンや 2 台目のコンピュータを追加するには、**設定 → デバイス**を開いてペアリングします。

### Linux のコンピュータやサーバー

画面なしでホストを動かし、ほかのデバイスの Icebow から使います：

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

自動で起動し、ペアリング用のコードを表示します。詳しくは [Icebow の各部分を自分で動かす](../self-hosting.md)をご覧ください。

### スマートフォンとタブレット

iPhone と iPad（TestFlight）、Android（APK）のベータ版を準備中です。それぞれの公開時期と入手方法は [icebow.dev/download](https://icebow.dev/download) でお知らせします。コンピュータ上のセッションを表示して操作するアプリなので、ペアリングするコンピュータが必要です。

### 動作環境

- macOS 14 以降、または Windows 10（1809）以降
- スマートフォンとタブレットのベータ版：iOS または iPadOS 15 以降、または Android 8 以降
- [Git](https://git-scm.com) と、少なくとも 1 つのエージェントのアカウント

## ドキュメント

以下のドキュメントは英語です。

- [プラグインにできること](../plugin-abilities.md)と[音声認識プラグイン](../speech-plugins.md)
- [Icebow の各部分を自分で動かす](../self-hosting.md)：サーバー上のホスト、自分のリレー、プッシュ、サインイン、Webhook の各サービス
- [Icebow の開発](../development.md)：ソースからの実行、構成、各プラットフォームのビルド方法
- [リリース](../releasing.md)：バージョンを公開する手順

## 貢献

不具合の報告やアイデアは [Issue](https://github.com/tacshi/Icebow/issues) で、変更はプルリクエストで歓迎します。方法は [CONTRIBUTING.md](../../CONTRIBUTING.md) をご覧ください。セキュリティの問題は[非公開で報告](../../SECURITY.md)してください。

## 謝辞

Icebow は [NSH](https://nsh.dev)、[Ghostty](https://ghostty.org) のターミナル、[iroh](https://iroh.computer)、[Tailscale](https://tailscale.com)、[Agent Client Protocol](https://agentclientprotocol.com)、そして [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt) に記載のライブラリで作られています。

## ライセンス

[Apache License 2.0](../../LICENSE)。Icebow が対応するエージェントやサービスの名称とロゴは、それぞれの所有者に帰属します。各所有者は Icebow と提携関係にありません。
