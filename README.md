# Black Mesa

A local AI assistant for Windows. A fork of [OpenUltron](https://github.com/codeWithNitish01/OpenUltron), rebuilt in Rust as one small program, with a liquid-glass interface made with [rust-glass](https://github.com/LongJoeSilv3r/rust-glass).

- **Chat** with models from **Ollama** or **Magnitude**, on your own PC. Replies stream in and are saved.
- **Natural voice**: replies are spoken with **Kokoro**, a neural voice that runs locally, sentence by sentence as they arrive. You can also use any voice you cloned or designed in **Voice Studio**, with Kokoro as the fallback.
- **Talk to it**: click the mic; speech is understood locally with whisper.cpp.
- **Models page**: pick the model that answers, search the Ollama library or Magnitude's suggestions, download with progress, delete, or load.
- **Pilot**: it looks at the screen and uses mouse and keyboard to do a task. It asks before steps, always asks before risky ones, refuses card numbers and passwords, and stops when you press Esc twice.
- **Memory and reminders**: it remembers facts you tell it; reminders pop up and are read aloud, even from the tray.
- **Phone and other devices**: open it from any device on your Wi-Fi with a QR code and a private key. Phones get the same natural voice.

## Build and install

```
cargo build --release
target\release\black-mesa.exe --install E:\BlackMesa
```

The installer copies the program, adds Desktop and Start Menu shortcuts and an entry in Settings → Apps. Data lives in `data\` next to the program. Install the voice pack from Settings → Voice (about 510 MB).

Developer checks: `--selftest DIR` drives the real interface headless against a model, `--snapshot DIR` renders every page to PNG, and `bun tools/mock-model.ts` is a fake model server.

Licensed under Apache-2.0; see LICENSE and NOTICE.
