//! Secrets kept sealed (security audit R4): encrypted with the server's
//! secret key, a file kept apart from the data (`Server.SecretKeyFile`), so
//! that what the data folder, its backups and the configuration hold is no
//! secret without that file.
//!
//! A sealed text is `sealed:v1:` and the base64 of a random nonce, the
//! ChaCha20-Poly1305 ciphertext and its tag; a sealed file is the line
//! `SALTYDB SEALED v1` and the same base64 over the lines after it. A text
//! or file without the mark is taken as it is (clear), so a configuration
//! can be sealed a value at a time.
//!
//! The key file holds `saltydb-key-v1:` and the base64 of 32 random bytes
//! (portable: the same file on every node of a cluster), or on Windows
//! `saltydb-key-dpapi-v1:` and those bytes protected by the operating
//! system for this machine (Data Protection API): such a file opens on the
//! machine that made it only, so a copy of it, or a backup of it, is of no
//! use elsewhere.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use parking_lot::RwLock;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};

use crate::{Error, Result};

/// The mark of a sealed text.
pub const PREFIX: &str = "sealed:v1:";
/// The first line of a sealed file.
pub const FILE_HEADER: &str = "SALTYDB SEALED v1";
const KEY_PORTABLE: &str = "saltydb-key-v1:";
const KEY_PROTECTED: &str = "saltydb-key-dpapi-v1:";
/// Bound to every sealed text: one sealed for something else does not open.
const AAD: &[u8] = b"saltydb sealed v1";

static KEY: RwLock<Option<Arc<LessSafeKey>>> = RwLock::new(None);

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Makes `key` the server's secret key: what is sealed from now on is
/// sealed with it, and what is opened is opened with it.
pub fn install(key: [u8; 32]) {
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &key).expect("a key of 32 bytes"));
    *KEY.write() = Some(Arc::new(key));
}

/// Forgets the key (tests).
#[doc(hidden)]
pub fn uninstall() {
    *KEY.write() = None;
}

/// Whether the server has a secret key.
pub fn installed() -> bool {
    KEY.read().is_some()
}

fn key() -> Result<Arc<LessSafeKey>> {
    KEY.read().clone().ok_or_else(|| {
        Error::invalid(
            "a sealed secret needs the server's secret key (Server.SecretKeyFile or SALTYDB_SECRET_KEY_FILE)",
        )
    })
}

/// Whether `text` is sealed.
pub fn is_sealed(text: &str) -> bool {
    text.starts_with(PREFIX)
}

fn seal_bytes(plain: &[u8]) -> Result<Vec<u8>> {
    let key = key()?;
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(|_| Error::invalid("no random numbers from the system"))?;
    let mut out = plain.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(AAD), &mut out)
        .map_err(|_| Error::invalid("the secret could not be sealed"))?;
    let mut all = nonce.to_vec();
    all.extend(out);
    Ok(all)
}

fn open_bytes(sealed: &[u8]) -> Result<Vec<u8>> {
    let key = key()?;
    if sealed.len() < NONCE_LEN {
        return Err(Error::invalid("a sealed secret is cut short"));
    }
    let (nonce, rest) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| Error::invalid("a sealed secret is damaged"))?;
    let mut buf = rest.to_vec();
    let plain = key.open_in_place(nonce, Aad::from(AAD), &mut buf).map_err(|_| {
        Error::invalid(
            "a sealed secret does not open with the server's secret key (sealed with another key, or damaged)",
        )
    })?;
    Ok(plain.to_vec())
}

/// `plain` sealed with the server's key (an error without one).
pub fn seal(plain: &str) -> Result<String> {
    Ok(format!("{PREFIX}{}", b64().encode(seal_bytes(plain.as_bytes())?)))
}

/// `text` sealed where the server has a key and it is a clear, non-empty
/// text; otherwise as it is.
pub fn seal_if_possible(text: &str) -> String {
    if text.is_empty() || is_sealed(text) || !installed() {
        return text.to_string();
    }
    seal(text).unwrap_or_else(|_| text.to_string())
}

/// The clear text of `text`: opened when it is sealed, as it is otherwise.
pub fn open(text: &str) -> Result<String> {
    let Some(body) = text.strip_prefix(PREFIX) else { return Ok(text.to_string()) };
    let bytes = b64().decode(body.trim()).map_err(|_| Error::invalid("a sealed secret is not base64"))?;
    String::from_utf8(open_bytes(&bytes)?).map_err(|_| Error::invalid("a sealed secret is not text"))
}

/// The contents of a file sealed as a whole (see [`read_file`]).
pub fn seal_file_contents(plain: &[u8]) -> Result<String> {
    let body = b64().encode(seal_bytes(plain)?);
    let mut out = format!("{FILE_HEADER}\n");
    for line in body.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push('\n');
    }
    Ok(out)
}

/// A file's contents, opened when it is sealed as a whole (a TLS private
/// key, a file of a secret), as they are otherwise.
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(FILE_HEADER) {
        return Ok(bytes);
    }
    let body: String = lines.map(str::trim).collect();
    let sealed =
        b64().decode(body).map_err(|_| Error::invalid(format!("{}: the sealed file is damaged", path.display())))?;
    open_bytes(&sealed).map_err(|e| Error::invalid(format!("{}: {e}", path.display())))
}

/// A file's text, opened when the file, or its first line, is sealed.
pub fn read_text_file(path: &Path) -> Result<String> {
    let text =
        String::from_utf8(read_file(path)?).map_err(|_| Error::invalid(format!("{}: not text", path.display())))?;
    match text.lines().next() {
        Some(first) if is_sealed(first.trim()) => open(first.trim()),
        _ => Ok(text),
    }
}

/// Writes a new file only its owner reads (on Unix, mode 600; on Windows
/// the folder's permissions apply): a key, a sealed file.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// The key a key file holds.
pub fn read_key_file(path: &Path) -> Result<[u8; 32]> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::invalid(format!("the secret key file {}: {e}", path.display())))?;
    let text = text.trim();
    let said = |why: &str| Error::invalid(format!("the secret key file {}: {why}", path.display()));
    let raw = if let Some(body) = text.strip_prefix(KEY_PORTABLE) {
        b64().decode(body).map_err(|_| said("not base64"))?
    } else if let Some(body) = text.strip_prefix(KEY_PROTECTED) {
        let blob = b64().decode(body).map_err(|_| said("not base64"))?;
        unprotect(&blob).map_err(|e| said(&e))?
    } else {
        return Err(said("not a SalTyDB secret key (make one with saltydb --new-secret-key)"));
    };
    raw.try_into().map_err(|_| said("the key is not 32 bytes"))
}

/// A new key file's text: 32 random bytes, protected for this machine
/// (`protect`, Windows only) or portable.
pub fn new_key_text(protect: bool) -> Result<String> {
    let mut key = [0u8; 32];
    SystemRandom::new().fill(&mut key).map_err(|_| Error::invalid("no random numbers from the system"))?;
    key_text(&key, protect)
}

/// A key file's text for `key`.
pub fn key_text(key: &[u8; 32], protect: bool) -> Result<String> {
    Ok(match protect {
        true => format!("{KEY_PROTECTED}{}\n", b64().encode(protect_bytes(key).map_err(Error::invalid)?)),
        false => format!("{KEY_PORTABLE}{}\n", b64().encode(key)),
    })
}

#[cfg(windows)]
fn protect_bytes(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    dpapi(data, true)
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> std::result::Result<Vec<u8>, String> {
    dpapi(data, false)
}

/// The Data Protection API, for this machine (any account on it; the file's
/// permissions say which may read it).
#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> std::result::Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let flags = CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN;
    // SAFETY: the input points at `data` for the call; the output is the
    // system's allocation, copied out and freed below.
    let ok = unsafe {
        match protect {
            true => CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
                &mut output,
            ),
            false => CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
                &mut output,
            ),
        }
    };
    if ok == 0 {
        return Err(format!(
            "the system could not {} it ({}): a protected key opens on the machine that made it only",
            if protect { "protect" } else { "open" },
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: on success the system wrote `cbData` bytes at `pbData`.
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: allocated by the call above, freed once.
    unsafe { LocalFree(output.pbData as _) };
    Ok(out)
}

#[cfg(not(windows))]
fn protect_bytes(_: &[u8]) -> std::result::Result<Vec<u8>, String> {
    Err("a key protected by the system is made on Windows only: on Linux keep the key file to the server's account (mode 600), or give it as a systemd credential".into())
}

#[cfg(not(windows))]
fn unprotect(_: &[u8]) -> std::result::Result<Vec<u8>, String> {
    Err("the key was protected by Windows for the machine that made it".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test for the key: it is the process's.
    #[test]
    fn sealed_texts_and_files_open_with_their_key_only() {
        uninstall();
        assert_eq!(seal_if_possible("pw"), "pw");
        assert!(seal("pw").is_err());
        assert_eq!(open("clear").unwrap(), "clear");
        install([7; 32]);
        let s = seal("hunter2-long").unwrap();
        assert!(is_sealed(&s) && !s.contains("hunter2"));
        assert_eq!(open(&s).unwrap(), "hunter2-long");
        assert_ne!(seal("hunter2-long").unwrap(), s, "a nonce of its own each time");
        assert_eq!(seal_if_possible(&s), s);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("k.pem");
        std::fs::write(&f, seal_file_contents(b"-----BEGIN PRIVATE KEY-----\nabc\n").unwrap()).unwrap();
        assert_eq!(read_file(&f).unwrap(), b"-----BEGIN PRIVATE KEY-----\nabc\n");
        let pw = dir.path().join("pw.txt");
        std::fs::write(&pw, format!("{s}\n")).unwrap();
        assert_eq!(read_text_file(&pw).unwrap(), "hunter2-long");
        // Another key: nothing opens.
        install([8; 32]);
        assert!(open(&s).is_err());
        assert!(read_file(&dir.path().join("k.pem")).is_err());
        // A key file, portable and (on Windows) protected for the machine.
        let kf = dir.path().join("secret.key");
        std::fs::write(&kf, key_text(&[9; 32], false).unwrap()).unwrap();
        assert_eq!(read_key_file(&kf).unwrap(), [9; 32]);
        if cfg!(windows) {
            std::fs::write(&kf, key_text(&[9; 32], true).unwrap()).unwrap();
            assert!(!std::fs::read_to_string(&kf).unwrap().contains(&b64().encode([9u8; 32])));
            assert_eq!(read_key_file(&kf).unwrap(), [9; 32]);
        }
        std::fs::write(&kf, "not a key").unwrap();
        assert!(read_key_file(&kf).is_err());
        uninstall();
    }
}
