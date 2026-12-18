# Black Mesa

A local AI assistant for Windows. A fork of [OpenUltron](https://github.com/codeWithNitish01/OpenUltron), rebuilt in Rust as one small program. The interface follows Ultron's neural HUD (a living core, transcript and system panels, a command bar) drawn in liquid glass with [rust-glass](https://github.com/LongJoeSilv3r/rust-glass).

- **Chat** with models from **Ollama** or **Magnitude**, on your own PC. Replies stream in and are saved.
- **Coding agents as brains**: pick **Claude Code** or **OpenCode** in the model picker. They work in a folder you choose, keep their own session per conversation, and only change files without asking if you turn that on (Brains drawer).
- **Natural voice**: replies are spoken with **Kokoro**, a neural voice that runs locally, sentence by sentence as they arrive. You can also use any voice you cloned or designed in **Voice Studio**, with Kokoro as the fallback.
- **Talk to it**: press Space, tap the core or click the mic; speech is understood locally with whisper.cpp.
- **Brains drawer**: pick the model that answers, search the Ollama library or Magnitude's suggestions, download with progress, delete, or load.
- **Pilot**: it looks at the screen and uses mouse and keyboard to do a task. It asks before steps, always asks before risky ones, refuses card numbers and passwords, and stops when you press Esc twice.
- **Memory and reminders**: it remembers facts you tell it; reminders pop up and are read aloud, even from the tray.
- **Live system panel**: CPU, memory, GPU and VRAM, disk, a health ring, and what the brain is doing right now. Eight interface colours in Settings.
- **Phone and other devices**: open it from any device on your Wi-Fi with a QR code and a private key. Phones get the same natural voice.

## Build and install

```
cargo build --release
target\release\black-mesa.exe --install E:\BlackMesa
```

The installer copies the program, adds Desktop and Start Menu shortcuts and an entry in Settings → Apps. Data lives in `data\` next to the program. Install the voice pack from Settings → Voice (about 510 MB).

Developer checks: `--selftest DIR` drives the real interface headless against a model, `--snapshot DIR` renders every page to PNG, and `bun tools/mock-model.ts` is a fake model server.

Licensed under Apache-2.0; see LICENSE and NOTICE.
