# Plugins

Fragua is a core (projects, files, editor, terminals, Git, Claude, Tools, Ports, dev servers)
plus plugins. The **Plugins** view (plug icon in the sidebar's mode row, View › Plugins, or
⌘⇧P → "Plugins") lists them with an on/off switch; clicking one opens its **page** in a tab,
like an extension page in VS Code: description (Detalles) and its options (Configuración).

## Layout

```
crates/app/src/plugins/
  mod.rs              registry: manifests, on/off + settings state, external plugins
  panel.rs            the Plugins list (sidebar)
  detail.rs           a plugin's page (header, Detalles, Configuración)
  media/              Música, podcasts y videos (YouTube via yt-dlp)
  whatsapp/           WhatsApp (chats, notifications, Dock badge, MCP tools)
  google/             Google Calendar y Gmail (OAuth, agenda, Meet links, unread mail)
  http/               Cliente HTTP (Postman v2.1 collections / environments, curl)
  clipboard/          Portapapeles (history, favorites, notch shelf, paste from the launcher)
  two_factor/         Códigos 2FA (TOTP)
  passwords/          Contraseñas (Keychain + Touch ID, autofill in any app; off by default)
  ssh/                Servidores SSH (client in crates/ssh_remote)
  orca/               Orca (pestaña Orca ⌘⌥O, worktrees de Orca, panel lateral)
  ai_usage/           Métricas de uso de IA (⌘⇧U)
  website_blocker/    Bloqueo de sitios (adult, gambling, YouTube…: /etc/hosts + Brave)
  browser/            Navegador (WKWebView en tabs del editor; off by default)
  desktop.rs          Ventana y Dock (pantalla completa, Dock oculto, apps abiertas; off by default)

~/Library/Application Support/juan-terminal/
  plugins.json        on/off and settings of every plugin
  plugins/<plugin>/   external plugins, one folder each, with a plugin.json
```

Each built-in plugin folder has a `mod.rs` with its `manifest()` (id, name, description,
settings), an `ABOUT` text (Markdown) for its page and the plugin's modules. Plugins with their
own settings UI (Google account, HTTP collections, clipboard, downloads) return it from
`plugins::config_view`.

Settings are on/off switches (`spec`, `spec_off`) or choices (`choice`: a few values shown as
pills, read with `plugins::choice_value` / `choice_number`). The host asks `plugins::enabled(id)` and
`plugins::setting(id, key)` at each integration point (sidebar, launcher, command palette,
MCP server, Dock badge, notifications, /etc/hosts).

## Built-in plugins

All installed and on by default (except **Contraseñas**, which starts off: it needs
Accessibility and acts in other apps); with everything on, the app behaves exactly as before (same
shortcuts, notifications and Dock badge). Their version is the app's: they update with Fragua.

| id | Plugin | Settings |
|---|---|---|
| `media` | Música, podcasts y videos | Atajo global ⌘⇧M · descargas en el launcher · seguir al terminar · descargar podcasts / Ver después · borrar al terminar · borrar descargas a los N días · caché de canciones · calidad de video |
| `whatsapp` | WhatsApp | Notificaciones · sin leer en el Dock |
| `google` | Google Calendar y Gmail | Aviso N min antes · próxima reunión en la barra lateral · launcher · notificar correos |
| `http` | Cliente HTTP | Seguir redirecciones · verificar TLS · tiempo máximo |
| `clipboard` | Portapapeles | Abrir desde el notch · atajo global ⌃⌘V · pegar al elegir · entradas guardadas · días |
| `2fa` | Códigos 2FA | — |
| `passwords` | Contraseñas (off by default) | Sugerir al enfocar un campo · atajo global ⌘⇧\\ · ofrecer guardar al iniciar sesión |
| `ssh` | Servidores SSH | — |
| `orca` | Orca | Abrir por defecto · panel de worktrees |
| `ai-usage` | Métricas de uso de IA | Botón en la barra lateral |
| `website-blocker` | Bloqueo de sitios | /etc/hosts · Brave (bloqueados, horarios, sin video) · filtro adulto |
| `video-editor` | Editor de video (off by default) | Sugerir abrirlo al detectar `video-studio.json` · modelo de Claude (Opus/Sonnet). Modo ⌥⌘V: biblioteca del proyecto, estudio con vista previa nativa, marcas, revisión con IA y render (Chromium CDP + ffmpeg); los envíos a Claude van a una terminal real |
| `browser` | Navegador (off by default) | Abrir links en Fragua · bloquear anuncios · bloquear cookies de terceros · restaurar tabs · inspector web · buscador. Tabs del editor con un `WKWebView` nativo (perfil persistente propio, reglas `WKContentRuleList`); ⌘⇧B nuevo tab, ⌘⇧↵ tamaño completo; cerrar un tab termina su proceso web. Con el plugin activo, el MCP de Fragua da a Claude `browser_*` (tabs, abrir, captura, JS, elegir elemento; socket `<state>/browser/control.sock`) en vez de `brave_*`, y el bloqueador de sitios aplica sus reglas de Brave (listas, horarios, filtro adulto, sin video) también aquí |
| `desktop` | Ventana y Dock (off by default) | Siempre a pantalla completa (la ventana ocupa la pantalla; el doble clic en la barra no la achica) · ocultar el Dock (`defaults` autohide + delay 1000; los valores previos en `<state>/desktop-dock.json` vuelven al apagarlo). Con el Dock oculto, una franja abajo hace de Dock: Finder, Papelera y las apps abiertas (clic: ir; ×: cerrar); la ventana ocupa también el alto del Dock |

Switching off:

* **media**: stops playback, hides the card, theater, search and ⌘⇧M results. The global keys
  (⌃⌥Space, ⌃⌥←/→, ⌘⇧M) stay registered but do nothing until the app restarts.
* **whatsapp**: hides the tab, stops notifications and the Dock count, removes the WhatsApp MCP
  tools from new Claude sessions. The connection itself closes at the next restart.
* **2fa / ssh**: hide their sections of the Servers view (ssh also the "+" menu entries and the
  `list_servers` / `ssh_exec` tools).
* **passwords**: the field watcher idles, no bubbles or save prompts, and ⌘⇧\\ is given back
  to the system (within ~2 s). Accounts and Keychain items stay.
* **orca**: hides the Orca sidebar tab, the "Orca worktrees" panel, its launcher/palette
  entries and its "+" / context menu items, and stops Orca from being the default project tab
  (Claude is used again). The ⌘⌥O key stays registered but does nothing until the app restarts.
* **website-blocker**: switching it (or one of its parts) off takes **24 hours**, like removing
  a site from the list: no impulse unblocking. Switching on is immediate. The lists and
  schedules stay in `settings.toml` (⌘,); project schedules are core and keep working.

### Contraseñas

Accounts (title, username, sites, desktop app bundle ids) in `passwords.json`; passwords only in
the Keychain (generic passwords, service `fragua-passwords`), written through `security -i`
with hex data on stdin so they never appear in a process's arguments. Touch ID
(`LAPolicyDeviceOwnerAuthentication`, falls back to the Mac password) before every fill, reveal,
copy, edit, delete or update; saving a new login from the browser doesn't ask.

* **Autofill**: a background thread polls the focused element of the app in front through the
  Accessibility API (`AXManualAccessibility` turns on Chromium/Electron trees). A secure text
  field, or a username field next to one, opens a non-activating panel under it with the
  accounts for that page's host (`AXURL` of the web area, AppleScript fallback) or that app's
  bundle id. Filling focuses each field (`AXFocused`), ⌘A and types Unicode key events.
* **⌘⇧\\**: picker with search over every account; with no field focused it copies the
  password as concealed (Fragua's clipboard history skips it) and clears it after 45 s.
* **Saving**: when a login field gets focus in Brave/Chrome/Edge/Vivaldi, a listener goes into
  the tab (JavaScript from Apple Events). On submit it keeps username/password in
  `sessionStorage`; once the password field is gone (logged in / navigated) the watcher reads it
  back and shows "¿Guardar…?" / "¿Actualizar…?" ("Nunca aquí" per domain).
* **Import**: Brave/Chrome `Login Data` (all profiles), decrypted with the "… Safe Storage"
  Keychain key (PBKDF2-SHA1 + AES-128-CBC); or a CSV (Chrome, Apple Passwords, 1Password,
  Bitwarden). Existing site+username pairs are skipped. iCloud Keychain / Passwords.app items
  aren't readable by other apps: export them to CSV.
* Not done: macOS's native AutoFill provider (needs an app extension with Apple's
  `autofill-credential-provider` entitlement).

### Google Calendar y Gmail

Read-only OAuth (Calendar + Gmail scopes) with an OAuth client of type *Desktop app* created
once in Google Cloud Console; the plugin page walks through it. Client secret and refresh token
are in the Keychain (`Fragua Google`), the account address in `google.json`. Synced every 2
minutes; launcher keywords `meet`, `agenda`, `mail`; tab ⌘⇧P › "Google: Agenda y correo".

### Cliente HTTP

Collections and environments are Postman v2.1 JSON in `<state>/http/` (fields Fragua doesn't
edit are kept). Dropping a `*.postman_collection.json` / `*.postman_environment.json` (or any
JSON that looks like one) on the window imports it and switches the plugin on. Requests go
through `/usr/bin/curl`; `{{variables}}` come from the active environment and the collection,
auth is inherited from folders / collection. Pre-request and test scripts aren't run.

### Portapapeles

Polls the pasteboard's change count twice a second; keeps text (classified as text / link /
color), images (PNG in `clipboard-assets/`) and Finder files (paths). Concealed / transient
copies (password managers) are skipped. History in `clipboard.json`.

`shelf.rs`: the history as cards in a PopUp panel that drops out of the notch. NSEvent
mouse-moved monitors (no polling) only forward moves that touch the top edge, or any move while
the shelf is open (leave check). The panel overrides `constrainFrameRect:toScreen:` to sit over
the menu bar. Keys are taken with `intercept_keystrokes` before the search box. Images / files
drag out through a native `NSDraggingSession`. Picking closes the panel, re-activates the app
that was in front and pastes with a synthetic ⌘V (needs the Accessibility permission).
`JT_SHELF_AT_START=1` opens it 3 s after launch for manual testing.

## External plugins

A plugin is a folder (usually a git repository) with a `plugin.json`:

```json
{
  "id": "hello",
  "name": "Hello",
  "description": "Ejemplo de plugin para Fragua",
  "version": "0.1.0",
  "author": "Tu nombre",
  "default_enabled": true,
  "settings": [
    { "key": "loud", "label": "Gritar", "help": "Saludo en mayúsculas", "default": false }
  ],
  "commands": [
    { "title": "Saludar", "run": "if [ \"$FRAGUA_SETTING_LOUD\" = 1 ]; then echo HOLA; else echo hola; fi" }
  ],
  "mcp": {
    "command": "./server.js",
    "args": [],
    "env": { "LOG_LEVEL": "info" }
  }
}
```

* `id`: letters, digits, `-`, `_`; unique (built-in ids are taken).
* `settings`: on/off switches shown in the Plugins view.
* `commands`: listed in ⌘⇧P as "<name>: <title>". `run` goes to `zsh -c` in a new terminal tab
  (cwd: the project folder) and the tab stays open afterwards.
* `mcp` (optional): a stdio MCP server added to the Claude sessions started in Fragua (key
  `plugin-<id>`). A command starting with `./` is relative to the plugin folder, which is also
  its working directory.
* Commands and the MCP server get `FRAGUA_PLUGIN_ID`, `FRAGUA_PLUGIN_DIR` and
  `FRAGUA_SETTING_<KEY>` (`1`/`0`) in their environment.

Install: Plugins view › **+** › paste the git URL (`git clone` into `plugins/<name>`), or copy
the folder there by hand and press reload. **Actualizar** runs `git pull --ff-only`; **Quitar**
moves the folder to the Trash.

External plugins run with your user's permissions: only install plugins you trust.
