<p align="center">
  <img src="packaging/icon.png" width="160" alt="Fragua icon">
</p>

<h1 align="center">Fragua</h1>

<p align="center">
  A native macOS development workspace written in Rust + GPUI.<br>
  Terminal, editor, Git, Claude Code, servers and focus tools in one fast window.
</p>

<p align="center">
  <a href="https://github.com/judare/fragua/releases/latest"><b>Download the .dmg (Apple Silicon)</b></a>
</p>

![Fragua](docs/screenshots/main.png)

## The best parts

- **Native, GPU-rendered, no Electron.** Rust + GPUI at 120 fps. It opens instantly and stays responsive with dozens of tabs.
- **Built around Claude Code.** Claude terminals get a context ring, a model/effort switcher, session history (`/resume`) and a sessions board. Fragua acts as Claude's IDE (diffs, selection, open files), and you get an alert when Claude finishes.
- **Talk to Claude.** The Voice button in the Claude bar records, transcribes on your Mac (whisper.cpp) and sends the text as a prompt.
- **An MCP server built in.** Claude can see your dev servers, run commands over SSH, drive your Brave browser (open, screenshot, eval JS, pick an element) and read or draft WhatsApp messages. Nothing is sent without your review.
- **Projects with many repos.** Open a folder and every Git repository inside is detected. Each project keeps its own terminals, files and servers, and opens in its own window.
- **A real editor.** Tree-sitter highlighting, LSP hover, multi-cursor (⌥-click, ⌘D, ⌃⌘G), ⌘-click links and paths, project search.
- **A VS Code-style Git UI.** Full-file diffs with word-level highlights, staging per change, blame, merge conflict helpers and a 90-day activity heat map.
- **GitHub from inside.** Actions panel (one row per workflow, filtered by branch), Tags panel that publishes releases.
- **Dev servers and SSH.** Run/stop dev servers per repo with live ports. Add servers per project, over SSH or AWS SSM (no open ports), with an SFTP browser and terminals.
- **Opens almost anything.** Office, PDF, PPTX, spreadsheets, CSV (table or edit), images with zoom/pan, video. Export Markdown to a branded PDF.
- **Smart terminal.** xterm mouse reporting, hover previews of paths and images, ⌘-click paths, search, scrollback restored after a restart. Paste an image and it goes straight to Claude.
- **Focus mode for real.** Projects can have opening hours (locked outside them, with emergency extensions). Websites can be blocked system-wide via `/etc/hosts` or just in Brave, on a schedule, and adult content is blanked.
- **WhatsApp inside.** Chats, voice notes, forwarding, notifications and an "unanswered" filter. Claude drafts the replies, you send them.
- **⌘Space launcher.** Apps, URLs, projects, files and project actions.
- **Small things.** TOTP 2FA codes from the Keychain, music/podcast/video player, light/dark theme, Claude usage meters (5 h / weekly).

## Fragua vs VS Code and others

| | **Fragua** | VS Code | Cursor | Zed | Warp | iTerm2 |
|---|---|---|---|---|---|---|
| Stack | Rust + GPUI (Metal) | Electron | Electron (VS Code fork) | Rust + GPUI | Rust | Objective-C |
| App on disk | **59 MB** | ≈ 400–600 MB | ≈ 500–700 MB | ≈ 200–350 MB | ≈ 250 MB | ≈ 100 MB |
| Startup to window | **0.9 s** cold | ≈ 1.5–3 s | ≈ 2–4 s | < 1 s | ≈ 1–2 s | < 1 s |
| Idle RAM, 1 window | **≈ 50 MB RSS / 76 MB footprint** | ≈ 300–600 MB | ≈ 400–900 MB | ≈ 150–300 MB | ≈ 200–400 MB | ≈ 80–150 MB |
| Idle CPU | **≈ 0.6 %** | 0–2 % (extension host) | 0–3 % | ≈ 0–1 % | ≈ 0–2 % | ≈ 0 % |
| Processes | 1 + 1 small MCP helper per Claude session | 6–10+ (main, renderer, GPU, extension host, utilities) | 8–12+ | 1–3 | 1–3 | 1 + 1 per shell |
| Terminal | ✅ alacritty VT, GPU | ✅ xterm.js | ✅ xterm.js | ✅ alacritty VT | ✅ | ✅ |
| Code editor + LSP | ✅ tree-sitter, hover | ✅ full | ✅ full | ✅ full | ❌ | ❌ |
| Git UI (diff, stage, blame) | ✅ | ✅ | ✅ | partial | ❌ | ❌ |
| Claude Code IDE integration | ✅ built in | ✅ extension | ✅ extension | ✅ (ACP) | ❌ | ❌ |
| MCP for browser, servers, SSH, WhatsApp | ✅ built in | ❌ | ❌ | ❌ | ❌ | ❌ |
| Dev servers, SSH/SFTP, GitHub Actions | ✅ built in | extensions | extensions | ❌ | partial | ❌ |
| Focus mode / website blocking | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| Extension ecosystem | small (plugins) | **huge** | huge (VS Code's) | growing | ❌ | ❌ |
| Platforms | macOS (Apple Silicon) | macOS, Windows, Linux | macOS, Windows, Linux | macOS, Linux, Windows | macOS, Linux, Windows | macOS |

**How these numbers were taken.** Fragua: release build on an Apple M3 with macOS 27, one terminal open, measured with `ps`, `top` and `footprint` (method in [PERFORMANCE.md](PERFORMANCE.md)). With a full working day open (several projects, many Claude terminals, Git, music) the main process sits around 450 MB footprint, still in one process. The other apps were not measured on the same machine: their values are typical ranges from public reports and vary a lot with version, extensions and open files. Run the commands in PERFORMANCE.md against any app to compare on your own Mac.

Where Fragua is not the right tool: you need Windows/Linux, a large extension ecosystem, remote containers, debuggers or notebooks. VS Code and Cursor win there.

## A tour

### Launcher (⌘Space)
Works from any app, even over a browser. Apps, URLs, projects, files, calendar events, project actions (Claude, terminal, Git, GitHub Actions, dev servers) and prefixes like `ssh`, `claude`, `repo`, `gh`, `pr`.

![Launcher over a web page in Brave](docs/screenshots/launcher.png)

### Clipboard history (⌃⌘V, or move the mouse up to the notch)
Everything you copy comes back as a strip of cards with a preview: text, links, colors, images and files. Enter pastes into the app you were in, ⌘1…9 pastes directly, ⌘D favorites, and images and files can be dragged out of the card. Colors open in HEX, RGB, HSL, CMYK and SwiftUI. Copies from password managers are never stored, and nothing leaves your Mac.

![Clipboard shelf](docs/screenshots/clipboard.png)
![Clipboard color preview](docs/screenshots/clipboard-preview.png)

### Music, podcasts and video (⌘⇧M)
Search YouTube without opening a browser and play it here (yt-dlp underneath). Playback starts in about 2 s, songs are cached for offline replay, and "Watch later" downloads podcasts and videos. Global controls (⌃⌥Space, ⌃⌥←/→) and a now-playing card in the sidebar. YouTube and YouTube Music links that reach Brave are played here and the tab closes.

| | |
|---|---|
| ![Music search](docs/screenshots/music.png) | ![Now playing card](docs/screenshots/music-player.png) |

### Workspace
Editor, terminal, Git and Claude Code in one native window.

| | |
|---|---|
| ![Editor and terminal](docs/screenshots/editor.png) | ![Git diff](docs/screenshots/git.png) |
| ![Claude Code sessions](docs/screenshots/claude.png) | |

## Under the hood

- **One small native process.** About 70k lines of Rust in 11 crates. It opens in under a second and idles around 50 MB of RAM. No Electron, no embedded browser, no background services. See [PERFORMANCE.md](PERFORMANCE.md).
- **Fragua is Claude's IDE.** It speaks the same protocol as the VS Code and JetBrains extensions: a local WebSocket MCP server, so any `claude` started in a Fragua terminal connects by itself, sees your selection and opens diffs for you to accept or reject. The built-in MCP server also hands Claude your Brave (`brave_open`, `brave_screenshot`, `brave_eval_js`, `brave_pick_element`), your dev servers, SSH and WhatsApp drafts.
- **Floating Brave button.** A small button over any Brave page opens a new Claude Code terminal in Fragua with your prompt, the URL and the selected text. The inspect button lets you click an element and sends its selector, styles, HTML and a screenshot.
- **Built with GPUI** (the UI framework of Zed) and `alacritty_terminal` for the VT emulation. Tree-sitter for highlighting, LSP for hover.
- **Everything optional is a plugin.** Music and video, WhatsApp, Google Calendar and Gmail, HTTP client (Postman collections), clipboard, 2FA, SSH, AI usage meters and the website blocker switch on and off from one screen. External plugins are a folder with a `plugin.json`. See [docs/PLUGINS.md](docs/PLUGINS.md).
- **Private by default.** State lives in `~/Library/Application Support/juan-terminal/`. The clipboard, WhatsApp and 2FA data stay on your Mac, and Claude drafts messages but never sends them.
- **Decisions are written down.** [DECISIONS.md](DECISIONS.md) explains choices like pinned GPUI from crates.io, runtime Metal shaders and `$SHELL -l`.

## Install

Download the latest `.dmg` from [Releases](https://github.com/judare/fragua/releases/latest), open it and drag **Fragua** to Applications. The build is not notarized, so the first time right-click the app and choose **Open**.

**Windows (preview, x64, Windows 10 1809+):** download `Fragua-vX.Y.Z-x64-setup.exe` from the same release and run it (per-user install, no admin; the installer isn't signed, so SmartScreen asks once: **More info → Run anyway**). Projects, editor, terminals (PowerShell), git, search, Claude, SSH, HTTP and WhatsApp text work; macOS-only parts are hidden or inert there: music/video, voice notes, PDF viewer, clipboard history, passwords, 2FA, Google, Brave tools, website blocker, notifications and in-app updates. Shortcuts use Ctrl for ⌘ (Ctrl+Shift inside terminals), and the launcher opens with Alt+Space. State lives in `%APPDATA%\Fragua`.

From source:

```sh
cargo run --release              # run it
./packaging/build-app.sh         # build and install Fragua.app into /Applications
```

State lives in `~/Library/Application Support/juan-terminal/` (the folder keeps its original name).

## Shortcuts

| | |
|---|---|
| ⌘, | Settings (`settings.toml`: project schedules, blocked websites) |
| ⌘O | Open folder as project (auto-detects Git repos) |
| ⌘⇧O | Add repository to current project |
| ⌘⇧N | New window |
| ⌘T / ⌘W | New / close terminal tab |
| ⌘⇧] ⌘⇧[ / ⌃Tab | Next / previous tab |
| ⌘C / ⌘V | Copy selection / paste |
| ⌘K | Clear terminal + scrollback |
| ⌘B | Toggle sidebar |
| ⌘= ⌘- ⌘0 | Font size |
| ⇧PgUp/PgDn, ⌘Home/End | Scroll |
| ⌘N | New untitled file (first save asks where; the extension sets the language) |
| ⌥-click | Add / remove a cursor |
| ⌥⌘↑ / ⌥⌘↓ | Add cursor above / below |
| ⌘D / ⌃⌘G | Select next / all occurrences (multi-cursor); Esc back to one cursor |

Terminal output (last 5,000 lines) is saved on quit / window close and shown again when the tabs are restored.

## Settings

`~/Library/Application Support/juan-terminal/settings.toml` (⌘, opens it; applied on save):

* `[projects.<id>] schedule = [{ days = [...], start = "HH:MM", end = "HH:MM" }]`: hours a project
  can be opened (Mac local time, or a fixed `utc_offset = "-05:00"`). Outside them it is locked in the
  sidebar and, if open, closed (files saved, 5-minute warning). Folders on disk are never touched.
* `blocked_websites = [...]`: blocked system-wide via a managed block in `/etc/hosts` (macOS asks
  for the admin password when the list changes). Additions apply at once; removals only after
  24 h. They are also blanked in Brave.
* Brave guard (DNS untouched; needs Brave › View › Developer › Allow JavaScript from Apple
  Events): `brave_blocked_websites` (e.g. YouTube) are always blank, `[[website_schedules]]`
  outside their hours, a project's `websites` while it is locked; `brave_no_video_websites`
  (e.g. x.com) lose their videos; any page with many adult keywords is blanked.
* Emergencies: opening a locked project offers "Open for 1 hour / 4 hours"; ⌘⇧P → "Keep Project
  Open 1 More Hour" extends the open one.

## Tests

```sh
cargo test --workspace
```

See [ARCHITECTURE.md](ARCHITECTURE.md), [DECISIONS.md](DECISIONS.md), [ROADMAP.md](ROADMAP.md), [PERFORMANCE.md](PERFORMANCE.md).
