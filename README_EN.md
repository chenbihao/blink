<h1 align="center">Blink</h1>

<p align="center">
  <strong>Search is just the beginning.</strong>
</p>

<p align="center">
  A smooth Windows launcher that puts search, Chord, AI, and a rich set of local capabilities at your fingertips.
</p>

<p align="center">
  <a href="README_EN.md">English</a> · <a href="README.md">中文</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-blue?style=flat-square" alt="Platform"/>
  <img src="https://img.shields.io/badge/rust-2024-orange?style=flat-square&logo=rust" alt="Rust"/>
  <img src="https://img.shields.io/badge/tauri-2-blue?style=flat-square&logo=tauri" alt="Tauri 2"/>
  <img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="License"/>
</p>

<p align="center">
  <img src="docs/images/blink-rust.png" width="680" alt="Blink Demo"/>
</p>

---

## One Entry Point, More Done

Blink is a Windows launcher and a productivity tool built around Chord actions, context awareness, and composable capabilities.

Press `Alt + Space` to search apps and files or act directly on what's in front of you: translate selected text, open a copied URL, capture a screenshot and run OCR, or use Chord to quickly access voice input, notes, and AI.

These features are not isolated. **Screenshots, the clipboard, notes, OCR, translation**, and **plugins** share the same capability foundation, so content from one context can move directly into another capability—without repeatedly switching apps, saving files, or copying and pasting.

Blink's built-in AI can use these capabilities. With your permission, Blink can also expose them to other agents through its MCP Server.

---

## Instant Search

<p align="center">
  <img src="docs/images/feature-search.gif" width="680" alt="Instant Search"/>
</p>

- **App Search** — Fuzzy matching + Pinyin initials + full Pinyin (`wx` → WeChat, `dksz` → Settings)
- **File Search** — Search all drives with Everything; install the managed engine from Settings
- **Websites & Bookmarks** — Open or search websites by keyword; use `bm` to search browser bookmarks
- **Live Calculator** — Calculation formulas, press Enter to copy
- **Clipboard History** — Background recording, supports fuzzy search
- **Smart Tab** — `Tab` / `Shift+Tab` accept primary and secondary suggestions, from keyword completion to contextual actions
- **Lightning Fast** — Summon < 50ms, first result < 20ms

---

## Context Awareness

<p align="center">
  <img src="docs/images/feature-context.gif" width="680" alt="Context Awareness"/>
</p>

Blink silently senses your context in the background, but never intrudes — use it when you see it, forget it when you don't.

- **Selection Sensing** — Select text in any app, summon Blink to auto-capture it, one-key translate or search (a few apps don't expose UIA text interfaces, so selection may not be detected; in those cases, manually `Ctrl+C` to copy and Blink will read the clipboard content)
- **Clipboard Sensing** — Copied a URL? Auto-suggests "open link". Copied English text? Auto-suggests translation via plugins
- **Ghost Text Autocomplete** — Type `fy`, see gray hint `fanyi `, press Tab to accept quickly, then start typing your content
- **Per-item Control** — Each sensing type can be individually toggled in settings

---

## Plugin Ecosystem

<p align="center">
  <img src="docs/images/feature-plugin.gif" width="680" alt="Plugin Ecosystem"/>
</p>

Plugins run in isolated processes — crashes don't affect Blink's core. Supports Python, Node.js, Rust, or any executable.

- **Plugin Center** — Browse, install, and update official plugins in Settings
- **Translation** — Multiple engines, quick results, and a dedicated window with automatic Chinese–English translation
- **Offline Dictionary** — English–Chinese lookup, Chinese reverse lookup, word forms, and phrases; double-click English words for a quick lookup card
- **Weather** — Clean weather card
- **IP Lookup** — Quick network info check
- **More Possibilities** — Write plugins in your favorite language, JSONL protocol communication, just a few lines of code to integrate

---

## Chord Enhancements

Hold `Alt` in the main window to see the available actions. Press the letter shown next to an action to run it.

| Shortcut | Action |
|---|---|
| `Alt + W` | Open Workbench |
| `Alt + A` | Capture a region |
| `Alt + Q` | Open AI chat |
| `Alt + Space` (hold) | Dictate in Blink or the active app |
| `Alt + C` | Open clipboard history |
| `Alt + E` | Edit the current content or open a blank editor |
| `Alt + S` | Create a sticky note from the search text or start with a blank note |
| `Alt + 1~9` | Activate a result by its position |

### Workbench

Press `Alt + W` in the main window or choose **Open Workbench** from the system tray.

<p align="center">
  <img src="docs/images/feature-chord-workspace.png" width="680" alt="Workbench with workspace tabs, a group of development tools, the shared Dock, and the Images and Notes sidebar"/>
</p>

- **Organize by project** — Pin apps, folders, and websites to separate workspaces. Drag shortcuts into groups and keep everyday tools in the shared Dock.
- **Pick up where you left off** — Stash a screenshot or put away a desktop note. In Workbench, press `Alt + 1` to find your images or `Alt + 2` to see your notes.

[Explore Workbench tips and shortcuts](docs/guide.en.md#3-workbench)

### Screenshots

<p align="center">
  <img src="docs/images/feature-chord-screenshot.gif" width="680" alt="Screenshots"/>
</p>

Screenshots support annotation (rectangle, arrow, text, brush, blur, mosaic, etc.), OCR text recognition, on-image translation, and pin-to-top. OCR uses Windows' built-in engine by default with no additional installation; you can also download PP-OCRv6 on demand for higher-quality local text recognition.

#### Scrolling Screenshots & GIF Recording

Select a screenshot region, then choose from the toolbar:

- **Scrolling capture** — Scroll the page to stitch a long screenshot, or enable automatic scrolling. Annotate, copy, or save when done.
- **Record (GIF / MP4)** — Choose the frame rate and cursor option, then start, pause, or resume. After stopping, trim the ends, delete frames, adjust speed and frame duration, and export your walkthrough as GIF or MP4. MP4 uses the optional media engine, with a setup link in the export dialog, and produces a silent video.

### AI Chat

<p align="center">
  <img src="docs/images/feature-chord-ai.gif" width="680" alt="AI Chat"/>
</p>

### Voice Input

<p align="center">
  <img src="docs/images/feature-chord-voice.gif" width="680" alt="Voice Input"/>
</p>

Hold `Alt + Space` for voice input — supports cloud (OpenAI / Groq) and local (FunASR) dual engines, words appear as you speak with VAD auto-sentence-splitting.

### Other Actions

<p align="center">
  <img src="docs/images/feature-chord-other.gif" width="680" alt="Other Actions"/>
</p>

---

## AI, Skills, and MCP Ready

Capability:
<p align="center">
  <img src="docs/images/feature-capability.png" width="680" alt="Chord 模式"/>
</p>

Capability invocation:
<p align="center">
  <img src="docs/images/feature-ai-cap.gif" width="680" alt="AI capability invocation"/>
</p>

MCP Server:
<p align="center">
  <img src="docs/images/feature-ai-mcps.gif" width="680" alt="Blink MCP Server"/>
</p>

Blink's reusable capabilities can be called by AI and connected to external tools through open protocols:

- **Built-in Capabilities** — AI can invoke search, app, window, image, clipboard, sticky-note, and other capabilities
- **Plugin Invocation** — Installed plugins join the unified AI tool pool
- **Skill Support** — Use `SKILL.md` files to give AI specialized workflows and domain knowledge
- **MCP Client** — Blink can connect to external MCP Servers and use their tools in conversations
- **MCP Server** — Blink can also make user-selected local capabilities available to other agents
- **Independent Permissions** — Manage AI and MCP capability access separately in the feature catalog, without conflating local feature settings with external access
- **Multi-provider Support** — Includes presets for OpenAI, DeepSeek, and more, with support for compatible providers and local models such as Ollama and LM Studio
- **Chat & Attachments** — A standalone agent window with image, text-file, and audio attachments; `/` opens commands and `@` opens the attachment picker
- **Prompts & Editor** — Save reusable prompts, dictate continuously, then polish, shorten, or translate with AI and review before applying

---

## Configuration Sync

Connect WebDAV under **Settings → Storage → Configuration Sync** to manually sync everyday settings, shortcuts, and your prompt library across computers. You can also sync your Workbench layout separately. Local paths, credentials, stashed images, and notes stay on each device.

---

## Ongoing Improvements

- **Core-path Reliability** — Continue protecting summon, focus, input, and first-result performance
- **Capability Foundation** — Let more existing capabilities share implementations and form more natural workflows
- **Capability Discoverability** — Make existing capabilities easier for both users and AI to find, understand, and invoke

See the [Roadmap](docs/roadmap.md) for future directions.

---

## Installation

Download the latest installer from [Releases](../../releases).

---

## Usage

1. Blink sits in the system tray after launch
2. `Alt + Space` to summon the input bar
3. Type app name (Pinyin initials/full Pinyin supported), expression, or plugin trigger word
4. `↑` `↓` to select, `Enter` or `Alt + 1~9` for quick launch
5. While main window is open, hold `Alt` to see Chord quick actions
6. `Esc` or click outside to hide

### Keyboard Shortcuts

| Action | Description |
|---|---|
| `Alt + Space` | Summon / hide |
| `↑` `↓` | Navigate results |
| `Tab` | Accept completion suggestion (e.g. `fy` → `fanyi `) or context recommendation |
| `Shift + Tab` | Accept the secondary suggestion |
| `Enter` | Launch / copy result |
| `Alt + Q` | AI chat window |
| `Alt + A` | Region screenshot |
| `Alt + C` | Clipboard history |
| `Alt + E` | Edit the current content; opens a blank editor when no context is available |
| `Alt + S` | Turn the current content into a sticky note; creates a blank note when no context is available |
| `Alt + W` | Open Workbench |
| `Alt + 1~9` | Quick launch by position |
| `Alt + Space` (hold) | Voice input |
| `Esc` | Hide |

For everyday operations and hidden shortcuts, see [Tips & Tricks](docs/guide.en.md), also available under **Settings → Perception & Interaction → Tips & Tricks**.

---

## Development

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) (version pinned in [rust-toolchain.toml](rust-toolchain.toml))
- [tauri-cli](https://v2.tauri.app/start/prerequisites/) (the `cargo tauri` subcommand behind `cargo tauri dev` / `cargo tauri build`: `cargo install tauri-cli --locked`)
- [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) (MSVC C++ workload; also tick the **C++ CMake tools for Windows** individual component, needed to build the GGUF STT worker)
- [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (pre-installed on Windows 10/11)

### Build & Run

```bash
# First-time dev prerequisites: generate the two build products dev needs in one command (not committed to Git — a fresh clone must run this; skips automatically when products are ready)
# GGUF worker → resources/bin/funasr-worker/ (required by the tauri build script); 
# plugins (debug) → target/debug/ (where dev mode loads them). 
# Force worker rebuild: cargo xtask funasr-worker
cargo xtask prebuild        

# Dev mode
cargo tauri dev

# Release build (compiles the worker and plugins itself, covers the prerequisites above)
cargo xtask release

# Run tests
cargo xtask test
```

### Architecture Overview

```
┌─────────────────────────────────────────────────────┐
│  Frontend (WebView2)                                │
│  Pure HTML/CSS/JS, no build step                    │
└──────────────────────┬──────────────────────────────┘
                       │ invoke / event
┌──────────────────────┴──────────────────────────────┐
│  Tauri Commands Layer                               │
│  IPC entry, connects frontend and backend           │
└──────────────────────┬──────────────────────────────┘
                       │
┌──────────────────────┴──────────────────────────────┐
│  Domain Layer (Four-domain Architecture)            │
│                                                     │
│  Awareness    ── Context sensing (clipboard/        │
│                 selection/foreground app)            │
│  Suggestion   ── Generate suggestions (Ghost Text   │
│                 / smart recommendations)             │
│  Routing      ── Route decisions (Query → best      │
│                 action)                             │
│  Execution    ── Execute actions (unified entry,    │
│                 explicit trigger)                    │
│                                                     │
│  SearchEngine ── Search engines (app/file/          │
│                 calculator/clipboard)                │
│  Capability   ── Capability layer (screenshot/OCR/  │
│                 translation/plugins...)              │
│  AI Provider  ── AI interface (rig-core, switchable │
│                 providers)                          │
└──────────────────────┬──────────────────────────────┘
                       │
┌──────────────────────┴──────────────────────────────┐
│  Infrastructure Layer                               │
│  SQLite / Win32 API / Platform abstraction /        │
│  Plugin process management                          │
└─────────────────────────────────────────────────────┘
```

### Want to dive deeper?

- [`docs/README.md`](docs/README.md) — Documentation hub (product vision, milestones, navigation)
- [`docs/product.md`](docs/product.md) — Product decisions (why it's designed this way)
- [`docs/specs/`](docs/specs/) — Cross-cutting specs (how · hard rules)
- [`docs/phases/`](docs/phases/) — Design decisions and pitfalls per version

---

## Special Thanks

- [Wox](https://github.com/Wox-launcher/Wox) — The pioneer launcher on Windows
- [Alfred](https://www.alfredapp.com/) — Proved that a global input box can be the first entry for human-computer interaction
- [Lertaro](https://github.com/Lertaro/Lertaro) — Open-source file search and productivity launcher for Windows
- [Raycast](https://www.raycast.com/) — Modern launcher experience, gold standard for plugin ecosystems
- [Flow Launcher](https://www.flowlauncher.com/) — Open-source launcher on Windows, a model of community-driven development
- [uTools](https://u.tools/) — Homegrown efficiency tool, reference for localized experience
- [Quicker](https://getquicker.net/) — A feature-rich all-in-one, a source of inspiration
- [Everything](https://www.voidtools.com/) — Lightning-fast file search, Blink's file search integration
- [Ditto](https://github.com/sabrogden/Ditto) — A super handy clipboard management tool
- [QuickLook](https://github.com/QL-Win/QuickLook) — Quick file preview
- [PixPin](https://pixpin.com/) — I'd call it the most powerful screenshot app
- [ScreenToGif](https://github.com/NickeManarin/ScreenToGif) — A reference for GIF region recording and lightweight editing

---

## License

[MIT](LICENSE)
