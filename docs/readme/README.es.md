<p align="center">
  <img src="../../src/presence/app_icon/glacier.png" width="144" height="144" alt="El icono de Icebow: una pequeña cúpula de hielo con dos ojos bajo un arcoíris pálido, con las manos sobre un banco de trabajo">
</p>

<h1 align="center">Icebow</h1>

<p align="center">
  Un solo espacio de trabajo para todos tus agentes de programación, en todos tus equipos.
</p>

<p align="center">
  <a href="https://icebow.dev">Sitio web</a> ·
  <a href="https://github.com/tacshi/Icebow/releases/latest">Descargar</a> ·
  <a href="../../CHANGELOG.md">Novedades</a> ·
  <a href="https://github.com/tacshi/Icebow/issues">Incidencias</a>
</p>

<p align="center">
  <a href="https://github.com/tacshi/Icebow/releases/latest"><img src="https://img.shields.io/github/v/release/tacshi/Icebow?sort=semver&label=release&color=4a5bd8" alt="Última versión"></a>
  <a href="https://github.com/tacshi/Icebow/actions/workflows/checks.yml"><img src="https://github.com/tacshi/Icebow/actions/workflows/checks.yml/badge.svg?branch=main" alt="Comprobaciones"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-4a5bd8" alt="Licencia Apache 2.0"></a>
  <a href="#requisitos"><img src="https://img.shields.io/badge/macOS-14%2B-000000?logo=apple&logoColor=white" alt="macOS 14 o posterior"></a>
  <a href="#requisitos"><img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 u 11"></a>
  <a href="#teléfonos-y-tabletas"><img src="https://img.shields.io/badge/iOS%20%7C%20Android-beta%20soon-8a8fa3" alt="iOS y Android, betas próximamente"></a>
</p>

<p align="center">
  <a href="../../README.md">English</a> ·
  <a href="README.zh-Hans.md">简体中文</a> ·
  <a href="README.zh-Hant.md">繁體中文</a> ·
  <a href="README.ja.md">日本語</a> ·
  <a href="README.ko.md">한국어</a> ·
  <a href="README.fr.md">Français</a> ·
  <b>Español</b>
</p>

Di lo que quieres, elige un agente y mira cómo trabaja. Icebow ejecuta los agentes que ya usas, Claude Code, Codex, agy y otros, uno junto a otro en una sola aplicación que no es un IDE. Se ejecutan en tus propios equipos, en un host que sigue adelante cuando cierras la ventana. Échales un vistazo, respóndeles o empieza un trabajo nuevo desde cualquier equipo o teléfono que hayas emparejado y, cuando cambies de mesa, llévate la sesión contigo.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/changes-dark.webp">
  <img alt="Icebow con una sesión terminada: a la izquierda, la lista de sesiones de dos equipos; en el centro, la respuesta del agente; a la derecha, las líneas que cambió." src="../screenshots/changes-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/glance-dark.webp">
  <img alt="Vista general: cada sesión en curso es una tarjeta que muestra lo que hace el agente." src="../screenshots/glance-light.webp">
</picture>

La **vista general** muestra lo que hace cada agente en este momento.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/approval-dark.webp">
  <img alt="Un agente pide ejecutar un comando, con botones para permitirlo, permitirlo siempre o denegarlo." src="../screenshots/approval-light.webp">
</picture>

Las **aprobaciones** te esperan en un solo lugar, y en tu teléfono.

</td>
  </tr>
</table>

## Funciones

### Empieza aquí, termina allí

**Mueve una sesión en curso a otro de tus equipos y continúa allí.** La acompañan su conversación, sus archivos, los commits sin enviar y los lienzos, y también el mensaje que aún no habías enviado. Claude Code y agy conservan su propia memoria del trabajo. Cualquier otro agente parte de un resumen de lo que se dijo y se hizo.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/move-demo-dark.webp">
  <img alt="Una sesión en curso se mueve con su conversación, sus cambios sin confirmar y sus lienzos desde este Mac al servidor Attic." src="../screenshots/move-demo-light.webp">
</picture>

- Muévela ahora o cuando termine el turno. El primer equipo guarda su copia durante una semana, así que volver es rápido.
- Empareja equipos y teléfonos con un código. Se comunican primero por tu red local y después por Tailscale o un relay, y lo que dicen va cifrado de extremo a extremo.
- Un proyecto que está en dos equipos es un solo proyecto, y puedes empezar a trabajar en cualquiera de ellos desde el otro.
- Tú o el líder del equipo podéis mover compañeros entre equipos emparejados. El líder lo hace con la herramienta `move_session` y te pregunta antes, salvo que le permitas moverlos a ese equipo por su cuenta. Las publicaciones del tablero, las menciones y los mensajes siguen llegando al compañero que se movió. El líder se queda con el tablero.

### Un agente, o todo un equipo

**Encarga un trabajo grande a un equipo.** Un líder lo divide, inicia compañeros y reúne su trabajo en un **tablero del equipo** que todos podéis ver: tareas con responsable, revisor, estado y aquello que esperan, y las novedades según ocurren.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/team-demo-dark.webp">
  <img alt="Recorrido por un equipo de agentes en marcha: miembros en varios equipos emparejados, tablero compartido con @menciones, lista de tareas segmentada y tablero Kanban de cuatro columnas a ventana completa." src="../screenshots/team-demo-light.webp">
</picture>

- Elige los modelos y niveles de esfuerzo que puede usar el líder. Inicia tantos como necesite el trabajo, cada uno con su propia carpeta cuando eso ayuda.
- Indica para cada proveedor si los agentes pueden iniciarlo por su cuenta, tienen que preguntarte o lo dejan en tus manos.
- Para una segunda opinión, pregunta a otro agente en una sesión auxiliar con `@`, o haz una pregunta aparte con `/btw`, sin interrumpir el trabajo.

### Tus equipos en el bolsillo

**Trabaja desde el teléfono, sin otra aplicación de escritorio remoto.** Sigue sesiones, responde a las aprobaciones del Guardián, gestiona equipos de agentes y controla tus ordenadores directamente desde un iPhone, un iPad o un Android.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/mobile-dark.webp">
  <img alt="Icebow en un iPhone: la lista de sesiones en vivo de los equipos emparejados, una tarjeta de aprobación del Guardián y la hoja de tareas del equipo de agentes." src="../screenshots/mobile-light.webp">
</picture>

- **Control integrado de la pantalla remota y los avisos del sistema.** Mira la pantalla de tu Mac o Windows y haz clic en ella directamente en Icebow, sin RustDesk, UU Remote ni TeamViewer, para responder a distancia a los diálogos de privacidad TCC de macOS y a los avisos de UAC y seguridad de Windows. Si un Mac está bloqueado, basta un Face ID en tu iPhone para desbloquearlo, y un agente que necesite la pantalla puede pedírtelo.
- **Control integrado de simuladores.** Usa el simulador de iOS y el emulador de Android en los que trabaja tu agente: toca, haz una captura, gira, bloquea, alterna entre claro y oscuro y abre el selector de aplicaciones.
- **Notificaciones push cifradas y terminales de Rex.** Entérate cuando una sesión termina o te necesita, permite o deniega desde la notificación y sigue terminales persistentes de servidores Rex desde cualquier dispositivo mediante Tailscale.

### Todos los agentes, y cómo seguir cuando uno se agota

**Los 20 agentes que Icebow conoce, y cualquier otro que hable el [Agent Client Protocol](https://agentclientprotocol.com):** Claude Code, Codex, agy (la Antigravity CLI de Google), OpenCode, Grok Build, GitHub Copilot, Pi, Factory Droid, Amp, Trae, OMP, Kiro, Qwen Code, Kimi Code, Cline, Auggie, Kilo Code, Mistral Vibe, Junie y Devin.

- Tus propios inicios de sesión y planes, con la copia de cada agente que tengas instalada o, para la mayoría, una que Icebow mantiene al día.
- Unos anillos muestran lo que queda de tus planes de Claude Code, Codex y agy. Cuando un agente se agota, la sesión sigue con el siguiente en el orden que fijaste, o espera y te pregunta antes.
- Trae las sesiones que ya tienes en Claude Code y Codex.

### Trabajo que puedes seguir, rebobinar y entregar

- **Síguelo.** La vista general muestra lo que hace cada agente en este momento. En una sesión ves cada paso, comando, edición, plan e imagen según ocurre.
- **Separa el trabajo.** Cada sesión puede tener su propia carpeta (un worktree de git), de modo que varias pueden trabajar a la vez en un mismo repositorio.
- **Rebobina.** Vuelve a un mensaje anterior, con los archivos tal como estaban entonces.
- **Entrégalo.** Haz commit y push, abre una pull request, descarta cambios o guárdalos en un stash sin pedírselo al agente. Lee, revisa y fusiona en GitHub, GitLab, Codeberg, Gitea, Forgejo, Bitbucket y, con su complemento, Azure DevOps. La vigilancia de PR sigue las comprobaciones, despierta al agente cuando una falla y fusiona cuando pasan si se lo indicaste.
- **Junto a la sesión:** archivos que puedes editar, el terminal de [Ghostty](https://ghostty.org), una vista previa de tu servidor de desarrollo con **túnel de vista previa** HTTPS integrado (privado para tu tailnet mediante Tailscale Serve, o público mediante Cloudflare Tunnel) y **lienzos**, páginas interactivas que un agente crea para ti.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/stage-demo-dark.webp">
  <img alt="El panel lateral de Icebow muestra por turnos un simulador interactivo creado por un agente en un lienzo, el túnel de vista previa integrado con URL HTTPS privadas de Tailscale y públicas de Cloudflare, los cambios en línea y el terminal Ghostty integrado ejecutando pruebas." src="../screenshots/stage-demo-light.webp">
</picture>

<table>
  <tr>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/canvas-dark.webp">
  <img alt="Lienzo interactivo con un simulador de mareas, creado por un agente junto a la sesión." src="../screenshots/canvas-light.webp">
</picture>

Los **lienzos interactivos** permiten a los agentes crear simuladores, gráficos y prototipos en vivo junto al chat.

</td>
    <td width="50%">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../screenshots/tunnel-dark.webp">
  <img alt="Panel del túnel de vista previa integrado, con las URL HTTPS privadas de Tailscale y públicas de Cloudflare de los servidores de desarrollo locales." src="../screenshots/tunnel-light.webp">
</picture>

Los **túneles de vista previa integrados** comparten servidores de desarrollo locales por HTTPS, solo con tu tailnet o con todo el mundo, con un clic.

</td>
  </tr>
</table>

- **Vuelve a encontrarlo.** Busca en una conversación o en todas. Los agentes también pueden mirar atrás para ver qué se decidió y por qué.
- **Con horario.** Inicia una sesión cada día laborable a las 9:00, o cada pocas horas dentro del horario que fijes. Una comprobación rápida previa puede omitir una ejecución sin nada que hacer, y una programación silenciosa solo te avisa cuando algo te necesita.
- **Ajustes con solo pedirlo.** Dile a un agente qué quieres cambiar en Icebow. Los ajustes inofensivos cambian al momento y se pueden deshacer; para los demás, se te pregunta antes.

### Complementos, cada uno en su sitio

Icebow incluye doce:

| | |
|---|---|
| **Linear**, **Notion**, **Figma**, **Jira y Confluence** | Consultar incidencias, páginas y diseños desde una sesión, crear incidencias y páginas, y comentar diseños |
| **Slack** y **Discord** | Hablar con un agente desde un canal o un mensaje directo. Discord muestra sus pasos según ocurren |
| **Azure DevOps** | Sus repositorios y pull requests junto a los de tus otros servicios de código |
| **Instalador OTA móvil** | Compilar tu `.ipa` o `.apk` e instalarlo en el teléfono con un enlace o un código QR |
| **Túnel de vista previa** | Abrir un servidor de desarrollo por HTTPS, solo para tu tailnet o para cualquiera que tenga el enlace |
| **Soniox** | Dictado que muestra tus palabras mientras hablas |
| **Servidor de voz** | Dictado con tu propio servidor de voz, como Whisper, o cualquiera compatible con la API de OpenAI |
| **TV Remote** | Manejar Icebow desde el sofá con un mando de Xiaomi o Android TV, con teclas configurables |

O escribe el tuyo. Un complemento puede añadir herramientas, botones, lienzos, programaciones, sonidos y notificaciones, recibir avisos de otros servicios por webhook y convertir voz en texto. Sus programas se ejecutan en un entorno aislado y solo acceden a los servidores que pidió, que puedes ver antes de instalarlo: [qué puede hacer un complemento](../plugin-abilities.md).

### Tú decides qué se ejecuta

- El **Guardián (Guardian)** deja pasar el trabajo local seguro (lecturas, ediciones, compilaciones y pruebas) y te pregunta por lo demás. Las fusiones, los push forzados y las eliminaciones siempre se consultan.
- **Solo tuyo.** Tu código, tus sesiones y tus claves se quedan en tus equipos. No hay cuenta de Icebow, e Icebow no recopila nada sobre ti: [PRIVACY.md](../../PRIVACY.md).

### Hecho para encajar

- Nativo en todas las plataformas, y utilizable con teclado y lector de pantalla.
- En un servidor Linux el host funciona sin pantalla, y cualquier host puede abrir Icebow en un navegador, sin ninguna aplicación que instalar.
- **Mantener activo** evita que el equipo entre en reposo mientras trabajan los agentes, y también la pantalla si quieres.
- Claro y oscuro, tu color de énfasis, varios temas, una imagen tuya de fondo y fuentes distintas para el texto latino, para chino, japonés y coreano, y para el código.
- En English, 简体中文, 繁體中文, 日本語, 한국어, Français y Español.

## Instalación

Descarga Icebow desde [icebow.dev](https://icebow.dev) o la [última versión](https://github.com/tacshi/Icebow/releases/latest):

| | Archivo |
|---|---|
| **Mac**, chip de Apple | `Icebow-<version>-macos-arm64.dmg` |
| **Windows**, x64 | `Icebow-<version>-windows-x64-setup.exe` |

El instalador de Windows aún no está firmado, así que SmartScreen pregunta primero: elige **Más información** y después **Ejecutar de todas formas**. A partir de ahí, Icebow se actualiza solo, con versiones firmadas con su propia clave.

Después abre Icebow. Encuentra los agentes de tu equipo, te ayuda a iniciar sesión en ellos y trae sesiones anteriores si quieres. Para añadir un teléfono o un segundo equipo, abre **Ajustes → Dispositivos** y emparéjalo.

### Un equipo o servidor Linux

Ejecuta allí el host, sin pantalla, y úsalo desde Icebow en tus otros dispositivos:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

Se inicia solo y muestra un código para emparejarlo. Más información en [ejecutar partes de Icebow por tu cuenta](../self-hosting.md).

### Teléfonos y tabletas

Las betas para iPhone y iPad (mediante TestFlight) y para Android (como APK) están en camino. [icebow.dev/download](https://icebow.dev/download) indica cuándo se abre cada una y cómo obtenerla. Muestran y manejan las sesiones de tus equipos, y necesitan uno con el que emparejarse.

### Requisitos

- macOS 14 o posterior, o Windows 10 (1809) o posterior
- Para las betas de teléfono y tableta: iOS o iPadOS 15 o posterior, o Android 8 o posterior
- [Git](https://git-scm.com) y una cuenta en al menos un agente

## Documentación

Estos documentos están en inglés.

- [Qué puede hacer un complemento](../plugin-abilities.md), y los [complementos de reconocimiento de voz](../speech-plugins.md)
- [Ejecutar partes de Icebow por tu cuenta](../self-hosting.md): un host en un servidor, tu propio relay y los servicios de push, inicio de sesión y webhooks
- [Desarrollar Icebow](../development.md): ejecutarlo desde el código fuente, cómo está organizado y cómo se compila en cada plataforma
- [Publicar versiones](../releasing.md): cómo sale una versión

## Contribuir

Los informes de errores y las ideas son bienvenidos como [incidencias](https://github.com/tacshi/Icebow/issues), y los cambios como pull requests: [CONTRIBUTING.md](../../CONTRIBUTING.md) explica cómo. Si encuentras un problema de seguridad, [comunícalo en privado](../../SECURITY.md).

## Agradecimientos

Icebow está hecho con [NSH](https://nsh.dev), el terminal de [Ghostty](https://ghostty.org), [iroh](https://iroh.computer), [Tailscale](https://tailscale.com) y el [Agent Client Protocol](https://agentclientprotocol.com), y con las bibliotecas de [THIRD-PARTY-NOTICES.txt](../../THIRD-PARTY-NOTICES.txt).

## Licencia

[Licencia Apache 2.0](../../LICENSE). Los nombres y logotipos de los agentes y servicios con los que funciona Icebow pertenecen a sus propietarios, que no están afiliados a Icebow.
