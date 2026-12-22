//! Import from Brave: its cookies (so the sessions carry over) and its history (address-bar
//! suggestions), from the profile Brave used last. Cookies are decrypted with the "Brave Safe
//! Storage" key of the Keychain (macOS asks once to allow it), like the passwords import.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::history::Visit;
use crate::plugins::passwords::import::{Browser, safe_storage_key};

/// A cookie as Brave keeps it (times in Unix seconds).
#[derive(Clone, Debug)]
pub struct Cookie {
    /// `.example.com` for the domain and its subdomains, `example.com` for that host only.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Chromium's: -1 unspecified, 0 none, 1 lax, 2 strict.
    pub same_site: i64,
    pub expires: f64,
}

pub struct Imported {
    pub profile: String,
    pub cookies: Vec<Cookie>,
    pub visits: Vec<Visit>,
    /// Cookies that couldn't be decrypted.
    pub failed: usize,
}

/// The error when macOS keeps Fragua out of Brave's folder (privacy protection).
pub const NO_ACCESS: &str = "macOS no deja que Fragua lea los datos de Brave. Dale a Fragua “Acceso total al disco” en Ajustes del Sistema › Privacidad y seguridad (actívalo, reabre Fragua) y vuelve a importar.";

/// Opens the Full Disk Access pane of System Settings.
pub fn open_privacy_settings() {
    crate::sys::detach(crate::sys::command("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"));
}

/// Seconds between 1601-01-01 (Chromium's epoch) and 1970-01-01.
const EPOCH_DIFF: f64 = 11_644_473_600.;

fn chrome_secs(us: i64) -> f64 {
    us as f64 / 1e6 - EPOCH_DIFF
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.)
}

/// The profile folder Brave used last (`Local State`), else `Default`.
fn profile_dir() -> Result<(String, PathBuf)> {
    let base = Browser::Brave.dir();
    let last = std::fs::read(base.join("Local State"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.pointer("/profile/last_used").and_then(|s| s.as_str()).map(str::to_string));
    for name in last.into_iter().chain(["Default".to_string()]) {
        let dir = base.join(&name);
        if dir.join("Cookies").is_file() || dir.join("History").is_file() {
            return Ok((name, dir));
        }
    }
    bail!("No encontré un perfil de Brave en este Mac")
}

/// Brave keeps its databases open: work on a copy (with its write-ahead log, if any).
fn with_copy<R>(db: &Path, f: impl FnOnce(&rusqlite::Connection) -> Result<R>) -> Result<R> {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("fragua-brave-{}-{ts}.db", std::process::id()));
    if let Err(e) = std::fs::copy(db, &tmp) {
        if e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(1) {
            bail!("{NO_ACCESS}");
        }
        bail!("No se pudo leer {}: {e}", db.display());
    }
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let tmp_wal = PathBuf::from(format!("{}-wal", tmp.display()));
    if wal.is_file() {
        let _ = std::fs::copy(&wal, &tmp_wal);
    }
    let result = rusqlite::Connection::open(&tmp).map_err(anyhow::Error::from).and_then(|c| f(&c));
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&tmp_wal);
    let _ = std::fs::remove_file(PathBuf::from(format!("{}-shm", tmp.display())));
    result
}

fn decrypt(key: &[u8; 16], blob: &[u8], hashed: bool) -> Option<String> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    let data = blob.strip_prefix(b"v10").or_else(|| blob.strip_prefix(b"v11"))?;
    let mut buf = data.to_vec();
    let iv = [b' '; 16];
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), &iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?;
    // Databases from version 24 on put a SHA-256 of the domain before the value.
    let plain = if hashed { plain.get(32..)? } else { plain };
    String::from_utf8(plain.to_vec()).ok()
}

fn read_cookies(db: &Path, key: &[u8; 16]) -> Result<(Vec<Cookie>, usize)> {
    with_copy(db, |c| {
        let version: i64 = c.query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0)).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let hashed = version >= 24;
        let mut stmt = c.prepare("SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, samesite, has_expires FROM cookies")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)? != 0,
                r.get::<_, i64>(7)? != 0,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)? != 0,
            ))
        })?;
        let t = now();
        let (mut out, mut failed) = (Vec::new(), 0);
        for (domain, name, value, enc, path, expires, secure, http_only, same_site, has_expires) in rows.flatten() {
            let expires = if has_expires { chrome_secs(expires) } else { t + 30. * 86400. };
            if expires <= t {
                continue;
            }
            let value = if enc.is_empty() {
                value
            } else {
                match decrypt(key, &enc, hashed) {
                    Some(v) => v,
                    None => {
                        failed += 1;
                        continue;
                    }
                }
            };
            out.push(Cookie { domain, name, value, path, secure, http_only, same_site, expires });
        }
        Ok((out, failed))
    })
}

fn read_history(db: &Path) -> Result<Vec<Visit>> {
    with_copy(db, |c| {
        let mut stmt = c.prepare("SELECT url, title, visit_count, last_visit_time FROM urls WHERE hidden = 0 ORDER BY last_visit_time DESC LIMIT 5000")?;
        let rows = stmt.query_map([], |r| {
            Ok(Visit { url: r.get(0)?, title: r.get::<_, Option<String>>(1)?.unwrap_or_default(), visits: r.get::<_, i64>(2)?.clamp(0, u32::MAX as i64) as u32, last: chrome_secs(r.get(3)?) as i64 })
        })?;
        Ok(rows.flatten().collect())
    })
}

/// Reads Brave's cookies and history. Blocking (Keychain prompt, file reads): run it off the
/// main thread.
pub fn read() -> Result<Imported> {
    let (profile, dir) = profile_dir()?;
    let visits = if dir.join("History").is_file() { read_history(&dir.join("History")).unwrap_or_default() } else { Vec::new() };
    let (cookies, failed) = if dir.join("Cookies").is_file() {
        let key = safe_storage_key(Browser::Brave)?;
        read_cookies(&dir.join("Cookies"), &key)?
    } else {
        (Vec::new(), 0)
    };
    Ok(Imported { profile, cookies, visits, failed })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_encrypted_cookies() {
        use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
        let key = [7u8; 16];
        let enc = |plain: &[u8]| {
            let mut buf = plain.to_vec();
            buf.resize(plain.len() + 16, 0);
            let ct = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into()).encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len()).unwrap().to_vec();
            [b"v10".as_slice(), &ct].concat()
        };
        let db = std::env::temp_dir().join(format!("fragua-cookie-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE meta(key TEXT, value TEXT); INSERT INTO meta VALUES('version','24');
             CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, has_expires INTEGER);",
        )
        .unwrap();
        let future = ((now() + EPOCH_DIFF + 3600.) * 1e6) as i64;
        let mut hashed = vec![0xAB; 32];
        hashed.extend_from_slice(b"secret-sid");
        c.execute("INSERT INTO cookies VALUES('.google.com','SID','',?1,'/',?2,1,1,1,1)", rusqlite::params![enc(&hashed), future]).unwrap();
        c.execute("INSERT INTO cookies VALUES('example.com','old','x',X'','/',1,0,0,-1,1)", []).unwrap();
        c.execute("INSERT INTO cookies VALUES('example.com','sess','plain',X'','/',0,0,0,-1,0)", []).unwrap();
        drop(c);
        let (cookies, failed) = read_cookies(&db, &key).unwrap();
        let _ = std::fs::remove_file(&db);
        assert_eq!(failed, 0);
        assert_eq!(cookies.len(), 2, "the expired one is skipped");
        let sid = cookies.iter().find(|c| c.name == "SID").unwrap();
        assert_eq!((sid.value.as_str(), sid.domain.as_str(), sid.secure, sid.http_only, sid.same_site), ("secret-sid", ".google.com", true, true, 1));
        let sess = cookies.iter().find(|c| c.name == "sess").unwrap();
        assert_eq!(sess.value, "plain");
        assert!(sess.expires > now());
    }

    #[test]
    fn chrome_epoch() {
        // 2024-01-01T00:00:00Z
        assert_eq!(chrome_secs(13_348_540_800_000_000) as i64, 1_704_067_200);
    }
}
