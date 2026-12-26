# ATerm

> *I vibe code with AI all day, but honestly? I'm tired of switching between my terminal and a coding CLI. Sometimes I just want to `cd` somewhere myself without the AI doing it for me. Sometimes I just want to ask a quick question without opening a whole new session. So I took inspiration from coding CLI agents and built a terminal with the same AI agent capabilities baked in.*

A native terminal with an agent behind `@`. Written in Rust, for Linux, macOS and Windows.

![ATerm](assets/screenshot.png)

## `@`

Type `@` and a space at an empty prompt, ask, and press Enter. The agent knows which commands you ran and what they printed. It can read and change files, run commands, search the web and plan larger work.

- Commands that only look at things run at once. Everything else waits for **Run**, **Always allow** or **Cancel**.
- Changes to files are shown before they are saved.
- When a command fails, **What went wrong?** next to it asks for you.
- It follows the `AGENTS.md` files of your project and the skills in `~/.agents/skills`.
- `Esc` or `Ctrl+C` stops it.

On [Yu OS](https://github.com/YuOS-Labs/Yu-OS), `@` uses the system's own model and there is nothing to set up. Everywhere else, choose a provider under Settings › AI: OpenAI, Claude, Gemini, DeepSeek, Kimi, MiniMax, Azure, Ollama, or any server that speaks OpenAI's chat format. Keys stay in ATerm's own settings file.

## The terminal

- Commands are kept apart, each with how it went and how long it took. Jump between them with `Ctrl+Shift+Up` and `Down`.
- Tabs, splits, find, 190 colour schemes, and a palette for everything: `Ctrl+Shift+P`.
- SSH through your system's OpenSSH, so your keys, agent, `~/.ssh/config`, jump hosts and port forwards all work. Serial ports, telnet and plain sockets too. Connect with `Ctrl+Shift+E`.
- bash, zsh, fish and PowerShell report their commands to ATerm without any setup.

Settings live in `config.toml` in the usual place: `~/.config/aterm`, `~/Library/Application Support/aterm` or `%APPDATA%\aterm`.

## Build

```bash
cargo run --release
```

On Linux this needs `pkg-config` and the headers of `libwayland`, `libxkbcommon` and `libudev`.

| Crate | What it holds |
|---|---|
| `crates/term` | Sessions, the grid, command blocks, shell integration, settings |
| `crates/agent` | The agent: models, tools, what needs permission |
| `crates/app` | Windows and widgets, built on [iced](https://iced.rs) |

Pushing a tag like `v2.0.0` builds installers for all three systems and drafts a release.

## macOS

The app is not notarized yet. If macOS calls it damaged:

```bash
sudo xattr -rd com.apple.quarantine /Applications/ATerm.app
codesign --force --deep --sign - /Applications/ATerm.app
```

## License

MIT. Fonts: JetBrains Mono and Geist, both under the SIL Open Font License. Icons: Lucide, ISC. Colour schemes from the community, collected by [Tabby](https://github.com/Eugeny/tabby).
