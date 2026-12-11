//! Plugin "Orca": abre el workspace de Orca desde Fragua (pestaña Orca, ⌘⌥O, menús y
//! launcher) y muestra un tablero lateral con los worktrees de Orca. Lee el CLI de Orca
//! (`orca worktree list/ps --json`); clic en un worktree abre una terminal local ahí.
//!
//! El host consulta `plugins::enabled(ORCA)` y `plugins::setting(ORCA, …)` en cada punto de
//! integración, así que apagar el plugin lo retira de la barra lateral, menús, launcher y
//! palette, y deja de abrirse por defecto.

pub mod board;

pub const ABOUT: &str = r#"## Qué hace
Abre **Orca** desde Fragua y muestra sus worktrees en la barra lateral.

- Pestaña **Orca** que lanza/adjunta la app con `orca open` (atajo **⌘⌥O**, menú View, botón "+"
  de las pestañas, menú contextual del árbol y launcher con `orca`).
- Orca como pestaña por defecto al abrir un proyecto (configurable).
- Panel lateral **Orca worktrees**: repo, rama, issue de Linear, terminales vivas, unread y
  preview de cada worktree de Orca. Se actualiza solo mientras está visible; clic para abrir una
  terminal local en esa carpeta.

Usa el CLI incluido en Orca.app (`/Applications/Orca.app/Contents/Resources/bin/orca`) o el
comando `orca` de tu PATH. Si Orca está cerrado, el panel lo indica."#;

use super::{Manifest, builtin, spec, spec_off};

pub fn manifest() -> Manifest {
    builtin(
        super::ORCA,
        "Orca",
        "icons/orca.svg",
        "Workspace de Orca: pestaña Orca (⌘⌥O), Orca por defecto al abrir proyecto y tablero lateral de worktrees.",
        vec![
            spec_off("default_tab", "Abrir Orca por defecto", "Al abrir un proyecto, crea la pestaña Orca en vez de Claude."),
            spec("board", "Panel de worktrees", "Muestra la pestaña lateral «Orca worktrees»."),
        ],
    )
}
