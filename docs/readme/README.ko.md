<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="Icebow 아이콘: 옅은 무지개 아래 작업대에 손을 올린, 두 눈이 있는 작은 얼음 돔">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  모든 컴퓨터의 모든 코딩 에이전트를 하나의 작업 공간에서.
</p>

<p align="center">
  <a href="https://icebow.dev">웹사이트</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">다운로드</a> ·
  <a href="../../CHANGELOG.md">새로운 기능</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">이슈</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="최신 릴리스"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="검사"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Apache License 2.0"></a>
  <a href="#요구-사항"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 이상"></a>
  <a href="#요구-사항"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 또는 11"></a>
  <a href="#휴대폰과-태블릿"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS 및 Android 베타 출시 예정"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <a href="README.zh-Hans.md">简体中文</a> ·
  <a href="README.zh-Hant.md">繁體中文</a> ·
  <a href="README.ja.md">日本語</a> ·
  <b>한국어</b> ·
  <a href="README.fr.md">Français</a> ·
  <a href="README.es.md">Español</a>
</p>

원하는 것을 말하고, 에이전트를 고르고, 일하는 모습을 지켜보세요. Icebow는 이미 사용 중인 Claude Code, Codex, agy 등의 에이전트를 IDE가 아닌 하나의 앱에서 나란히 실행합니다. 에이전트는 내 컴퓨터의 호스트에서 실행되며, 창을 닫아도 작업을 계속합니다. 페어링한 어떤 컴퓨터나 휴대폰에서든 상황을 살펴보고, 답하고, 새 작업을 시작할 수 있습니다. 자리를 옮길 때는 세션도 함께 가져가세요.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="완료된 세션을 연 Icebow: 왼쪽에는 컴퓨터 두 대의 세션 목록, 가운데에는 에이전트의 답변, 오른쪽에는 변경된 줄." src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="한눈에 보기: 실행 중인 세션마다 카드가 있고, 각 에이전트가 지금 하는 일을 보여 줍니다." src="../screenshots/glance-light.webp">
</picture>

**한눈에 보기**는 모든 에이전트가 지금 하는 일을 보여 줍니다.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="에이전트가 명령 실행을 요청하며, 허용, 항상 허용, 거부 버튼이 있습니다." src="../screenshots/approval-light.webp">
</picture>

**승인** 요청은 한곳에 모이고, 휴대폰에서도 볼 수 있습니다.

</td>
  </tr>
</table>

## 기능

### 여기서 시작해 저기서 마무리

**진행 중인 세션을 다른 컴퓨터로 옮겨 그곳에서 이어 가세요.** 대화, 파일, 푸시하지 않은 커밋, 캔버스는 물론 아직 보내지 않은 메시지까지 함께 옮겨집니다. Claude Code와 agy는 작업에 대한 기억을 그대로 유지하고, 다른 에이전트는 그동안의 대화와 작업을 요약한 내용에서 시작합니다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="진행 중인 세션을 대화, 커밋하지 않은 변경 사항, 캔버스와 함께 이 Mac에서 Attic 서버로 옮기는 모습." src="../screenshots/move-demo-light.webp">
</picture>

- 바로 옮기거나 턴이 끝난 뒤에 옮길 수 있습니다. 원래 컴퓨터가 사본을 일주일 동안 보관하므로 되돌리는 것도 빠릅니다.
- 코드로 컴퓨터와 휴대폰을 페어링합니다. 먼저 로컬 네트워크로, 그다음 Tailscale이나 릴레이로 통신하며, 내용은 종단 간 암호화됩니다.
- 컴퓨터 두 대에 있는 프로젝트는 하나의 프로젝트이며, 어느 쪽에서든 어느 컴퓨터의 작업이든 시작할 수 있습니다.
- 사용자나 팀 리드는 페어링한 컴퓨터 사이에서 팀원을 옮길 수 있습니다. 리드는 `move_session` 도구를 사용하며, 그 컴퓨터로 직접 옮기도록 허용하지 않았다면 먼저 묻습니다. 옮겨 간 팀원에게도 보드 게시물, 멘션, 메시지가 전달됩니다. 리드는 보드가 있는 컴퓨터에 남습니다.

### 에이전트 하나, 또는 팀 전체

**큰일은 팀에 맡기세요.** 리드가 일을 나누고, 팀원을 시작하고, 결과를 모읍니다. 이 과정은 모두가 볼 수 있는 **팀 보드**에서 이루어집니다. 작업마다 담당자, 검토자, 상태, 기다리는 항목이 표시되고 새 소식도 바로 올라옵니다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="실행 중인 에이전트 팀 살펴보기: 페어링한 여러 컴퓨터의 팀원 명단, @멘션이 있는 공유 팀 보드, 구분된 작업 목록, 창 전체를 채우는 4열 칸반 보드." src="../screenshots/team-demo-light.webp">
</picture>

- 리드가 사용할 수 있는 모델과 노력 수준을 고르세요. 리드는 필요한 만큼 팀원을 시작하고, 도움이 될 때는 각자에게 전용 폴더를 줍니다.
- 제공업체마다 에이전트가 스스로 시작해도 되는지, 먼저 물어야 하는지, 사용자만 시작할 수 있는지 정할 수 있습니다.
- 다른 의견이 필요하면 `@`로 보조 채팅에서 다른 에이전트에게 묻고, 가벼운 질문은 `/btw`로 하세요. 작업을 방해하지 않습니다.

### 주머니 속의 내 컴퓨터

**별도의 원격 데스크톱 앱 없이 휴대폰으로 일하세요.** iPhone, iPad, Android에서 바로 세션을 따라가고, 가디언의 승인 요청에 답하고, 팀을 관리하고, 컴퓨터를 제어할 수 있습니다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="iPhone의 Icebow: 페어링한 컴퓨터들의 실시간 세션 목록, 가디언 승인 카드, 모바일 에이전트 팀 작업 시트." src="../screenshots/mobile-light.webp">
</picture>

- **내장된 원격 화면 및 OS 확인 창 제어.** RustDesk, UU Remote, TeamViewer 없이 Icebow 안에서 Mac이나 Windows 화면을 보고 클릭할 수 있어, macOS TCC 개인정보 보호 대화상자와 Windows UAC/보안 확인 창도 원격으로 처리할 수 있습니다. Mac이 잠겨 있으면 iPhone에서 Face ID 한 번으로 잠금을 해제하고, 화면이 필요한 에이전트가 잠금 해제를 요청할 수도 있습니다.
- **내장된 시뮬레이터 제어.** 에이전트가 작업 중인 iOS 시뮬레이터와 Android 에뮬레이터를 사용하세요. 탭, 스크린샷, 회전, 잠금, 라이트/다크 전환, 앱 전환기 열기가 가능합니다.
- **암호화된 푸시 알림과 Rex 터미널.** 세션이 끝나거나 사용자가 필요할 때 알림을 받고, 알림에서 바로 허용하거나 거부하세요. 계속 실행되는 Rex 서버 터미널도 Tailscale을 통해 어떤 기기에서든 볼 수 있습니다.

### 모든 에이전트, 한도를 다 써도 계속

**Icebow가 아는 20개 에이전트 모두와 [Agent Client Protocol](https://agentclientprotocol.com)을 지원하는 다른 모든 에이전트:** Claude Code, Codex, agy(Google의 Antigravity CLI), OpenCode, Grok Build, GitHub Copilot, Pi, Factory Droid, Amp, Trae, OMP, Kiro, Qwen Code, Kimi Code, Cline, Auggie, Kilo Code, Mistral Vibe, Junie, Devin.

- 내 로그인과 요금제를 그대로 사용합니다. 이미 설치한 에이전트를 쓰거나, 대부분의 경우 Icebow가 최신 상태로 유지하는 버전을 쓸 수 있습니다.
- 링은 Claude Code, Codex, agy 요금제의 남은 사용량을 보여 줍니다. 에이전트가 한도를 다 쓰면 정해 둔 순서의 다음 에이전트가 세션을 이어 가거나, 기다렸다가 먼저 묻습니다.
- Claude Code와 Codex의 기존 세션을 가져올 수 있습니다.

### 따라가고, 되감고, 내보내는 작업

- **따라가기.** 한눈에 보기는 모든 에이전트가 지금 하는 일을 보여 줍니다. 세션에서는 단계, 명령, 편집, 계획, 이미지를 실시간으로 볼 수 있습니다.
- **작업 분리.** 세션마다 전용 폴더(git 워크트리)를 가질 수 있어, 여러 세션이 한 저장소에서 동시에 작업할 수 있습니다.
- **되감기.** 이전 메시지로 돌아가면 파일도 그때 상태로 돌아갑니다.
- **내보내기.** 에이전트에게 부탁하지 않고도 커밋, 푸시, 풀 리퀘스트 열기, 버리기, 스태시를 할 수 있습니다. GitHub, GitLab, Codeberg, Gitea, Forgejo, Bitbucket, 그리고 플러그인을 통해 Azure DevOps에서 읽고, 검토하고, 병합하세요. PR 감시는 검사를 지켜보다가 실패하면 에이전트를 깨우고, 지시해 두었다면 통과 후 병합합니다.
- **세션 옆에는:** 편집할 수 있는 파일, [Ghostty](https://ghostty.org)의 터미널, 개발 서버 미리보기가 있습니다. 내장 HTTPS **프리뷰 터널**(Tailscale Serve로 내 tailnet에만, 또는 Cloudflare Tunnel로 공개)과 에이전트가 만들어 주는 대화형 페이지인 **캔버스**도 있습니다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="Icebow의 측면 패널이 에이전트가 만든 대화형 캔버스 시뮬레이터, 비공개 Tailscale 및 공개 Cloudflare HTTPS URL이 있는 내장 프리뷰 터널, 인라인 변경 사항 비교, 테스트를 실행 중인 내장 Ghostty 터미널을 차례로 보여 주는 모습." src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="에이전트가 세션 바로 옆에 만든 대화형 조석 시뮬레이터 캔버스." src="../screenshots/canvas-light.webp">
</picture>

**대화형 캔버스**로 에이전트가 채팅 바로 옆에 실시간 시뮬레이터, 차트, 프로토타입을 만듭니다.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="로컬 개발 서버의 비공개 Tailscale 및 공개 Cloudflare HTTPS URL을 보여 주는 내장 프리뷰 터널 패널." src="../screenshots/tunnel-light.webp">
</picture>

**내장 프리뷰 터널**은 클릭 한 번으로 로컬 개발 서버를 HTTPS로 공유합니다. 내 tailnet에만 열거나 공개할 수 있습니다.

</td>
  </tr>
</table>

- **다시 찾기.** 한 대화나 모든 대화를 검색하세요. 에이전트도 과거를 돌아보며 무엇을 왜 결정했는지 확인할 수 있습니다.
- **예약 실행.** 평일 오전 9시마다, 또는 정한 시간대 안에서 몇 시간마다 세션을 시작하세요. 먼저 간단히 확인해 할 일이 없으면 실행을 건너뛸 수 있고, 조용한 예약은 사용자가 필요할 때만 알립니다.
- **말로 바꾸는 설정.** Icebow에서 무엇을 바꾸고 싶은지 에이전트에게 말하세요. 문제될 것 없는 설정은 바로 바뀌고 실행 취소할 수 있으며, 나머지는 먼저 묻습니다.

### 제자리를 지키는 플러그인

Icebow에는 플러그인 12개가 포함되어 있습니다.

| | |
|---|---|
| **Linear**, **Notion**, **Figma**, **Jira 및 Confluence** | 세션에서 이슈, 페이지, 디자인을 찾아보고, 이슈와 페이지를 만들고, 디자인에 댓글 달기 |
| **Slack** 및 **Discord** | 채널이나 다이렉트 메시지에서 에이전트와 대화. Discord는 진행 단계를 실시간으로 표시 |
| **Azure DevOps** | 저장소와 풀 리퀘스트를 다른 코드 호스트의 것과 나란히 표시 |
| **모바일 OTA 설치 프로그램** | `.ipa`나 `.apk`를 빌드하고 링크나 QR 코드로 휴대폰에 설치 |
| **프리뷰 터널** | 내 tailnet에만, 또는 링크가 있는 누구에게나 개발 서버를 HTTPS로 열기 |
| **Soniox** | 말하는 동안 글자가 표시되는 받아쓰기 |
| **음성 인식 서버** | Whisper 같은 자체 음성 인식 서버나 OpenAI API를 지원하는 서버를 이용한 받아쓰기 |
| **TV Remote** | 소파에서 Xiaomi 또는 Android TV 리모컨으로 Icebow 조작. 키 변경 가능 |

직접 만들 수도 있습니다. 플러그인은 도구, 버튼, 캔버스, 예약, 소리, 알림을 추가하고, 웹훅으로 다른 서비스의 소식을 받고, 음성을 글자로 바꿀 수 있습니다. 플러그인의 프로그램은 샌드박스에서 실행되며 요청한 서버에만 접속합니다. 어떤 서버인지는 설치 전에 볼 수 있습니다: [플러그인이 할 수 있는 일](../plugin-abilities.md).

### 무엇을 실행할지는 내가 결정

- **가디언(Guardian)** 은 안전한 로컬 작업(읽기, 편집, 빌드, 테스트)은 통과시키고 나머지는 묻습니다. 병합, 강제 푸시, 삭제는 항상 묻습니다.
- **오직 나만의 것.** 코드, 세션, 키는 내 컴퓨터에 남습니다. Icebow 계정은 없으며, Icebow는 사용자에 대한 정보를 수집하지 않습니다: [PRIVACY.md](../../PRIVACY.md).

### 내 환경에 어울리게

- 모든 플랫폼에서 네이티브로 동작하며 키보드와 화면 낭독기로 사용할 수 있습니다.
- Linux 서버에서는 화면 없이 호스트가 실행되고, 어떤 호스트든 브라우저에서 Icebow를 열 수 있어 앱을 설치할 필요가 없습니다.
- **깨어 있기**는 에이전트가 일하는 동안 컴퓨터를 깨워 두며, 원하면 디스플레이도 켜 둡니다.
- 라이트와 다크, 원하는 강조 색, 다양한 테마, 직접 고른 배경 사진을 지원하고, 라틴 문자, 한중일 문자, 코드의 글꼴을 따로 정할 수 있습니다.
- English, 简体中文, 繁體中文, 日本語, 한국어, Français, Español을 지원합니다.

## 설치

[icebow.dev](https://icebow.dev) 또는 [최신 릴리스](https://github.com/tacshi/Icebow/releases/latest)에서 Icebow를 다운로드하세요.

| | 파일 |
|---|---|
| **Mac**, Apple Silicon | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**, x64 | `Icebow-<version>-windows-x64-setup.exe` |

Windows 설치 프로그램은 아직 서명되지 않아 SmartScreen이 먼저 묻습니다. **추가 정보**를 선택한 다음 **실행**을 선택하세요. 그 후에는 Icebow가 자체 키로 서명된 릴리스로 스스로 업데이트합니다.

이제 Icebow를 여세요. 컴퓨터에 있는 에이전트를 찾고, 로그인을 돕고, 원하면 이전 세션을 가져옵니다. 휴대폰이나 두 번째 컴퓨터를 추가하려면 **설정 → 기기**를 열어 페어링하세요.

### Linux 컴퓨터 또는 서버

화면 없이 호스트를 실행하고 다른 기기의 Icebow에서 사용하세요.

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

호스트는 스스로 시작되고 페어링할 코드를 출력합니다. 자세한 내용은 [Icebow의 구성 요소 직접 운영하기](../self-hosting.md)를 참고하세요.

### 휴대폰과 태블릿

iPhone과 iPad용(TestFlight), Android용(APK) 베타를 준비하고 있습니다. 각 베타의 공개 시기와 받는 방법은 [icebow.dev/download](https://icebow.dev/download)에서 안내합니다. 컴퓨터의 세션을 보여 주고 조작하는 앱이므로 페어링할 컴퓨터가 필요합니다.

### 요구 사항

- macOS 14 이상 또는 Windows 10(1809) 이상
- 휴대폰 및 태블릿 베타: iOS 또는 iPadOS 15 이상, 또는 Android 8 이상
- [Git](https://git-scm.com)과 하나 이상의 에이전트 계정

## 문서

아래 문서는 영어로 제공됩니다.

- [플러그인이 할 수 있는 일](../plugin-abilities.md)과 [음성 인식 플러그인](../speech-plugins.md)
- [Icebow의 구성 요소 직접 운영하기](../self-hosting.md): 서버의 호스트, 나만의 릴레이, 푸시, 로그인, 웹훅 서비스
- [Icebow 개발하기](../development.md): 소스에서 실행하기, 코드 구성, 플랫폼별 빌드 방법
- [릴리스하기](../releasing.md): 버전을 내보내는 방법

## 기여하기

버그 신고와 아이디어는 [이슈](https://github.com/tacshi/Icebow/issues)로, 변경 사항은 풀 리퀘스트로 환영합니다. 방법은 [CONTRIBUTING.md](../../CONTRIBUTING.md)에 있습니다. 보안 문제는 [비공개로 신고](../../SECURITY.md)해 주세요.

## 감사의 말

Icebow는 [NSH](https://nsh.dev), [Ghostty](https://ghostty.org)의 터미널, [iroh](https://iroh.computer), [Tailscale](https://tailscale.com), [Agent Client Protocol](https://agentclientprotocol.com)과 [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt)에 있는 라이브러리로 만들어졌습니다.

## 라이선스

[Apache License 2.0](../../LICENSE). Icebow와 함께 작동하는 에이전트와 서비스의 이름과 로고는 각 소유자의 것이며, 이들은 Icebow와 제휴 관계가 없습니다.
