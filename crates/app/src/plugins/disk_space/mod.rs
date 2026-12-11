//! Plugin "Espacio en disco": what fills the disk and what can go, with Claude's opinion on
//! folders no rule knows. The scanning, rules and deletion guard live in `crates/disk_space`;
//! this folder is the page (`page.rs`) and the `claude -p` call (`ai.rs`).

pub mod ai;
pub mod page;

pub const ABOUT: &str = r#"## Qué hace
Encuentra lo que llena el disco y te ayuda a liberar espacio sin perder nada importante.

- **Se puede borrar**: carpetas que vuelven solas — compilaciones (`target`, `build`, `bin/obj`, `.next`), `node_modules` y cachés de pip, npm, Yarn, Gradle, Maven, NuGet, Cargo y, en Windows, temporales. Se borran de verdad (no ocupan la Papelera) y se recrean con el próximo build o install.
- **También**: imágenes de emuladores Android, cachés de VS Code / Cursor y de Spotify, y la Papelera de cada unidad (botón «Vaciar Papelera»).
- **Revisar**: cosas que pueden tener datos tuyos (emuladores de Android, `.cache`). Van a la Papelera. Los restos de actualizaciones de Windows y las carpetas sincronizadas (Nextcloud, OneDrive…) no se borran desde aquí: te dice cómo liberarlas.
- **Explorar**: lo que más ocupa dentro de cualquier unidad o carpeta.
- **Preguntar a Claude**: para una carpeta que no conoces, Claude dice qué es, si conviene borrarla y cómo vuelve. Solo recibe nombres, tamaños y fechas; nunca el contenido de los archivos.

Ve todo el equipo: cada unidad con su espacio libre y usado; toca una para ver qué carpetas ocupan más. La búsqueda recorre todas las unidades (sin entrar en Windows, Archivos de programa ni carpetas del sistema). Nunca borra la raíz de una unidad, tu carpeta de usuario, Documentos, Descargas, Escritorio ni carpetas del sistema. Nada se borra sin que lo confirmes."#;

use super::{Manifest, builtin};

pub fn manifest() -> Manifest {
    builtin(super::DISK_SPACE, "Espacio en disco", "icons/database.svg", "Encuentra compilaciones, dependencias y cachés que puedes borrar; Claude explica lo que no conoces.", vec![])
}
