# Speech recognition plugins

A plugin can turn speech into text for Icebow's dictation: a Whisper server on your own computer, a cloud service, or a
model that knows the words of your trade. What else plugins can do is in [What a plugin can do](plugin-abilities.md).

Icebow keeps the mic button, the microphone and its permission, the level meter and the message box. The plugin gets sound
and gives back text. It never opens a microphone and never writes in the message box.

## Use one

Two come with Icebow:

| Plugin | What it does | What it needs |
| --- | --- | --- |
| **Soniox** | Shows your words as you speak | A key from Soniox, whose service you pay. You choose the region |
| **Speech Server** | Sends the recording when you are done, to a server with OpenAI's `/v1/audio/transcriptions`, such as Whisper on this computer | The server's address, and a key if it asks for one |

Turn the plugin on in **Settings → Plugins** and fill in its settings. Then choose it in **Settings → General → Speech
recognizer**, where each says which computer it runs on and whether it can send sound over the internet.

- **Each device has its own choice,** and installing a plugin never makes it. Until you choose, your device's own
  recognizer is used.
- **Icebow never changes to another by itself.** If the one you chose can't be reached or fails, dictation says so and
  offers **Use this device's own** once. What was heard so far stays in the message box.
- **Where it runs.** On this computer if it has the plugin, else on the session's, else on another that is connected. If
  several have it, you can name one.
- An agent can suggest another recognizer in the settings, and only your yes changes who hears you.

Dictation is there on Mac, Windows, iPhone, iPad and Android, and not in a browser.

## How it works

```text
 message box · remote's mic button · cards
              |
        a source of sound: this device's microphone, or a TV remote's
              |
     +--------+---------------------------+
     |                                    |
  this device's own                 a plugin's, on a paired computer
  Apple's · Android's                     |  over the encrypted link
  X-ASR or SAPI on Windows                v
                                    icebowd --> plugin process
```

On Android the device's own recognizer records by itself. Everywhere else Icebow records, and hands the sound on.

## Write one

It takes `"tier": "subprocess"`, and `"speech"` in `inject`:

```json
"inject": ["speech"],
"recognizers": [{
  "id": "large",
  "name": "Whisper large",
  "languages": ["en", "zh", "ja"]
}]
```

- A plugin has at most 8 recognizers. `languages` is only shown in Settings. Leave it out for one that takes any language.
- `"runtime": { "persistent": true }` keeps the process running, for a model that takes seconds to load.

[`plugins/speech-server`](../plugins/speech-server) is the simplest example, and [`plugins/soniox`](../plugins/soniox)
shows text while you speak.

### What the host sends

All sound is mono, 16-bit little-endian at 16 kHz, written as base64, about a tenth of a second at a time.

| Message | The plugin's answer |
| --- | --- |
| `plugin.speech.start { dictation, recognizer, language }` | Anything, within 10 seconds, or an error that the person sees |
| `plugin.speech.sound { dictation, data }` | None |
| `plugin.speech.finish { dictation }` | `{ text }`, all that was said, within 60 seconds, or an error |
| `plugin.speech.cancel { dictation }` | None. Neither the sound nor the text is wanted any more |

`language` is the app's, such as `zh-Hans`. A plugin can offer a choice of its own in `config`.

### What the plugin sends

| Call | What it is for |
| --- | --- |
| `speech.partial { dictation, text }` | All of the text so far, and not only what is new. The answer, `{ wanted }`, is `false` once the dictation is over |
| `speech.failed { dictation, why }` | It can't go on, as when a connection is lost while the person speaks |
| `speech.status { recognizer, state, percent?, why? }` | `ready`, `preparing` or `unavailable`, for Settings and the mic button |

- **Partial text is optional.** A plugin for a service that takes a whole recording collects the sound and answers only
  `plugin.speech.finish`. The app shows that it is finishing meanwhile.
- **Answer `start` at once** and load the model meanwhile: the sound that came before is kept and follows. A service that
  may refuse the key is the exception. Answer once it has taken it, so the person hears of a wrong key before they have
  said anything.
- **Say what is wrong in words the person can act on.** They see them as they are.
- **Never write the sound to disk or a log.**

### Limits

- 4 dictations at once on a computer, and one in each app. Each can last ten minutes, and is then finished as if the
  person had, so no words are lost.
- A plugin that is more than a minute behind with the sound is given up on. So is one that misses its deadlines or crashes
  again and again.
- Partial and final text are cut at 32 KB.

## What keeps your voice private

- **Only an app can dictate.** Agents and other plugins can't start a dictation or listen to one.
- **A plugin hears one dictation at a time that a person started,** and only if its recognizer is the chosen one.
- **Sound is not kept.** The host holds it until the plugin has taken it, and never stores or logs it.
- **The approval says it.** Installing one shows "Hears what you dictate, if you choose it as your speech recognizer", and
  where it can send sound. An update that adds a server warns first. A plugin that reaches only a server on its own computer
  counts as having no internet access, for as long as that is the address in its settings.

[PRIVACY.md](../PRIVACY.md#dictation) says where the sound goes with each recognizer.

### Closing the microphone

Icebow has the microphone for dictation, and a program it starts could record by that permission. So the sandbox keeps
plugins from it where the system can:

| System | Kept from the microphone | Not kept from it |
| --- | --- | --- |
| macOS | Every plugin | |
| Linux | Every plugin | |
| Windows | Plugins on Node.js, whose files are limited | Node.js with `"filesystem": "host"`, and any other program |

Windows has a switch for all desktop programs at once, and none for a single one. There the approval says: "Can record with
this computer's microphone: Windows cannot refuse it to this plugin's program." Settings goes on saying so for as long as
the plugin is installed.
