//! What a folder is and whether it can go.
//!
//! Two sources: folders recognised by their name plus a marker next to them (`target` beside a
//! `Cargo.toml`, `node_modules` beside a `package.json`, …), and well-known locations: package
//! caches (pip, npm, Gradle, NuGet, Yarn, Cargo), the temp folder, Android emulator images,
//! editor caches, Spotify's cache, the Recycle Bin, leftovers of Windows upgrades and synced
//! folders (Nextcloud, OneDrive…) that would be better on another drive.

use std::path::{Path, PathBuf};

/// How safe removing a folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Safety {
    /// Build output or a download cache: comes back by itself (next build, next install).
    Regenerable,
    /// Might hold something the user wants (emulator images, a generic cache, old files):
    /// shown, but removed to the Trash and only after asking.
    Review,
}

/// What the page offers for a kind of folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Removed for good: it comes back by itself.
    Delete,
    /// Moved to the Trash: may hold something the user wants.
    Trash,
    /// The Recycle Bin of that drive is emptied (its folder can't just be deleted).
    EmptyRecycleBin,
    /// Not removable from an app (owned by the system, or a sync client's folder): what to do
    /// instead.
    Manual(&'static str),
}

/// A kind of folder the rules know.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    RustTarget,
    NodeModules,
    JsBuildCache,
    PythonCache,
    GradleBuild,
    DotnetBuild,
    CacheDirTag,
    PipCache,
    NpmCache,
    YarnCache,
    GradleCache,
    MavenRepo,
    NugetPackages,
    CargoRegistry,
    TempFolder,
    AndroidAvd,
    UserCache,
    AndroidSystemImages,
    AndroidSdkTemp,
    EditorCache,
    SpotifyCache,
    RecycleBin,
    WindowsUpgrade,
    SyncedFolder,
}

impl Kind {
    pub fn safety(self) -> Safety {
        match self {
            Kind::AndroidAvd | Kind::UserCache | Kind::WindowsUpgrade | Kind::SyncedFolder => Safety::Review,
            _ => Safety::Regenerable,
        }
    }

    pub fn action(self) -> Action {
        match self {
            Kind::RecycleBin => Action::EmptyRecycleBin,
            Kind::WindowsUpgrade => Action::Manual(
                "Windows no deja borrarla desde una app. Abre «Liberador de espacio en disco» › «Limpiar archivos del sistema» y marca «Archivos temporales de instalación de Windows» e «Instalaciones anteriores de Windows».",
            ),
            Kind::SyncedFolder => Action::Manual("No la borres: es tu carpeta sincronizada. En la app de sincronización (Nextcloud, OneDrive, Dropbox…) cambia la carpeta a otra unidad con más espacio."),
            k if k.safety() == Safety::Regenerable => Action::Delete,
            _ => Action::Trash,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::RustTarget => "Compilación de Rust (target)",
            Kind::NodeModules => "Dependencias de Node (node_modules)",
            Kind::JsBuildCache => "Caché de build web",
            Kind::PythonCache => "Caché de Python",
            Kind::GradleBuild => "Compilación de Gradle (build)",
            Kind::DotnetBuild => "Compilación de .NET (bin/obj)",
            Kind::CacheDirTag => "Carpeta marcada como caché",
            Kind::PipCache => "Caché de pip",
            Kind::NpmCache => "Caché de npm",
            Kind::YarnCache => "Caché de Yarn",
            Kind::GradleCache => "Caché de Gradle",
            Kind::MavenRepo => "Repositorio local de Maven",
            Kind::NugetPackages => "Paquetes de NuGet",
            Kind::CargoRegistry => "Registro de Cargo",
            Kind::TempFolder => "Archivos temporales",
            Kind::AndroidAvd => "Emuladores de Android",
            Kind::UserCache => "Cachés de programas (.cache)",
            Kind::AndroidSystemImages => "Imágenes de emuladores Android (system-images)",
            Kind::AndroidSdkTemp => "Descargas a medias del SDK de Android",
            Kind::EditorCache => "Caché del editor (VS Code, Cursor…)",
            Kind::SpotifyCache => "Caché de Spotify",
            Kind::RecycleBin => "Papelera de reciclaje",
            Kind::WindowsUpgrade => "Restos de una actualización de Windows",
            Kind::SyncedFolder => "Carpeta sincronizada en esta unidad",
        }
    }

    /// Why it is (or may be) safe to remove.
    pub fn reason(self) -> &'static str {
        match self {
            Kind::RustTarget => "Lo genera `cargo build`; guarda dependencias compiladas y cachés incrementales que crecen sin límite.",
            Kind::NodeModules => "Lo genera `npm install` / `pnpm install` / `yarn` a partir de package.json y el lockfile.",
            Kind::JsBuildCache => "Salida y caché del bundler (Next, Nuxt, Turbo, Parcel, Svelte); se rehace en el próximo build.",
            Kind::PythonCache => "Bytecode y cachés de herramientas de Python; se recrean solos.",
            Kind::GradleBuild => "Salida de Gradle / Android Studio; se rehace al compilar.",
            Kind::DotnetBuild => "Salida de `dotnet build` / Visual Studio; se rehace al compilar.",
            Kind::CacheDirTag => "La propia herramienta la marcó como caché (CACHEDIR.TAG).",
            Kind::PipCache => "Paquetes descargados por pip; se vuelven a bajar si hacen falta.",
            Kind::NpmCache => "Paquetes descargados por npm; se vuelven a bajar si hacen falta.",
            Kind::YarnCache => "Paquetes descargados por Yarn; se vuelven a bajar si hacen falta.",
            Kind::GradleCache => "Dependencias y distribuciones descargadas por Gradle.",
            Kind::MavenRepo => "Dependencias descargadas por Maven; se vuelven a bajar.",
            Kind::NugetPackages => "Paquetes descargados por NuGet; se restauran con `dotnet restore`.",
            Kind::CargoRegistry => "Código fuente de crates descargados; Cargo los vuelve a bajar.",
            Kind::TempFolder => "Temporales de programas; lo que esté en uso no se borra.",
            Kind::AndroidAvd => "Discos de los emuladores: borrarlos pierde apps y datos instalados en ellos.",
            Kind::UserCache => "Cachés de varios programas; casi siempre se recrean, pero conviene mirar qué hay.",
            Kind::AndroidSystemImages => "Una imagen por versión de Android (varios GB cada una); solo hacen falta las de los emuladores que usas.",
            Kind::AndroidSdkTemp => "Paquetes del SDK que se bajaron y no se terminaron de instalar.",
            Kind::EditorCache => "Informes de fallos, extensiones descargadas y cachés del editor; se recrean.",
            Kind::SpotifyCache => "Música guardada en caché mientras escuchas; se vuelve a bajar. Cierra Spotify antes.",
            Kind::RecycleBin => "Lo que ya borraste sigue ocupando espacio hasta vaciar la Papelera.",
            Kind::WindowsUpgrade => "Copia de la instalación anterior y archivos de una actualización; Windows ya no los necesita si todo funciona.",
            Kind::SyncedFolder => "Archivos sincronizados con la nube que ocupan espacio en esta unidad.",
        }
    }

    /// How it comes back, for the confirmation.
    pub fn regenerate(self) -> &'static str {
        match self {
            Kind::RustTarget => "cargo build",
            Kind::NodeModules => "npm install (o pnpm / yarn)",
            Kind::JsBuildCache => "el próximo build",
            Kind::PythonCache => "solo, al ejecutar",
            Kind::GradleBuild => "gradle build / compilar en Android Studio",
            Kind::DotnetBuild => "dotnet build",
            Kind::CacheDirTag => "la herramienta que la creó",
            Kind::PipCache | Kind::NpmCache | Kind::YarnCache | Kind::GradleCache | Kind::MavenRepo | Kind::NugetPackages | Kind::CargoRegistry => "se descarga de nuevo al instalar",
            Kind::TempFolder => "no hace falta",
            Kind::AndroidAvd => "crear el emulador de nuevo en Android Studio",
            Kind::UserCache => "depende del programa",
            Kind::AndroidSystemImages => "Android Studio › SDK Manager, al crear un emulador",
            Kind::AndroidSdkTemp => "no hace falta",
            Kind::EditorCache => "solo, al usar el editor",
            Kind::SpotifyCache => "solo, al escuchar",
            Kind::RecycleBin | Kind::WindowsUpgrade => "no vuelve",
            Kind::SyncedFolder => "la nube la conserva",
        }
    }
}

fn has(dir: &Path, name: &str) -> bool {
    dir.join(name).exists()
}

fn has_ext(dir: &Path, ext: &str) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)))
}

/// What the CACHEDIR.TAG spec (<https://bford.info/cachedir/>) puts at the start of the file.
const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// `dir/CACHEDIR.TAG` exists and starts with the spec's signature (an empty or stray file
/// named like that doesn't count).
fn has_cachedir_tag(dir: &Path) -> bool {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(dir.join("CACHEDIR.TAG")) else { return false };
    let mut head = Vec::with_capacity(CACHEDIR_SIGNATURE.len());
    f.take(CACHEDIR_SIGNATURE.len() as u64).read_to_end(&mut head).is_ok() && head == CACHEDIR_SIGNATURE
}

/// Lockfiles of npm, pnpm, Yarn and Bun: a project's own `node_modules` sits next to one; a
/// global install (`/usr/local/lib/node_modules/npm`, nvm's versions) doesn't.
const LOCKFILES: [&str; 6] = ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lockb", "bun.lock"];

/// Folders where version managers, global package installs, editors and the OS keep
/// installed tools. Nothing under them is a project's build output, even when it looks like
/// one (`~/.config/yarn/global` has a `package.json` and a `yarn.lock`), so the search never
/// walks into them and nothing inside is recognised.
const TOOL_DIRS: [&str; 25] = [
    ".nvm", ".volta", ".fnm", ".nodenv", ".asdf", ".npm-global", ".npm", ".pnpm-store", ".bun", ".deno", ".yarn", ".config", ".local", ".vscode", ".vscode-insiders",
    ".vscode-server", ".cursor", ".windsurf", ".cargo", ".rustup", "Library", "AppData", "Application Support", "Applications", "node_modules",
];

fn eq_name(a: &str, b: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// `path` lies inside a [`TOOL_DIRS`] folder (or is under a package's own `node_modules`).
fn inside_tool_dir(path: &Path) -> bool {
    path.parent().into_iter().flat_map(Path::components).any(|c| c.as_os_str().to_str().is_some_and(|n| TOOL_DIRS.iter().any(|t| eq_name(n, t))))
}

/// `dir` holds files tracked by git: a folder named `build`/`bin`/`obj` that is committed
/// (scripts, checked-in tools) is not build output. A git that can't answer counts as tracked.
fn git_tracked(dir: &Path) -> bool {
    let Some(root) = dir.ancestors().skip(1).find(|a| a.join(".git").exists()) else { return false };
    let Ok(rel) = dir.strip_prefix(root) else { return true };
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(root).args(["ls-files", "-z", "--"]).arg(rel).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => !out.stdout.is_empty(),
        _ => true,
    }
}

/// Folder recognised by its name and what sits next to it (inside a project tree). Reads the
/// disk (and may run `git ls-files`): call it off the UI thread.
pub fn classify_dir(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_str()?;
    let parent = path.parent()?;
    if inside_tool_dir(path) {
        return None;
    }
    if has_cachedir_tag(path) {
        return Some(if name == "target" { Kind::RustTarget } else { Kind::CacheDirTag });
    }
    match name {
        "target" if has(parent, "Cargo.toml") => Some(Kind::RustTarget),
        "node_modules" if has(parent, "package.json") && LOCKFILES.iter().any(|f| has(parent, f)) => Some(Kind::NodeModules),
        ".next" | ".nuxt" | ".turbo" | ".parcel-cache" | ".svelte-kit" | ".angular" if has(parent, "package.json") => Some(Kind::JsBuildCache),
        "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | ".tox" => Some(Kind::PythonCache),
        "build" | ".gradle" if ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"].iter().any(|f| has(parent, f)) => {
            (name == ".gradle" || !git_tracked(path)).then_some(Kind::GradleBuild)
        }
        "bin" | "obj" if (has_ext(parent, "csproj") || has_ext(parent, "fsproj") || has_ext(parent, "vbproj")) && !git_tracked(path) => Some(Kind::DotnetBuild),
        _ => None,
    }
}

/// Folders never walked into when looking for regenerable folders: version control, the OS's
/// own trees, other mounted volumes (macOS `/Volumes`), per-user app data (its caches are
/// found by location, [`Places::known_folders`]) and [`TOOL_DIRS`].
pub fn skip_walk(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn"
            | "$RECYCLE.BIN" | "$Recycle.Bin" | "System Volume Information" | "Windows" | "Windows.old" | "$WINDOWS.~BT" | "$Windows.~WS" | "$WinREAgent" | "Recovery" | "PerfLogs"
            | "Program Files" | "Program Files (x86)" | "ProgramData" | "AppData"
            | "Library" | "System" | "private" | "dev" | "proc" | "sys" | "Volumes"
    ) || TOOL_DIRS.iter().any(|t| eq_name(name, t))
}

/// [`skip_walk`] by name, plus the Unix system trees at the top of a drive (`/usr`, `/opt`,
/// `/bin`, …): they hold global installs (`/usr/local/lib/node_modules`), never projects.
pub fn skip_walk_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    if skip_walk(name) {
        return true;
    }
    let top = path.parent().is_some_and(|p| p.parent().is_none());
    top && cfg!(unix) && matches!(name, "usr" | "opt" | "bin" | "sbin" | "etc" | "var" | "nix" | "cores" | "lib" | "lib64" | "boot" | "snap" | "run" | "tmp" | "root")
}

/// Where the well-known folders live for this user.
pub struct Places {
    pub home: PathBuf,
    /// `%LOCALAPPDATA%` on Windows, `~/Library/Caches` on macOS, `~/.cache` elsewhere.
    pub local_data: PathBuf,
    /// `%APPDATA%` on Windows, `~/Library/Application Support` on macOS, `~/.config` elsewhere.
    pub app_data: PathBuf,
    pub temp: PathBuf,
    /// Drive roots (Recycle Bins, Windows upgrade leftovers). [`Places::current`] only knows the
    /// system drive; the app passes every mounted one.
    pub drives: Vec<PathBuf>,
}

impl Places {
    pub fn current() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let local_data = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData/Local"))
        } else if cfg!(target_os = "macos") {
            home.join("Library/Caches")
        } else {
            std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".cache"))
        };
        let app_data = if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData/Roaming"))
        } else if cfg!(target_os = "macos") {
            home.join("Library/Application Support")
        } else {
            home.join(".config")
        };
        let system = std::env::var_os("SystemDrive").map(|d| PathBuf::from(format!("{}\\", d.to_string_lossy()))).unwrap_or_else(|| PathBuf::from("/"));
        Places { home, local_data, app_data, temp: std::env::temp_dir(), drives: vec![system] }
    }

    /// Children of `dir` whose name starts with `prefix`.
    fn starting_with(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(prefix)).map(|e| e.path()).collect()
    }

    /// The Android SDK, wherever the OS puts it by default.
    fn android_sdk(&self) -> PathBuf {
        if cfg!(windows) {
            self.local_data.join("Android").join("Sdk")
        } else if cfg!(target_os = "macos") {
            self.home.join("Library").join("Android").join("sdk")
        } else {
            self.home.join("Android").join("Sdk")
        }
    }

    /// Known folders that exist. Candidates go from the most specific path to the broadest, and
    /// one overlapping a folder already taken is skipped, so no byte is counted twice.
    pub fn known_folders(&self) -> Vec<(PathBuf, Kind)> {
        let (h, l, a) = (&self.home, &self.local_data, &self.app_data);
        let sdk = self.android_sdk();
        let mut candidates = vec![
            (l.join("pip").join("cache"), Kind::PipCache),
            (l.join("pip"), Kind::PipCache),
            (h.join(".cache").join("pip"), Kind::PipCache),
            (l.join("npm-cache"), Kind::NpmCache),
            (h.join(".npm").join("_cacache"), Kind::NpmCache),
            (l.join("Yarn").join("Cache"), Kind::YarnCache),
            (l.join("Yarn"), Kind::YarnCache),
            (h.join(".gradle").join("caches"), Kind::GradleCache),
            (h.join(".gradle").join("wrapper").join("dists"), Kind::GradleCache),
            (h.join(".m2").join("repository"), Kind::MavenRepo),
            (h.join(".nuget").join("packages"), Kind::NugetPackages),
            (h.join(".cargo").join("registry"), Kind::CargoRegistry),
            (h.join(".android").join("avd"), Kind::AndroidAvd),
            (h.join(".cache"), Kind::UserCache),
            (sdk.join("system-images"), Kind::AndroidSystemImages),
            (sdk.join(".temp"), Kind::AndroidSdkTemp),
            (sdk.join(".downloadIntermediates"), Kind::AndroidSdkTemp),
            (l.join("Spotify").join("Data"), Kind::SpotifyCache),
            (l.join("com.spotify.client"), Kind::SpotifyCache),
            (h.join(".Trash"), Kind::RecycleBin),
        ];
        // macOS and Linux clean their temp folders themselves, and `$TMPDIR` holds live sockets
        // and locks of running programs that an app can't tell apart: offered on Windows only.
        if cfg!(windows) {
            candidates.push((self.temp.clone(), Kind::TempFolder));
        }
        // Store version of Spotify: Packages/SpotifyAB.SpotifyMusic_<id>/LocalCache.
        for pkg in Self::starting_with(&l.join("Packages"), "SpotifyAB.SpotifyMusic_") {
            candidates.push((pkg.join("LocalCache"), Kind::SpotifyCache));
        }
        // VS Code and its forks keep the same layout under the app data folder.
        for editor in ["Code", "Code - Insiders", "Cursor", "Windsurf", "VSCodium"] {
            for cache in ["Crashpad", "CachedExtensionVSIXs", "CachedData", "Cache", "Code Cache", "GPUCache", "logs"] {
                candidates.push((a.join(editor).join(cache), Kind::EditorCache));
            }
        }
        for prefix in ["Nextcloud", "OneDrive", "Dropbox", "Google Drive", "iCloudDrive"] {
            candidates.extend(Self::starting_with(h, prefix).into_iter().map(|p| (p, Kind::SyncedFolder)));
        }
        for drive in &self.drives {
            candidates.push((drive.join("$Recycle.Bin"), Kind::RecycleBin));
            for leftover in ["$WINDOWS.~BT", "$Windows.~WS", "Windows.old"] {
                candidates.push((drive.join(leftover), Kind::WindowsUpgrade));
            }
        }
        let mut taken: Vec<(PathBuf, Kind)> = Vec::new();
        for (p, kind) in candidates {
            if p.is_dir() && !taken.iter().any(|(t, _)| t.starts_with(&p) || p.starts_with(t)) {
                taken.push((p, kind));
            }
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    #[test]
    fn build_folders_need_their_project_marker() {
        let t = TestDir::new();
        t.file("rust/Cargo.toml", 1);
        t.dir("rust/target/debug");
        t.dir("plain/target");
        t.file("web/package.json", 1);
        t.file("web/pnpm-lock.yaml", 1);
        t.dir("web/node_modules/x");
        t.dir("web/.next");
        t.dir("loose/node_modules");
        assert_eq!(classify_dir(&t.path().join("rust/target")), Some(Kind::RustTarget));
        assert_eq!(classify_dir(&t.path().join("plain/target")), None);
        assert_eq!(classify_dir(&t.path().join("web/node_modules")), Some(Kind::NodeModules));
        assert_eq!(classify_dir(&t.path().join("web/.next")), Some(Kind::JsBuildCache));
        assert_eq!(classify_dir(&t.path().join("loose/node_modules")), None);
    }

    #[test]
    fn gradle_dotnet_python_and_cachedir_tag() {
        let t = TestDir::new();
        t.file("app/build.gradle.kts", 1);
        t.dir("app/build");
        t.file("cs/App.csproj", 1);
        t.dir("cs/obj");
        t.dir("py/__pycache__");
        let tag = b"Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag.\n";
        t.dir("tool-cache");
        std::fs::write(t.path().join("tool-cache/CACHEDIR.TAG"), tag).unwrap();
        t.dir("other/target");
        std::fs::write(t.path().join("other/target/CACHEDIR.TAG"), tag).unwrap();
        t.file("fake/CACHEDIR.TAG", 10);
        t.file("empty/CACHEDIR.TAG", 0);
        assert_eq!(classify_dir(&t.path().join("app/build")), Some(Kind::GradleBuild));
        assert_eq!(classify_dir(&t.path().join("cs/obj")), Some(Kind::DotnetBuild));
        assert_eq!(classify_dir(&t.path().join("py/__pycache__")), Some(Kind::PythonCache));
        assert_eq!(classify_dir(&t.path().join("tool-cache")), Some(Kind::CacheDirTag));
        // Cargo writes CACHEDIR.TAG into target even when it was moved away from Cargo.toml.
        assert_eq!(classify_dir(&t.path().join("other/target")), Some(Kind::RustTarget));
        assert_eq!(classify_dir(&t.path().join("fake")), None, "a CACHEDIR.TAG without the signature");
        assert_eq!(classify_dir(&t.path().join("empty")), None);
    }

    #[test]
    fn global_node_installs_are_not_projects() {
        let t = TestDir::new();
        // A package with its own dependencies, as npm installs itself globally.
        t.file("lib/node_modules/npm/package.json", 1);
        t.file("lib/node_modules/npm/package-lock.json", 1);
        t.dir("lib/node_modules/npm/node_modules/abbrev");
        // nvm / Yarn global keep a package.json and a lockfile.
        t.file(".nvm/versions/node/v20/lib/app/package.json", 1);
        t.file(".nvm/versions/node/v20/lib/app/yarn.lock", 1);
        t.dir(".nvm/versions/node/v20/lib/app/node_modules");
        t.file(".config/yarn/global/package.json", 1);
        t.file(".config/yarn/global/yarn.lock", 1);
        t.dir(".config/yarn/global/node_modules");
        // No lockfile: not offered either.
        t.file("nolock/package.json", 1);
        t.dir("nolock/node_modules");
        for p in ["lib/node_modules/npm/node_modules", ".nvm/versions/node/v20/lib/app/node_modules", ".config/yarn/global/node_modules", "nolock/node_modules"] {
            assert_eq!(classify_dir(&t.path().join(p)), None, "{p}");
        }
        assert!(skip_walk(".nvm") && skip_walk(".volta") && skip_walk(".vscode") && skip_walk(".cursor") && skip_walk(".npm-global") && skip_walk("Library"));
        if cfg!(unix) {
            assert!(skip_walk_dir(Path::new("/usr")) && skip_walk_dir(Path::new("/opt")));
            assert!(!skip_walk_dir(Path::new("/Users/ana/work/usr")));
        }
    }

    #[test]
    fn committed_build_folders_are_not_offered() {
        let git = |dir: &Path, args: &[&str]| std::process::Command::new("git").arg("-C").arg(dir).args(args).output().is_ok_and(|o| o.status.success());
        let t = TestDir::new();
        if !git(t.path(), &["init", "-q"]) {
            eprintln!("git not available; skipped");
            return;
        }
        t.file("cs/App.csproj", 1);
        t.file("cs/bin/tool.sh", 1);
        t.file("cs/obj/x.o", 1);
        t.file("app/build.gradle", 1);
        t.file("app/build/script.sh", 1);
        assert!(git(t.path(), &["add", "cs/bin/tool.sh", "app/build/script.sh"]));
        assert_eq!(classify_dir(&t.path().join("cs/bin")), None, "tracked bin is not build output");
        assert_eq!(classify_dir(&t.path().join("app/build")), None);
        assert_eq!(classify_dir(&t.path().join("cs/obj")), Some(Kind::DotnetBuild));
    }

    #[test]
    fn review_kinds_are_not_regenerable() {
        assert_eq!(Kind::AndroidAvd.safety(), Safety::Review);
        assert_eq!(Kind::UserCache.safety(), Safety::Review);
        assert_eq!(Kind::PipCache.safety(), Safety::Regenerable);
    }

    #[test]
    fn known_caches_keep_the_most_specific_existing_path() {
        let t = TestDir::new();
        let home = t.dir("home");
        let local = t.dir("local");
        t.dir("local/pip/cache/http");
        t.dir("home/.gradle/caches");
        t.dir("home/.cache/pip");
        let places = Places { home: home.clone(), local_data: local.clone(), app_data: t.dir("roaming"), temp: t.dir("tmp"), drives: vec![] };
        let found = places.known_folders();
        let paths: Vec<_> = found.iter().map(|(p, _)| p.clone()).collect();
        assert!(paths.contains(&local.join("pip").join("cache")));
        assert!(!paths.contains(&local.join("pip")), "pip parent dropped when pip/cache exists: {paths:?}");
        assert!(paths.contains(&home.join(".gradle").join("caches")));
        assert!(paths.contains(&home.join(".cache").join("pip")));
        assert!(!paths.iter().any(|p| p.ends_with("avd")), "missing folders are skipped");
    }

    #[test]
    fn machine_wide_folders_and_their_actions() {
        let t = TestDir::new();
        let home = t.dir("home");
        let local = t.dir("local");
        let roaming = t.dir("roaming");
        let drive = t.dir("drive");
        t.file("local/Packages/SpotifyAB.SpotifyMusic_abc/LocalCache/Spotify/Data/x", 10);
        t.file("roaming/Cursor/Crashpad/r.dmp", 10);
        t.file("home/Nextcloud2/doc.txt", 10);
        t.file("drive/$Recycle.Bin/S-1/x", 10);
        t.file("drive/$WINDOWS.~BT/x", 10);
        let sdk = if cfg!(windows) { local.join("Android/Sdk") } else if cfg!(target_os = "macos") { home.join("Library/Android/sdk") } else { home.join("Android/Sdk") };
        std::fs::create_dir_all(sdk.join("system-images/android-33")).unwrap();
        let places = Places { home: home.clone(), local_data: local.clone(), app_data: roaming.clone(), temp: t.dir("tmp"), drives: vec![drive.clone()] };
        let found = places.known_folders();
        let kind_of = |p: PathBuf| found.iter().find(|(f, _)| *f == p).map(|(_, k)| *k);
        assert_eq!(kind_of(local.join("Packages/SpotifyAB.SpotifyMusic_abc/LocalCache")), Some(Kind::SpotifyCache));
        assert_eq!(kind_of(roaming.join("Cursor").join("Crashpad")), Some(Kind::EditorCache));
        assert_eq!(kind_of(home.join("Nextcloud2")), Some(Kind::SyncedFolder));
        assert_eq!(kind_of(drive.join("$Recycle.Bin")), Some(Kind::RecycleBin));
        assert_eq!(kind_of(drive.join("$WINDOWS.~BT")), Some(Kind::WindowsUpgrade));
        assert_eq!(kind_of(sdk.join("system-images")), Some(Kind::AndroidSystemImages));
        assert_eq!(Kind::RecycleBin.action(), Action::EmptyRecycleBin);
        assert!(matches!(Kind::WindowsUpgrade.action(), Action::Manual(_)));
        assert!(matches!(Kind::SyncedFolder.action(), Action::Manual(_)));
        assert_eq!(Kind::AndroidSystemImages.action(), Action::Delete);
        assert_eq!(Kind::AndroidAvd.action(), Action::Trash);
    }
}
