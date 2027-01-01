# Speech Recognition Plugins

Status: built. The checks by hand on a Mac and an iPhone in [section 10](#10-build-order) and
[section 11](#11-to-confirm-while-building) are still to be done. The other plugin abilities are in
[`plugin-abilities.md`](plugin-abilities.md).

## 1. Goal

A plugin can turn speech into text for Icebow's own dictation: a local Whisper, a cloud service, or a model that knows a
trade's words.

Icebow keeps the mic button, the recording, the permission, the level meter and the message box. The plugin gets sound
and gives back text. It never needs to open a microphone, and it never writes into the message box.

Not in the first version: dictation in a browser, plugins that speak (`audio.play` covers that), always-on listening,
telling speakers apart, and sending the plugin words from the session as hints.

## 2. Shape

Today each platform's code both records and recognizes, so there is no place for another recognizer:

```text
 composer · held_mic · cards
              |
      voice::start / start_pcm_stream
              |
   +----------+-----------+-------------------+
 macos.rs   ios.rs    android.rs         windows/
 mic +      mic +     SpeechRecognizer   mic + X-ASR
 Speech     Speech    (records itself)   or SAPI
```

Proposed: recording and recognizing are two layers. A dictation is a source of sound joined to a recognizer.

```text
 composer · held_mic · cards            (unchanged: same Dictation, same Event)
              |
        voice::start(source)
              |
     +--------+---------------------------+
     |  recognizer the person chose       |
     |                                    |
  this device's own                 a plugin's
  Speech · SpeechRecognizer         desk/plugins/speech.rs
  X-ASR · SAPI                           |  speech.* over icebow/2
     |                                   |
     +--------+--------------------------+         host
              |                                     |  runtime/speech.rs
       audio/microphone                             |  icebow-plugin/1
  this device's mic · TV remote's mic          plugin process
```

- `audio/microphone` is new. It gives mono samples at 16 kHz and knows nothing of speech.
- A TV remote's microphone becomes one more source, so `start` and `start_pcm_stream` become one function.
- Android's `SpeechRecognizer` records by itself, so there the device's own recognizer keeps its own microphone. This is
  the one exception, and it stays inside `voice/android.rs`.
- `voice` knows of plugins only as a hook: the desk tells it which recognizer the person chose (`voice::choose_by`).
- `air` still belongs to `Dictation`, so sound that plays stops for a plugin's recognizer too.

## 3. Manifest

Requires `"tier": "subprocess"` and `"speech"` in `inject`.

```json
"inject": ["speech"],
"recognizers": [{
  "id": "large",
  "name": "Whisper large",
  "languages": ["en", "zh", "ja"]
}]
```

- At most 8 per plugin. `id` follows the tool name rules.
- `languages` is only shown in Settings, by name up to four and as a count past that. Leave it out for a recognizer that
  takes any language.
- `"runtime": { "persistent": true }` keeps the process running, which suits a local model that takes seconds to load.

## 4. Messages

All sound is mono, 16-bit little-endian, 16 kHz, written as base64, about a tenth of a second at a time. That is about
43 KB a second on the link.

| App → host | Host → plugin | Plugin's answer |
| --- | --- | --- |
| `speech.start { dictation, plugin, recognizer, language }` | `plugin.speech.start`, request, 10 s | `{}` or an error |
| `speech.sound { dictation, data }` | `plugin.speech.sound`, notification | none |
| `speech.finish { dictation }` | `plugin.speech.finish`, request, 60 s | `{ text }` |
| `speech.cancel { dictation }` | `plugin.speech.cancel`, notification | none |

| Plugin → host | Host → app |
| --- | --- |
| `speech.partial { dictation, text }`: all of it so far, not only what is new. The answer, `{ wanted }`, is `false` once the dictation is over | `Frame::Speech`, `partial` |
| the answer to `plugin.speech.finish` | `Frame::Speech`, `final` |
| an error, a missed deadline, or the process ending | `Frame::Speech`, `failed`, with why |
| `speech.failed { dictation, why }`: it can't go on, though nothing was asked of it | the same |
| `speech.status { recognizer, state, percent?, why? }` | `PluginSummary.recognizers` |

- **The final text is an answer, not an event.** It has a deadline and an error, and there can be only one.
- **Partial text is optional.** A plugin for a service that takes a whole recording collects the sound and
  answers only `plugin.speech.finish`. The app shows its finishing state meanwhile, as it does today.
- **Notifications are new.** Today every host-to-plugin message waits for an answer, which would mean ten answers a
  second here. `PluginProcess` gains `notify`. `plugins/sdk.mjs` already takes messages without an `id`.
- **Loading.** A plugin answers `start` at once, keeps the sound, and loads meanwhile. A model still being downloaded is
  `speech.status` `preparing` with a percent, which Settings and the mic button show. A press still says why it can't be
  used, and offers this device's own.
- **`language`** is the app's language, such as `zh-Hans`. A plugin may offer its own choice in `config`.

An older host lists no recognizers, so nothing of it is offered in Settings.

### Limits

- One dictation at a time per app and four per host. A fifth is refused with a reason.
- Ten minutes per dictation. The host then finishes it as if the person had, so no words are lost.
- The app has room for about 25 seconds of sound on its way to the host, and the host for a minute of sound the plugin has
  not taken. Past either the dictation fails as too slow.
- Missed deadlines and crashes count toward the circuit breaker, and a whole dictation counts as one call. So a plugin
  that starts well and then crashes each time is given up on too. A plain error does not count.

## 5. Choosing a recognizer

**Settings → General → Speech recognizer**, kept per device, as a phone and a Mac may want different ones:

```text
 ( ) This device's own
 (•) Whisper large          Local Whisper · On Studio Mac · No internet access
 ( ) Nova                   Deepgram · On Studio Mac · Can send sound over the internet
```

A plugin whose `permissions.network` names only a server on the computer it runs on, such as a speech server at
`http://127.0.0.1:8000`, counts as having no internet access for as long as that is the address in its settings.

- **Installing never chooses.** The device's own stays the default until the person picks another.
- **Where it runs.** This computer if it has the plugin, else the session's computer, else another connected one. When
  several have it, a second row lets the person name one, and then only that one is used.
- **No silent swap.** If the chosen recognizer can't be reached or fails, dictation says so and offers
  **Use this device's own** once. Someone who chose a local model did so to keep their voice from Apple or Google.
- **What was heard stays.** Partial text stays in the message box when a dictation fails.
- The settings are in the catalog as `speech_recognizer` and `speech_computer`, guard `Ask`: an agent can propose them, and
  only the person's yes changes who hears them.

The mic button shows wherever there is a microphone, which brings it to Mac and Windows desktops, beside Send. There is no
Icebow app for Linux, only a host, so nothing records there.

## 6. Rules the host keeps

- **Only an app can dictate.** `speech.*` is refused from agents and plugins, as `app.opened` is.
- **A plugin hears one dictation at a time that a person started,** and only if its recognizer is the chosen one.
- **Sound is not kept.** The host holds it only until it is written to the plugin. It is never logged or stored.
- **Text is only text.** It goes where the person was dictating, and nothing sends it but the person, or the remote's
  existing auto-send. `partial` and `final` are cut at 32 KB.
- **The approval says it.** Installing shows "Hears what you dictate, if you choose it as your speech recognizer", then
  either "It has no internet access" or where it can send sound. An update that adds network access warns as it does
  today, and names the recognizer if it is in use.
- **The microphone is closed to plugins,** and where Windows can't do that, the approval says so. See below.

### Closing the microphone

Icebow has microphone access for dictation, and a program it starts could record by that permission. What keeps a plugin
from doing so:

| | Kept from the microphone | Not kept from it |
| --- | --- | --- |
| macOS | every plugin: the sandbox profile denies `device-microphone` and `device-camera` | |
| Linux | every plugin: `/dev` is replaced, and so is the folder in `/run` with the sound servers' sockets, also with `"filesystem": "host"` | |
| Windows | a Node.js plugin, unless it asks for `"filesystem": "host"`: it neither loads native code nor starts programs | any other program |

Windows was tried with a small program that opens the microphone. It recorded both under the restricted token and in an
AppContainer that had no capability for it. Windows has a switch for all desktop programs at once, and none that Icebow
could set for one of them. So the approval says it instead: "Can record with this computer's microphone: Windows cannot
refuse it to this plugin's program." The plugin's entry in Settings says so for as long as it is installed, and an update
that brings this about warns too.

## 7. Recording on each platform

| | Today | Change |
| --- | --- | --- |
| macOS | `AVAudioEngine` tap inside `begin_system_mic` | move the tap to `audio/microphone`; `Speech` is then fed as it is by a remote |
| iOS | the same, with route and interruption recovery | move the tap and its recovery together |
| Windows | `sound::from_default_mic`, 16 kHz already | move it |
| Android | none of our own | `AudioRecord`; the app already asks for `RECORD_AUDIO` |

Apple's input runs at the device's rate, so the tap converts to 16 kHz. The level meter is worked out here, once, and no
longer by each recognizer.

A plugin's recognizer needs only the microphone permission. On Apple devices the speech recognition permission is asked
only for the device's own.

## 8. The built-in plugins

### Speech server

One built-in plugin that posts the recording to an OpenAI-style `/v1/audio/transcriptions` address:

- `config`: the address, the model and the language. `secrets`: an optional key.
- One plugin covers a Whisper server on the person's own computer and the cloud services that copy that API.
- It sends no partial text, so it is also the simplest example for the authoring guide.

### Soniox

A second built-in plugin, for a service that gives text as it is spoken:

- It opens a WebSocket for each dictation, and sends the sound on as it comes. Settled text and Soniox's guess at the
  rest go out together as `speech.partial`.
- **What is wrong is told first.** Soniox reports a wrong key or an empty balance only after it has connected, so
  `plugin.speech.start` is answered once Soniox takes the sound. The host keeps what is said meanwhile.
- **A lost connection ends the dictation at once,** by `speech.failed`, rather than when the person is done.
- `config`: the region of the key, the languages, the model. `secrets`: the key.

## 9. Words to change

- `PRIVACY.md`, "Dictation": today it says dictation uses the phone's or Mac's recognition. Add that with a plugin
  chosen, sound goes to your computer and to that plugin, and may go where the plugin sends it.
- `.agents/skills/icebow-plugins/SKILL.md`: `recognizers`, the `speech` capability and the messages above.
- New strings in the seven languages.

## 10. Build order

1. **Close the microphone.** A test that a sandboxed plugin can't record, and the rules in section 6.
2. **Split recording from recognizing.** No change for the person. macOS and Windows, then iOS, then Android.
3. **Host.** Protocol types, `PluginProcess::notify`, `runtime/speech.rs` and the manifest. `sdk.mjs` needed nothing new.
4. **App.** `desk/plugins/speech.rs`, the setting, the mic button on desktops.
5. **Speech server plugin**, the authoring guide and `PRIVACY.md`.

Tests that matter most:

- A fake plugin's partial and final text reach the message box, and only the last final counts.
- The plugin exiting, being turned off, missing a deadline, or the app disconnecting ends the dictation, frees the air
  and keeps the partial text.
- `speech.*` from an agent or plugin connection is refused, and so is a recognizer that is not declared.
- Sound sent before the process is up arrives after `start`, in order.
- The Apple recognizers still pass their manual checks after step 2: headphones unplugged, a call coming in, first use
  with no permission.

## 11. To confirm while building

- That denying `device-microphone` works on the older macOS versions Icebow supports. A test checks it on the one it runs
  on.
- That iOS keeps recording steadily with the tap feeding the link and not `Speech`.
