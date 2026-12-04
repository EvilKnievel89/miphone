//! Encrypts what the store writes, so that it is of use to the logged-in user only.
//!
//! On Windows this is the data protection API (DPAPI) of the system, which ties the data to
//! the Windows account.
//!
//! Elsewhere the data is encrypted with a key of its own for each store folder (AES-256-GCM).
//! The key is kept by the desktop's keyring (the "Secret Service", as KWallet and GNOME
//! Keyring offer it), which the user's login unlocks. Where there is no keyring, the key lies
//! in the file `key` in the store folder instead, readable by the user only: the data is then
//! no better protected than that file. `Protection::key_in_file` tells, for a front end to
//! say so.

use std::path::Path;

use anyhow::Result;

#[cfg(windows)]
pub use dpapi::Protection;
#[cfg(not(windows))]
pub use own_key::Protection;

#[cfg(windows)]
mod dpapi {
    use super::*;
    use anyhow::bail;

    pub struct Protection;

    impl Protection {
        pub fn open(_dir: &Path) -> Result<Protection> {
            Ok(Protection)
        }

        pub fn key_in_file(&self) -> bool {
            false
        }

        pub fn keyring_problem(&self) -> Option<&str> {
            None
        }

        /// Nothing is kept outside the folder.
        pub fn forget(&self, _dir: &Path) {}

        pub fn protect(&self, data: &[u8]) -> Result<Vec<u8>> {
            crypt(data, true)
        }

        pub fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>> {
            crypt(data, false)
        }
    }

    fn crypt(data: &[u8], protect: bool) -> Result<Vec<u8>> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};

        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: `input` points to `data`, which outlives the call and is only read. On
        // success the system allocates `output.pbData` with `cbData` valid bytes; we copy
        // them and release the buffer with `LocalFree` as the API requires.
        unsafe {
            let ok = if protect {
                CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            };
            if ok == 0 || output.pbData.is_null() {
                bail!(crate::trf!("{} mit DPAPI fehlgeschlagen", "{} with DPAPI failed", if protect { crate::tr!("Verschlüsseln", "Encrypting") } else { crate::tr!("Entschlüsseln", "Decrypting") }));
            }
            let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData as _);
            Ok(result)
        }
    }
}

#[cfg(not(windows))]
mod own_key {
    use super::*;
    use aes_gcm::aead::{Aead, Generate, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use anyhow::{anyhow, bail, Context};

    const KEY_LEN: usize = 32;
    const NONCE_LEN: usize = 12;
    /// What GCM adds to the data to tell that it was not changed.
    const TAG_LEN: usize = 16;
    /// The first byte of everything encrypted, should the way of encrypting ever change.
    const FORMAT: u8 = 1;
    const KEY_FILE: &str = "key";

    pub struct Protection {
        cipher: Aes256Gcm,
        in_file: bool,
        /// Why the keyring does not hold the key, if it was asked and that failed.
        keyring_problem: Option<String>,
    }

    impl Protection {
        /// Gets the key of the store in `dir`, making one if the store is new.
        pub fn open(dir: &Path) -> Result<Protection> {
            #[cfg(not(test))]
            let keyring = secret_service::Desktop;
            // Tests leave the user's keyring alone.
            #[cfg(test)]
            let keyring = tests::NoKeyring;
            Protection::open_with(dir, &keyring)
        }

        fn open_with(dir: &Path, keyring: &dyn Keyring) -> Result<Protection> {
            let Key { key, in_file, keyring_problem } = key(dir, keyring)?;
            let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("the key has the wrong length"))?;
            Ok(Protection { cipher, in_file, keyring_problem })
        }

        /// The key lies in a file in the store folder, because there is no keyring.
        pub fn key_in_file(&self) -> bool {
            self.in_file
        }

        /// What the keyring said when it was asked to hand over or keep the key and did not.
        pub fn keyring_problem(&self) -> Option<&str> {
            self.keyring_problem.as_deref()
        }

        /// Takes the key of the store in `dir` out of the keyring, when the store is deleted.
        pub fn forget(&self, dir: &Path) {
            #[cfg(not(test))]
            if !self.in_file {
                let _ = secret_service::Desktop.delete(&name(dir));
            }
            #[cfg(test)]
            let _ = dir;
        }

        pub fn protect(&self, data: &[u8]) -> Result<Vec<u8>> {
            let nonce = Nonce::generate();
            let encrypted = self.cipher.encrypt(&nonce, data).map_err(|_| anyhow!(crate::tr!("Verschlüsseln fehlgeschlagen", "Encrypting failed")))?;
            let mut blob = Vec::with_capacity(1 + NONCE_LEN + encrypted.len());
            blob.push(FORMAT);
            blob.extend_from_slice(&nonce);
            blob.extend_from_slice(&encrypted);
            Ok(blob)
        }

        pub fn unprotect(&self, blob: &[u8]) -> Result<Vec<u8>> {
            let failed = || anyhow!(crate::tr!("Entschlüsseln fehlgeschlagen", "Decrypting failed"));
            if blob.len() < 1 + NONCE_LEN + TAG_LEN || blob[0] != FORMAT {
                return Err(failed());
            }
            let nonce = Nonce::try_from(&blob[1..1 + NONCE_LEN]).map_err(|_| failed())?;
            self.cipher.decrypt(&nonce, &blob[1 + NONCE_LEN..]).map_err(|_| failed())
        }
    }

    /// Where the keys are kept safe for the user.
    trait Keyring {
        /// The key filed under `name`; an error if there is no keyring to ask.
        fn lookup(&self, name: &str) -> Result<Option<Vec<u8>>>;
        fn store(&self, name: &str, key: &[u8]) -> Result<()>;
    }

    /// What the key of the store in `dir` is filed under in the keyring: the name of the
    /// folder, which names the profile.
    fn name(dir: &Path) -> String {
        dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// The key of a store and where it is kept.
    struct Key {
        key: Vec<u8>,
        in_file: bool,
        keyring_problem: Option<String>,
    }

    /// The key of the store in `dir`.
    fn key(dir: &Path, keyring: &dyn Keyring) -> Result<Key> {
        let name = name(dir);
        let asked = keyring.lookup(&name);
        if let Ok(Some(key)) = &asked {
            if key.len() == KEY_LEN {
                return Ok(Key { key: key.clone(), in_file: false, keyring_problem: None });
            }
        }
        let reachable = asked.is_ok();
        let mut keyring_problem = asked.err().map(|e| format!("{e:#}"));
        let file = dir.join(KEY_FILE);
        if let Ok(key) = std::fs::read(&file) {
            if key.len() == KEY_LEN {
                return Ok(Key { key, in_file: true, keyring_problem });
            }
        }
        if !reachable && dir.join("settings.dat").exists() {
            // The key of what is stored here is in the keyring. A new one would put the data
            // out of reach for good as soon as something is saved.
            bail!(crate::trf!(
                "Der Schlüsselbund mit dem Schlüssel der gespeicherten Daten ist nicht erreichbar ({})",
                "The keyring with the key of the saved data cannot be reached ({})",
                keyring_problem.unwrap_or_default()
            ));
        }
        let key: [u8; KEY_LEN] = aes_gcm::Key::<Aes256Gcm>::generate().into();
        if reachable {
            match keyring.store(&name, &key) {
                Ok(()) => return Ok(Key { key: key.to_vec(), in_file: false, keyring_problem: None }),
                Err(e) => keyring_problem = Some(format!("{e:#}")),
            }
        }
        write_key_file(&file, &key).with_context(|| crate::trf!("Die Schlüsseldatei {} kann nicht geschrieben werden", "The key file {} cannot be written", file.display()))?;
        Ok(Key { key: key.to_vec(), in_file: true, keyring_problem })
    }

    /// Writes the file so that it is the user's alone from the start.
    fn write_key_file(file: &Path, key: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(file)?.write_all(key)
    }

    /// The keyring of the desktop, reached over D-Bus.
    #[cfg(not(test))]
    mod secret_service {
        use super::*;
        use ::secret_service::blocking::SecretService;
        use ::secret_service::EncryptionType;
        use std::collections::HashMap;

        pub struct Desktop;

        const APPLICATION: &str = "miphone";

        /// Runs on a thread of its own: the library waits in a way that must not happen on a
        /// thread that is already busy with a runtime.
        fn on_a_thread<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
            std::thread::spawn(work).join().map_err(|_| anyhow!("the keyring gave no answer"))?
        }

        /// The error of the library, with the step it happened at.
        fn at(step: &'static str) -> impl Fn(::secret_service::Error) -> anyhow::Error {
            move |e| anyhow!("{step}: {e}")
        }

        fn connect() -> Result<SecretService<'static>> {
            SecretService::connect(EncryptionType::Dh).map_err(at("connecting to the keyring (org.freedesktop.secrets)"))
        }

        impl Desktop {
            pub fn delete(&self, name: &str) -> Result<()> {
                let name = name.to_string();
                on_a_thread(move || {
                    let service = connect()?;
                    let found = service.search_items(HashMap::from([("application", APPLICATION), ("store", name.as_str())])).map_err(at("searching the keyring"))?;
                    for item in found.unlocked.iter().chain(&found.locked) {
                        item.delete().map_err(at("deleting the key"))?;
                    }
                    Ok(())
                })
            }
        }

        impl Keyring for Desktop {
            fn lookup(&self, name: &str) -> Result<Option<Vec<u8>>> {
                let name = name.to_string();
                on_a_thread(move || {
                    let service = connect()?;
                    let found = service.search_items(HashMap::from([("application", APPLICATION), ("store", name.as_str())])).map_err(at("searching the keyring"))?;
                    let Some(item) = found.unlocked.first().or(found.locked.first()) else { return Ok(None) };
                    // Asks the user for the password of the keyring, if it is locked.
                    item.ensure_unlocked().map_err(at("unlocking the key"))?;
                    Ok(Some(item.get_secret().map_err(at("reading the key"))?))
                })
            }

            fn store(&self, name: &str, key: &[u8]) -> Result<()> {
                let (name, key) = (name.to_string(), key.to_vec());
                on_a_thread(move || {
                    let service = connect()?;
                    let collection = service.get_default_collection().or_else(|_| service.get_any_collection()).map_err(at("opening the default keyring"))?;
                    collection.ensure_unlocked().map_err(at("unlocking the keyring"))?;
                    let label = format!("miphone ({name})");
                    let attributes = HashMap::from([("application", APPLICATION), ("store", name.as_str())]);
                    collection.create_item(&label, attributes, &key, true, "application/octet-stream").map_err(at("saving the key in the keyring"))?;
                    Ok(())
                })
            }
        }
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;
        use std::cell::RefCell;

        /// A system without a keyring.
        pub struct NoKeyring;

        impl Keyring for NoKeyring {
            fn lookup(&self, _name: &str) -> Result<Option<Vec<u8>>> {
                bail!("no keyring")
            }

            fn store(&self, _name: &str, _key: &[u8]) -> Result<()> {
                bail!("no keyring")
            }
        }

        /// A keyring that keeps what it is given, under the name it is given.
        #[derive(Default)]
        struct Kept(RefCell<Vec<(String, Vec<u8>)>>);

        impl Keyring for Kept {
            fn lookup(&self, name: &str) -> Result<Option<Vec<u8>>> {
                Ok(self.0.borrow().iter().find(|(kept, _)| kept == name).map(|(_, key)| key.clone()))
            }

            fn store(&self, name: &str, key: &[u8]) -> Result<()> {
                self.0.borrow_mut().push((name.to_string(), key.to_vec()));
                Ok(())
            }
        }

        #[test]
        fn the_key_goes_to_the_keyring_and_is_found_there_again() {
            let parent = tempfile::tempdir().unwrap();
            let (dir, other) = (parent.path().join("miphone"), parent.path().join("miphone.zwei"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::create_dir_all(&other).unwrap();
            let keyring = Kept::default();

            let first = Protection::open_with(&dir, &keyring).unwrap();
            assert!(!first.key_in_file() && !dir.join(KEY_FILE).exists());
            let blob = first.protect(b"geheim").unwrap();
            assert_eq!(Protection::open_with(&dir, &keyring).unwrap().unprotect(&blob).unwrap(), b"geheim");
            // Each profile has a key of its own.
            assert!(Protection::open_with(&other, &keyring).unwrap().unprotect(&blob).is_err());
            assert_eq!(keyring.0.borrow().iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["miphone", "miphone.zwei"]);
        }

        #[test]
        fn without_a_keyring_the_key_lies_in_a_file() {
            let dir = tempfile::tempdir().unwrap();
            let first = Protection::open_with(dir.path(), &NoKeyring).unwrap();
            assert!(first.key_in_file());
            assert_eq!(first.keyring_problem(), Some("no keyring"));
            assert_eq!(std::fs::read(dir.path().join(KEY_FILE)).unwrap().len(), KEY_LEN);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(dir.path().join(KEY_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
            }
            let blob = first.protect(b"geheim").unwrap();
            assert_eq!(Protection::open_with(dir.path(), &NoKeyring).unwrap().unprotect(&blob).unwrap(), b"geheim");
            // The file stays what counts when a keyring turns up later.
            let later = Protection::open_with(dir.path(), &Kept::default()).unwrap();
            assert!(later.key_in_file() && later.keyring_problem().is_none());
            assert_eq!(later.unprotect(&blob).unwrap(), b"geheim");
        }

        #[test]
        fn a_keyring_out_of_reach_does_not_cost_the_saved_data() {
            let dir = tempfile::tempdir().unwrap();
            let keyring = Kept::default();
            Protection::open_with(dir.path(), &keyring).unwrap();
            std::fs::write(dir.path().join("settings.dat"), b"saved with the key in the keyring").unwrap();
            assert!(Protection::open_with(dir.path(), &NoKeyring).is_err());
            assert!(!dir.path().join(KEY_FILE).exists());
            assert!(Protection::open_with(dir.path(), &keyring).is_ok());
        }

        #[test]
        fn what_was_changed_is_not_decrypted() {
            let dir = tempfile::tempdir().unwrap();
            let protection = Protection::open_with(dir.path(), &NoKeyring).unwrap();
            let blob = protection.protect(b"geheimes Kennwort").unwrap();
            assert_ne!(blob, protection.protect(b"geheimes Kennwort").unwrap(), "never the same twice");
            for at in [0, 1, NONCE_LEN + 1, blob.len() - 1] {
                let mut damaged = blob.clone();
                damaged[at] ^= 0xff;
                assert!(protection.unprotect(&damaged).is_err(), "byte {at}");
            }
            assert!(protection.unprotect(&blob[..blob.len() - 1]).is_err());
            assert!(protection.unprotect(b"").is_err());
        }
    }
}
