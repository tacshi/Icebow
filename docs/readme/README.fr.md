<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="L’icône d’Icebow : un petit dôme de glace avec deux yeux sous un arc-en-ciel pâle, les mains sur un établi">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  Un seul espace de travail pour tous vos agents de code, sur tous vos ordinateurs.
</p>

<p align="center">
  <a href="https://icebow.dev">Site web</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">Télécharger</a> ·
  <a href="../../CHANGELOG.md">Nouveautés</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">Tickets</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="Dernière version"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="Vérifications"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Licence Apache 2.0"></a>
  <a href="#configuration-requise"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 ou version ultérieure"></a>
  <a href="#configuration-requise"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 ou 11"></a>
  <a href="#téléphones-et-tablettes"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS et Android, bêtas bientôt disponibles"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <a href="README.zh-Hans.md">简体中文</a> ·
  <a href="README.zh-Hant.md">繁體中文</a> ·
  <a href="README.ja.md">日本語</a> ·
  <a href="README.ko.md">한국어</a> ·
  <b>Français</b> ·
  <a href="README.es.md">Español</a>
</p>

Dites ce que vous voulez, choisissez un agent et regardez-le travailler. Icebow fait tourner côte à côte les agents que vous utilisez déjà, Claude Code, Codex, agy et d’autres, dans une seule application qui n’est pas un IDE. Ils s’exécutent sur vos propres ordinateurs, dans un hôte qui continue quand vous fermez la fenêtre. Suivez-les, répondez-leur ou lancez un nouveau travail depuis n’importe quel ordinateur ou téléphone jumelé, et quand vous changez de bureau, emportez la session avec vous.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="Icebow avec une session terminée : à gauche, la liste des sessions de deux ordinateurs, au milieu, la réponse de l’agent, à droite, les lignes qu’il a modifiées." src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="Vue d’ensemble : chaque session en cours est une carte qui montre ce que fait l’agent." src="../screenshots/glance-light.webp">
</picture>

La **vue d’ensemble** montre ce que fait chaque agent en ce moment.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="Un agent demande à exécuter une commande, avec des boutons pour autoriser, toujours autoriser ou refuser." src="../screenshots/approval-light.webp">
</picture>

Les **approbations** vous attendent en un seul endroit, et sur votre téléphone.

</td>
  </tr>
</table>

## Fonctionnalités

### Commencez ici, terminez là-bas

**Déplacez une session en cours vers un autre de vos ordinateurs et poursuivez-la là-bas.** Sa conversation, ses fichiers, ses commits non poussés et ses canevas la suivent, tout comme le message que vous n’aviez pas encore envoyé. Claude Code et agy gardent leur propre mémoire du travail. Les autres agents repartent d’un récapitulatif de ce qui a été dit et fait.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="Déplacement d’une session en cours, avec sa conversation, ses modifications non validées et ses canevas, de ce Mac vers le serveur Attic." src="../screenshots/move-demo-light.webp">
</picture>

- Déplacez-la tout de suite, ou à la fin du tour. Le premier ordinateur garde sa copie pendant une semaine : le retour est donc rapide.
- Jumelez ordinateurs et téléphones avec un code. Ils communiquent d’abord par votre réseau local, puis par Tailscale ou un relais, et leurs échanges sont chiffrés de bout en bout.
- Un projet présent sur deux ordinateurs reste un seul projet, et vous pouvez y lancer un travail sur l’un comme sur l’autre, depuis n’importe lequel des deux.
- Vous ou le chef d’équipe pouvez déplacer des coéquipiers entre ordinateurs jumelés. Le chef d’équipe utilise l’outil `move_session` et vous demande d’abord, sauf si vous l’autorisez à les déplacer seul vers cet ordinateur. Les publications du tableau, les mentions et les messages parviennent toujours au coéquipier déplacé. Le chef d’équipe reste avec le tableau.

### Un agent, ou toute une équipe

**Confiez un gros travail à une équipe.** Un chef d’équipe le découpe, lance des coéquipiers et rassemble leur travail sur un **tableau d’équipe** visible par tous : des tâches avec un responsable, un relecteur, un état et ce qu’elles attendent, et les nouvelles au fil de l’eau.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="Visite d’une équipe d’agents en action : membres répartis sur des ordinateurs jumelés, tableau d’équipe partagé avec @mentions, liste de tâches segmentée et tableau Kanban à quatre colonnes en pleine fenêtre." src="../screenshots/team-demo-light.webp">
</picture>

- Choisissez les modèles et les niveaux d’effort que le chef d’équipe peut utiliser. Il en lance autant que le travail l’exige, chacun avec son propre dossier quand c’est utile.
- Indiquez, pour chaque fournisseur, si les agents peuvent le lancer seuls, doivent vous demander ou vous laissent faire.
- Pour un deuxième avis, interrogez un autre agent dans une session annexe avec `@`, ou posez une question en passant avec `/btw`, sans perturber le travail.

### Vos ordinateurs dans votre poche

**Travaillez depuis votre téléphone, sans application de bureau à distance supplémentaire.** Suivez les sessions, répondez aux approbations du Gardien, gérez les équipes et contrôlez vos ordinateurs directement depuis un iPhone, un iPad ou un appareil Android.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="Icebow sur iPhone : la liste des sessions en direct sur les ordinateurs jumelés, une carte d’approbation du Gardien et la feuille des tâches de l’équipe d’agents." src="../screenshots/mobile-light.webp">
</picture>

- **Écran à distance et invites système intégrés.** Voyez l’écran de votre Mac ou de votre PC Windows et cliquez dessus directement dans Icebow, sans RustDesk, UU Remote ni TeamViewer, pour répondre à distance aux dialogues de confidentialité TCC de macOS et aux invites UAC et de sécurité de Windows. Si un Mac est verrouillé, un seul Face ID sur votre iPhone le déverrouille, et un agent qui a besoin de l’écran peut vous le demander.
- **Contrôle des simulateurs intégré.** Utilisez le simulateur iOS et l’émulateur Android dans lesquels travaille votre agent : touchez, faites une capture d’écran, pivotez, verrouillez, passez du clair au sombre et ouvrez le sélecteur d’applications.
- **Notifications push chiffrées et terminaux Rex.** Soyez prévenu quand une session se termine ou a besoin de vous, autorisez ou refusez depuis la notification, et suivez des terminaux de serveur Rex persistants depuis n’importe quel appareil via Tailscale.

### Tous les agents, et une suite quand l’un est à court

**Les 20 agents qu’Icebow connaît, et tout autre agent qui parle l’[Agent Client Protocol](https://agentclientprotocol.com) :** Claude Code, Codex, agy (l’Antigravity CLI de Google), OpenCode, Grok Build, GitHub Copilot, Pi, Factory Droid, Amp, Trae, OMP, Kiro, Qwen Code, Kimi Code, Cline, Auggie, Kilo Code, Mistral Vibe, Junie et Devin.

- Vos propres connexions et forfaits, avec la copie de chaque agent que vous avez installée ou, pour la plupart, une copie qu’Icebow tient à jour.
- Des anneaux montrent ce qu’il reste de vos forfaits Claude Code, Codex et agy. Quand un agent est à court, la session continue avec le suivant dans l’ordre que vous avez fixé, ou attend et vous demande d’abord.
- Importez vos sessions existantes de Claude Code et de Codex.

### Un travail que vous pouvez suivre, rembobiner et livrer

- **Suivez.** La vue d’ensemble montre ce que fait chaque agent en ce moment. Dans une session, vous voyez chaque étape, commande, modification, plan et image en temps réel.
- **Séparez les travaux.** Chaque session peut avoir son propre dossier (un worktree git), si bien que plusieurs peuvent travailler en même temps dans un même dépôt.
- **Rembobinez.** Revenez à un message antérieur, avec les fichiers tels qu’ils étaient alors.
- **Livrez.** Validez, poussez, ouvrez une pull request, abandonnez ou remisez des modifications sans passer par l’agent. Lisez, relisez et fusionnez sur GitHub, GitLab, Codeberg, Gitea, Forgejo, Bitbucket et, avec son extension, Azure DevOps. Le suivi des PR surveille les vérifications, réveille l’agent quand l’une échoue et fusionne une fois qu’elles passent si vous le lui avez demandé.
- **À côté de la session :** des fichiers modifiables, le terminal de [Ghostty](https://ghostty.org), un aperçu de votre serveur de développement avec **tunnel d’aperçu** HTTPS intégré (privé, pour votre tailnet, via Tailscale Serve, ou public via Cloudflare Tunnel), et des **canevas**, des pages interactives qu’un agent crée pour vous.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="Le panneau latéral d’Icebow montre tour à tour un simulateur interactif créé par un agent dans un canevas, le tunnel d’aperçu intégré avec ses URL HTTPS privées Tailscale et publiques Cloudflare, les modifications en ligne et le terminal Ghostty intégré qui exécute des tests." src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="Un canevas interactif simulant les marées, créé par un agent juste à côté de la session." src="../screenshots/canvas-light.webp">
</picture>

Les **canevas interactifs** permettent aux agents de créer des simulateurs, des graphiques et des prototypes juste à côté de la conversation.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="Panneau du tunnel d’aperçu intégré, avec les URL HTTPS privées Tailscale et publiques Cloudflare des serveurs de développement locaux." src="../screenshots/tunnel-light.webp">
</picture>

Les **tunnels d’aperçu intégrés** partagent vos serveurs de développement locaux en HTTPS, pour votre tailnet seul ou publiquement, en un clic.

</td>
  </tr>
</table>

- **Retrouvez tout.** Cherchez dans une conversation ou dans toutes. Les agents peuvent aussi revenir en arrière pour voir ce qui a été décidé et pourquoi.
- **À heure fixe.** Lancez une session chaque jour ouvré à 9 h 00, ou toutes les quelques heures dans la plage que vous fixez. Une vérification rapide peut d’abord éviter une exécution inutile, et une planification discrète ne vous prévient que si quelque chose a besoin de vous.
- **Des réglages sur demande.** Dites à un agent ce que vous voulez changer dans Icebow. Les réglages sans risque changent aussitôt et peuvent être annulés ; pour les autres, on vous demande d’abord.

### Des extensions qui restent à leur place

Douze sont fournies avec Icebow :

| | |
|---|---|
| **Linear**, **Notion**, **Figma**, **Jira et Confluence** | Consulter tickets, pages et maquettes depuis une session, créer des tickets et des pages, et commenter les maquettes |
| **Slack** et **Discord** | Parler à un agent depuis un canal ou un message privé. Discord montre ses étapes en temps réel |
| **Azure DevOps** | Ses dépôts et pull requests à côté de ceux de vos autres hébergeurs de code |
| **Installateur OTA mobile** | Compiler votre `.ipa` ou `.apk` et l’installer sur votre téléphone par un lien ou un QR code |
| **Tunnel d’aperçu** | Ouvrir un serveur de développement en HTTPS, pour votre tailnet seul ou pour toute personne ayant le lien |
| **Soniox** | Une dictée qui affiche vos mots pendant que vous parlez |
| **Serveur vocal** | La dictée par votre propre serveur vocal, comme Whisper, ou par tout serveur compatible avec l’API d’OpenAI |
| **TV Remote** | Piloter Icebow depuis le canapé avec une télécommande Xiaomi ou Android TV, aux touches modifiables |

Ou écrivez la vôtre. Une extension peut ajouter des outils, des boutons, des canevas, des planifications, des sons et des notifications, recevoir des nouvelles d’autres services par webhook et transcrire la parole. Ses programmes s’exécutent dans un bac à sable et n’atteignent que les serveurs qu’elle a demandés, que vous voyez avant de l’installer : [ce que peut faire une extension](../plugin-abilities.md).

### Vous décidez de ce qui s’exécute

- Le **Gardien (Guardian)** laisse passer le travail local sans risque (lectures, modifications, compilations et tests) et vous interroge sur le reste. Les fusions, les push forcés et les suppressions font toujours l’objet d’une demande.
- **Rien qu’à vous.** Votre code, vos sessions et vos clés restent sur vos ordinateurs. Il n’y a pas de compte Icebow, et Icebow ne collecte rien sur vous : [PRIVACY.md](../../PRIVACY.md).

### Fait pour s’intégrer

- Natif sur chaque plateforme, utilisable au clavier et avec un lecteur d’écran.
- Sur un serveur Linux, l’hôte fonctionne sans écran, et tout hôte peut ouvrir Icebow dans un navigateur, sans application à installer.
- **Rester éveillé** empêche l’ordinateur de se mettre en veille pendant que les agents travaillent, et l’écran aussi si vous le souhaitez.
- Clair et sombre, votre couleur d’accentuation, un choix de thèmes, votre propre image en arrière-plan, et des polices distinctes pour le texte latin, pour le chinois, le japonais et le coréen, et pour le code.
- En English, 简体中文, 繁體中文, 日本語, 한국어, Français et Español.

## Installation

Téléchargez Icebow depuis [icebow.dev](https://icebow.dev) ou la [dernière version](https://github.com/tacshi/Icebow/releases/latest) :

| | Fichier |
|---|---|
| **Mac**, puce Apple | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**, x64 | `Icebow-<version>-windows-x64-setup.exe` |

L’installateur Windows n’est pas encore signé, SmartScreen demande donc confirmation : choisissez **Informations complémentaires**, puis **Exécuter quand même**. Ensuite, Icebow se met à jour tout seul, à partir de versions signées avec sa propre clé.

Ouvrez ensuite Icebow. Il trouve les agents de votre ordinateur, vous aide à vous y connecter et importe vos sessions antérieures si vous le souhaitez. Pour ajouter un téléphone ou un deuxième ordinateur, ouvrez **Réglages → Appareils** et jumelez-le.

### Un ordinateur ou un serveur Linux

Faites-y tourner l’hôte, sans écran, et utilisez-le depuis Icebow sur vos autres appareils :

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

Il démarre tout seul et affiche un code de jumelage. Plus de détails dans [héberger soi-même des parties d’Icebow](../self-hosting.md).

### Téléphones et tablettes

Des bêtas pour iPhone et iPad (via TestFlight) et pour Android (sous forme d’APK) arrivent. [icebow.dev/download](https://icebow.dev/download) indique quand chacune est ouverte et comment l’obtenir. Elles affichent et pilotent les sessions de vos ordinateurs, et doivent être jumelées avec l’un d’eux.

### Configuration requise

- macOS 14 ou version ultérieure, ou Windows 10 (1809) ou version ultérieure
- Pour les bêtas sur téléphone et tablette : iOS ou iPadOS 15 ou version ultérieure, ou Android 8 ou version ultérieure
- [Git](https://git-scm.com), et un compte auprès d’au moins un agent

## Documentation

Ces documents sont en anglais.

- [Ce que peut faire une extension](../plugin-abilities.md), et les [extensions de reconnaissance vocale](../speech-plugins.md)
- [Héberger soi-même des parties d’Icebow](../self-hosting.md) : un hôte sur un serveur, votre propre relais, et les services de push, de connexion et de webhooks
- [Développer Icebow](../development.md) : l’exécuter depuis les sources, son organisation et la compilation pour chaque plateforme
- [Publier](../releasing.md) : comment sort une version

## Contribuer

Les rapports de bugs et les idées sont les bienvenus sous forme de [tickets](https://github.com/tacshi/Icebow/issues), et les modifications sous forme de pull requests : [CONTRIBUTING.md](../../CONTRIBUTING.md) explique comment faire. Pour un problème de sécurité, merci de [le signaler en privé](../../SECURITY.md).

## Remerciements

Icebow est construit avec [NSH](https://nsh.dev), le terminal de [Ghostty](https://ghostty.org), [iroh](https://iroh.computer), [Tailscale](https://tailscale.com) et l’[Agent Client Protocol](https://agentclientprotocol.com), ainsi que les bibliothèques citées dans [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt).

## Licence

[Licence Apache 2.0](../../LICENSE). Les noms et logos des agents et services avec lesquels Icebow fonctionne appartiennent à leurs propriétaires, qui ne sont pas affiliés à Icebow.
