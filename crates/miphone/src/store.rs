//! Persistent data of the softphone under `%APPDATA%\miphone` (roaming profile), or under
//! `%APPDATA%\miphone.<profile>` when the program was started with a profile name. Where there
//! is no `%APPDATA%` the folder lies in `$XDG_DATA_HOME`, which is `~/.local/share` unless set.
//!
//! Everything written is encrypted for the logged-in user, so the files are useless to other
//! users and on other machines that do not have the user's profile. On Windows that is done
//! by its data protection API (DPAPI), elsewhere with a key the desktop's keyring holds; see
//! `protect`.
//!
//! * `settings.dat` - the settings, one encrypted JSON document.
//! * `window.dat` - where the main window was and how large, one encrypted JSON document.
//! * `contacts.dat` - the corporate directory as last loaded from the server, one encrypted
//!   JSON document.
//! * `pictures.dat` - the pictures of the contacts that were shown so far, one encrypted JSON
//!   document.
//! * `carddav.dat` - the external address books as last loaded, a list of the same form.
//! * `history.db` - the call history, an SQLite database in which each row holds one
//!   encrypted call record. Only the number of calls and the order they were made in are
//!   visible without decryption. The contacts the user created are kept in the same
//!   database in the same way.

use crate::{tr, trf};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::micollab::Contact;
use crate::provision::ConfigAccess;

mod protect;
use protect::Protection;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server: String,
    pub user: String,
    /// Stored only if the user chose to stay logged in.
    pub password: Option<String>,
    pub stay_logged_in: bool,
    /// The access to the profile of an account set up by link; stored like the password.
    pub deployment: Option<ConfigAccess>,
    /// Extension chosen for an account that has several.
    pub number: Option<String>,
    /// The user's own choice between the border gateway (teleworker) and the PBX; `None`
    /// follows the profile.
    pub teleworker: Option<bool>,
    /// `light`, `dark` or `system`.
    pub theme: String,
    /// Chosen sound devices by name; `None` is the system default.
    pub audio_input: Option<String>,
    pub audio_output: Option<String>,
    /// Contact list as "Last, First" sorted by last name instead of "First Last" sorted by
    /// first name.
    pub last_name_first: bool,
    /// Output devices the ringtone plays on, by name; none is the system default.
    pub ring_outputs: Vec<String>,
    /// The ringtone: `builtin:<index>` or the path of a sound file; empty is the first
    /// built-in tone.
    pub ringtone: String,
    /// Volume of the ringtone in percent; `None` is the program's default.
    pub ring_volume: Option<u8>,
    /// Noise suppression for the microphone; `None` is the program's default (on).
    pub noise_suppression: Option<bool>,
    /// The loudness of the other side is evened out; `None` is the program's default (off).
    pub compressor: Option<bool>,
    /// Corner of the main screen for the popup of a call, e.g. `bottom-right`, or
    /// `off`; `None` is the program's default (bottom right).
    pub call_popup: Option<String>,
    /// The buttons and lights of USB headsets are used; `None` is the program's default (off).
    pub headset: Option<bool>,
    /// Calls are shown on a presence light through the program driving it; `None` is the
    /// program's default (off).
    pub busylight: Option<bool>,
    /// Statuses are shown by signs, for those who cannot tell the colours apart.
    pub status_signs: bool,
    /// The program looks for updates by itself; `None` is the program's default (on).
    pub update_check: Option<bool>,
    /// The version of an update the user does not want to be asked about again.
    pub skipped_update: Option<String>,
    /// Address books from other servers, whose contacts the search finds.
    pub address_books: Vec<AddressBook>,
    /// Audio codecs by name, in the order they are offered; `None` is the program's default.
    pub codecs: Option<Vec<String>>,
    /// The login at a contact center for the agent status; without a server there is none.
    pub cx: CxLogin,
    /// What the phone page shows below the dial pad, e.g. `history`; empty is nothing.
    pub widget_below_pad: String,
}

/// Where the agent status is kept (a Mitel MiContact Center, "CX") and the login there, which
/// need not be the MiCollab one. The password is kept like those of the address books.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CxLogin {
    pub server: String,
    pub user: String,
    pub password: String,
}

impl CxLogin {
    /// Whether there is enough to sign in.
    pub fn complete(&self) -> bool {
        !self.server.trim().is_empty() && !self.user.trim().is_empty() && !self.password.is_empty()
    }
}

/// Where the main window was the last time, and how large.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlace {
    /// Upper left corner in pixels, across all screens; `None` where the system does not tell.
    pub position: Option<(i32, i32)>,
    /// Size of the content, without the factor by which the system enlarges everything.
    pub width: u32,
    pub height: u32,
    /// The window filled the screen; position and size are those it goes back to.
    pub maximized: bool,
}

/// An address book on another server that the user added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddressBook {
    /// Made up when the book is added or changed; what was loaded is filed under it.
    pub id: String,
    /// How the book is read. So far only `carddav`.
    pub kind: String,
    /// What the user calls it.
    pub name: String,
    pub url: String,
    /// User name and password, both empty for a server that asks for none.
    pub user: String,
    pub password: String,
}

impl AddressBook {
    pub const CARDDAV: &'static str = "carddav";

    /// An id no other book has.
    pub fn new_id() -> String {
        misip::random_hex(16)
    }

    /// User name and password, if the server is to get any.
    pub fn login(&self) -> Option<(&str, &str)> {
        (!self.user.is_empty()).then_some((self.user.as_str(), self.password.as_str()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRecord {
    pub peer: String,
    pub incoming: bool,
    pub answered: bool,
    /// Handed over to this number while it still rang there.
    #[serde(default)]
    pub forwarded: bool,
    /// Start of the call, seconds since the Unix epoch.
    pub started: i64,
    pub duration_secs: Option<u64>,
}

/// The directory as last loaded, with the server's marker for asking what changed since.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DirectoryCache {
    /// Server and user the directory was loaded for; a cache of another account is not used.
    pub owner: String,
    pub timestamp: serde_json::Value,
    pub contacts: Vec<Contact>,
    /// False for a directory stored by a version that did not know of pictures. Asking for
    /// the changes would not bring them, so such a directory has to be loaded again.
    pub with_pictures: bool,
}

/// The pictures of contacts as loaded from the server.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureCache {
    /// Server and user the pictures were loaded for, as in [`DirectoryCache`].
    pub owner: String,
    pub pictures: Vec<StoredPicture>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredPicture {
    /// The id of the contact.
    pub contact: String,
    /// The link the contact had when the picture was loaded, see [`Contact::picture`].
    pub link: String,
    /// The picture file.
    #[serde(with = "as_base64")]
    pub data: Vec<u8>,
}

/// Bytes as text, which takes far less room in JSON than a list of numbers.
mod as_base64 {
    use base64::{prelude::BASE64_STANDARD, Engine};
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(data: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64_STANDARD.encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        BASE64_STANDARD.decode(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

pub struct Store {
    dir: PathBuf,
    db: Connection,
    protection: Protection,
}

impl Store {
    /// Opens the store in the user's folder for application data, creating it if needed.
    /// A profile has a store of its own beside the one used without a profile.
    pub fn open(profile: Option<&str>) -> Result<Store> {
        let folder = folder_name(profile)?;
        Store::open_in(&data_dir()?.join(folder))
    }

    pub fn open_in(dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(dir).with_context(|| trf!("Ordner {} kann nicht angelegt werden", "The folder {} cannot be created", dir.display()))?;
        // Where the system does not keep the users' folders apart by itself, this one is closed
        // to the others.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let protection = Protection::open(dir)?;
        let db = Connection::open(dir.join("history.db")).context(tr!("Verlaufsdatenbank kann nicht geöffnet werden", "The history database cannot be opened"))?;
        db.execute("CREATE TABLE IF NOT EXISTS calls (id INTEGER PRIMARY KEY AUTOINCREMENT, record BLOB NOT NULL)", [])?;
        db.execute("CREATE TABLE IF NOT EXISTS own_contacts (id INTEGER PRIMARY KEY AUTOINCREMENT, record BLOB NOT NULL)", [])?;
        Ok(Store { dir: dir.to_path_buf(), db, protection })
    }

    /// Deletes the whole store folder with everything in it. The store is consumed, because
    /// the open database would keep its file locked.
    pub fn reset(self) -> Result<()> {
        let Store { dir, db, protection } = self;
        drop(db);
        std::fs::remove_dir_all(&dir).with_context(|| trf!("Ordner {} kann nicht gelöscht werden", "The folder {} cannot be deleted", dir.display()))?;
        protection.forget(&dir);
        Ok(())
    }

    /// The key everything is encrypted with lies in a file in the store folder, because the
    /// system has no keyring to hold it. What is stored is then only as safe as that file.
    pub fn key_in_file(&self) -> bool {
        self.protection.key_in_file()
    }

    /// What the keyring said when it was asked for the key and did not hand it over or take
    /// it, to tell a missing keyring from one that does not work.
    pub fn keyring_problem(&self) -> Option<&str> {
        self.protection.keyring_problem()
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.dat")
    }

    /// The saved settings; defaults if there are none or they cannot be decrypted
    /// (e.g. the file was copied from another user).
    pub fn load_settings(&self) -> Settings {
        std::fs::read(self.settings_path())
            .ok()
            .and_then(|blob| self.protection.unprotect(&blob).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(settings)?)?;
        // Write to a temporary file first so a crash cannot leave half a file behind.
        let tmp = self.dir.join("settings.tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, self.settings_path()).context(tr!("Einstellungen können nicht gespeichert werden", "The settings cannot be saved"))?;
        Ok(())
    }

    /// Where the main window was; `None` if that is not known.
    pub fn load_window(&self) -> Option<WindowPlace> {
        let blob = std::fs::read(self.dir.join("window.dat")).ok()?;
        serde_json::from_slice(&self.protection.unprotect(&blob).ok()?).ok()
    }

    pub fn save_window(&self, place: &WindowPlace) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(place)?)?;
        let tmp = self.dir.join("window.tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, self.dir.join("window.dat"))?;
        Ok(())
    }

    /// The cached directory; empty if there is none or it cannot be decrypted.
    pub fn load_directory(&self) -> DirectoryCache {
        std::fs::read(self.dir.join("contacts.dat"))
            .ok()
            .and_then(|blob| self.protection.unprotect(&blob).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    pub fn save_directory(&self, directory: &DirectoryCache) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(directory)?)?;
        let tmp = self.dir.join("contacts.tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, self.dir.join("contacts.dat")).context(tr!("Verzeichnis kann nicht gespeichert werden", "The directory cannot be saved"))?;
        Ok(())
    }

    /// The stored pictures; empty if there are none or they cannot be decrypted.
    pub fn load_pictures(&self) -> PictureCache {
        std::fs::read(self.dir.join("pictures.dat"))
            .ok()
            .and_then(|blob| self.protection.unprotect(&blob).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    pub fn save_pictures(&self, pictures: &PictureCache) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(pictures)?)?;
        let tmp = self.dir.join("pictures.tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, self.dir.join("pictures.dat")).context(tr!("Kontaktfotos können nicht gespeichert werden", "The contacts' pictures cannot be saved"))?;
        Ok(())
    }

    /// The external address books as last loaded; the `owner` of each is the id of its
    /// [`AddressBook`].
    pub fn load_address_books(&self) -> Vec<DirectoryCache> {
        std::fs::read(self.dir.join("carddav.dat"))
            .ok()
            .and_then(|blob| self.protection.unprotect(&blob).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    pub fn save_address_books(&self, books: &[DirectoryCache]) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(books)?)?;
        let tmp = self.dir.join("carddav.tmp");
        std::fs::write(&tmp, blob)?;
        std::fs::rename(&tmp, self.dir.join("carddav.dat")).context(tr!("Adressbücher können nicht gespeichert werden", "The address books cannot be saved"))?;
        Ok(())
    }

    pub fn add_call(&self, record: &CallRecord) -> Result<()> {
        let blob = self.protection.protect(&serde_json::to_vec(record)?)?;
        self.db.execute("INSERT INTO calls (record) VALUES (?1)", [blob])?;
        Ok(())
    }

    /// The most recent calls, oldest first. Rows that cannot be decrypted are skipped.
    pub fn recent_calls(&self, limit: usize) -> Result<Vec<CallRecord>> {
        let mut stmt = self.db.prepare("SELECT record FROM calls ORDER BY id DESC LIMIT ?1")?;
        let blobs = stmt.query_map([limit as i64], |row| row.get::<_, Vec<u8>>(0))?;
        let mut calls: Vec<CallRecord> = blobs
            .filter_map(|blob| blob.ok())
            .filter_map(|blob| self.protection.unprotect(&blob).ok())
            .filter_map(|json| serde_json::from_slice(&json).ok())
            .collect();
        calls.reverse();
        Ok(calls)
    }

    pub fn clear_calls(&self) -> Result<()> {
        self.db.execute("DELETE FROM calls", [])?;
        // Make sure the deleted rows are really gone from the file.
        self.db.execute("VACUUM", [])?;
        Ok(())
    }

    /// Saves a contact the user created. A contact without id is new and gets one; with
    /// an id it replaces the saved contact of that id.
    pub fn save_own_contact(&self, contact: &mut Contact) -> Result<()> {
        // The id is the row's key and not part of the stored record.
        let blob = self.protection.protect(&serde_json::to_vec(&Contact { id: String::new(), ..contact.clone() })?)?;
        match own_contact_row(&contact.id) {
            Some(row) => {
                if self.db.execute("UPDATE own_contacts SET record = ?1 WHERE id = ?2", (blob, row))? == 0 {
                    return Err(anyhow!(tr!("Der Kontakt ist nicht mehr gespeichert", "The contact is not stored any more")));
                }
            }
            None => {
                self.db.execute("INSERT INTO own_contacts (record) VALUES (?1)", [blob])?;
                contact.id = format!("{OWN_CONTACT_PREFIX}{}", self.db.last_insert_rowid());
            }
        }
        Ok(())
    }

    pub fn delete_own_contact(&self, id: &str) -> Result<()> {
        if let Some(row) = own_contact_row(id) {
            self.db.execute("DELETE FROM own_contacts WHERE id = ?1", [row])?;
        }
        Ok(())
    }

    /// The contacts the user created. Rows that cannot be decrypted are skipped.
    pub fn own_contacts(&self) -> Result<Vec<Contact>> {
        let mut stmt = self.db.prepare("SELECT id, record FROM own_contacts ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)))?;
        Ok(rows
            .filter_map(|row| row.ok())
            .filter_map(|(id, blob)| {
                let contact: Contact = serde_json::from_slice(&self.protection.unprotect(&blob).ok()?).ok()?;
                Some(Contact { id: format!("{OWN_CONTACT_PREFIX}{id}"), ..contact })
            })
            .collect())
    }
}

/// Name of the store's folder: `miphone`, or `miphone.<profile>` for a profile. The profile
/// becomes part of a folder name, so only letters, digits, `-` and `_` are accepted.
pub fn folder_name(profile: Option<&str>) -> Result<String> {
    match profile {
        None => Ok("miphone".to_string()),
        Some(name) if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') => Ok(format!("miphone.{name}")),
        Some(name) => Err(anyhow!(trf!("Ungültiger Profilname \"{name}\": erlaubt sind Buchstaben, Ziffern, - und _", "Invalid profile name \"{name}\": letters, digits, - and _ are allowed"))),
    }
}

/// Ids of the user's own contacts start with this, so they cannot collide with ids of the
/// corporate directory.
/// The user's roaming application data folder.
#[cfg(windows)]
fn data_dir() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA").ok_or_else(|| anyhow!(tr!("Umgebungsvariable APPDATA fehlt", "The environment variable APPDATA is missing")))?;
    Ok(PathBuf::from(appdata))
}

/// The user's folder for the data of programs, as the desktops agree on it.
#[cfg(not(windows))]
fn data_dir() -> Result<PathBuf> {
    xdg_data_dir(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
        .ok_or_else(|| anyhow!(tr!("Umgebungsvariable HOME fehlt", "The environment variable HOME is missing")))
}

/// `$XDG_DATA_HOME`, which counts only as a full path, and `~/.local/share` without it.
#[cfg(any(not(windows), test))]
fn xdg_data_dir(xdg_data_home: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let full = |folder: Option<std::ffi::OsString>| folder.map(PathBuf::from).filter(|folder| folder.has_root());
    full(xdg_data_home).or_else(|| Some(full(home)?.join(".local").join("share")))
}

const OWN_CONTACT_PREFIX: &str = "own-";

/// The database row of an own contact's id; `None` for a contact not saved yet.
fn own_contact_row(id: &str) -> Option<i64> {
    id.strip_prefix(OWN_CONTACT_PREFIX)?.parse().ok()
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn the_data_folder_follows_the_desktop_convention() {
        let dir = |xdg: Option<&str>, home: Option<&str>| xdg_data_dir(xdg.map(Into::into), home.map(Into::into));
        assert_eq!(dir(Some("/data"), Some("/home/u")), Some(PathBuf::from("/data")));
        assert_eq!(dir(None, Some("/home/u")), Some(Path::new("/home/u").join(".local").join("share")));
        // A path that is not a full one is to be ignored.
        assert_eq!(dir(Some("data"), Some("/home/u")), Some(Path::new("/home/u").join(".local").join("share")));
        assert_eq!(dir(Some(""), None), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn protection_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let protection = Protection::open(dir.path()).unwrap();
        let secret = b"geheimes Kennwort \xc3\xa4";
        let blob = protection.protect(secret).unwrap();
        assert!(!contains(&blob, b"geheim"));
        assert_eq!(protection.unprotect(&blob).unwrap(), secret);
        assert_eq!(protection.unprotect(&protection.protect(b"").unwrap()).unwrap(), b"");
        let mut damaged = blob.clone();
        let last = damaged.len() - 1;
        damaged[last] ^= 0xff;
        assert!(protection.unprotect(&damaged).is_err());
        assert!(protection.unprotect(b"not a blob").is_err());
    }

    #[test]
    fn profiles_have_their_own_folder() {
        assert_eq!(folder_name(None).unwrap(), "miphone");
        assert_eq!(folder_name(Some("Büro_2-test")).unwrap(), "miphone.Büro_2-test");
        // Nothing that could leave the folder or is not a valid folder name.
        for bad in ["", "..", "a/b", "a\\b", "a.b", "a b", "c:", "x*"] {
            assert!(folder_name(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn settings_are_stored_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        assert_eq!(store.load_settings(), Settings::default());
        let settings = Settings {
            server: "mc.example.org".into(),
            user: "alice@example.org".into(),
            password: Some("Tr0ub4dor&3".into()),
            stay_logged_in: true,
            deployment: serde_json::from_str(r#"{"host":"cfg.example.org","token":"c0nf1gt0ken"}"#).unwrap(),
            number: Some("8*1002".into()),
            teleworker: Some(false),
            theme: "dark".into(),
            audio_input: Some("Headset Mikrofon".into()),
            audio_output: None,
            last_name_first: true,
            ring_outputs: vec!["Headset Lautsprecher".into(), "Monitor".into()],
            ringtone: "builtin:1".into(),
            ring_volume: Some(40),
            noise_suppression: Some(false),
            compressor: Some(true),
            call_popup: Some("top-left".into()),
            headset: Some(true),
            busylight: Some(true),
            status_signs: true,
            update_check: Some(false),
            skipped_update: Some("1.2.3".into()),
            address_books: vec![AddressBook { id: "b1".into(), kind: AddressBook::CARDDAV.into(), name: "Kunden".into(), url: "https://dav.example.org/".into(), user: "bob".into(), password: "Hunter2!".into() }],
            codecs: Some(vec!["opus".into(), "PCMA".into()]),
            cx: CxLogin { server: "cx.example.org".into(), user: "carol".into(), password: "Sw0rdf1sh".into() },
            widget_below_pad: "history".into(),
        };
        store.save_settings(&settings).unwrap();
        let raw = std::fs::read(dir.path().join("settings.dat")).unwrap();
        for plain in ["mc.example.org", "alice", "Tr0ub4dor", "Headset", "password", "dav.example.org", "Hunter2", "cx.example.org", "carol", "Sw0rdf1sh", "c0nf1gt0ken"] {
            assert!(!contains(&raw, plain.as_bytes()), "{plain} is readable in settings.dat");
        }
        // A second instance reads the same values back.
        assert_eq!(Store::open_in(dir.path()).unwrap().load_settings(), settings);
        assert!(!dir.path().join("settings.tmp").exists());
    }

    #[test]
    fn window_place_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        assert_eq!(store.load_window(), None);
        for position in [Some((-1200, 40)), None] {
            let place = WindowPlace { position, width: 440, height: 726, maximized: true };
            store.save_window(&place).unwrap();
            assert_eq!(store.load_window(), Some(place));
        }
        std::fs::write(dir.path().join("window.dat"), "{}").unwrap();
        assert_eq!(store.load_window(), None);
    }

    #[test]
    fn unreadable_settings_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        std::fs::write(dir.path().join("settings.dat"), b"{\"server\":\"plain\"}").unwrap();
        assert_eq!(store.load_settings(), Settings::default());
        // Settings from an older version without newer fields still load.
        std::fs::write(dir.path().join("settings.dat"), store.protection.protect(br#"{"server":"s","user":"u"}"#).unwrap()).unwrap();
        let s = store.load_settings();
        assert_eq!((s.server.as_str(), s.user.as_str(), s.password, s.stay_logged_in), ("s", "u", None, false));
    }

    #[test]
    fn reset_removes_the_folder() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("miphone");
        let store = Store::open_in(&dir).unwrap();
        store.save_settings(&Settings { server: "s".into(), ..Settings::default() }).unwrap();
        store.add_call(&CallRecord { peer: "1".into(), incoming: true, answered: false, forwarded: false, started: 1, duration_secs: None }).unwrap();
        std::fs::write(dir.join("something-else.txt"), "x").unwrap();
        store.reset().unwrap();
        assert!(!dir.exists(), "the folder itself is gone");
        assert!(parent.path().exists(), "nothing outside it is touched");
        // A new store starts empty.
        let again = Store::open_in(&dir).unwrap();
        assert_eq!(again.load_settings(), Settings::default());
        assert!(again.recent_calls(10).unwrap().is_empty());
    }

    #[test]
    fn directory_cache_is_stored_encrypted() {
        use crate::micollab::Phone;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        assert_eq!(store.load_directory(), DirectoryCache::default());
        let cache = DirectoryCache {
            owner: "mc.example.org|alice".into(),
            timestamp: serde_json::json!("2026-11-26T10:00:00.000Z"),
            contacts: vec![Contact {
                id: "c-1".into(),
                first_name: "Erika".into(),
                last_name: "Muster".into(),
                phones: vec![Phone { number: "1001".into(), label: "Work".into() }],
                ..Contact::default()
            }],
            with_pictures: true,
        };
        store.save_directory(&cache).unwrap();
        let raw = std::fs::read(dir.path().join("contacts.dat")).unwrap();
        assert!(!contains(&raw, b"Erika") && !contains(&raw, b"1001") && !contains(&raw, b"contacts"));
        assert_eq!(store.load_directory(), cache);
    }

    #[test]
    fn pictures_are_stored_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        assert_eq!(store.load_pictures(), PictureCache::default());
        let picture = StoredPicture { contact: "c-1".into(), link: "https://mc.example.org/c-1?1".into(), data: vec![0, 255, 216, 7] };
        let cache = PictureCache { owner: "mc.example.org|alice".into(), pictures: vec![picture] };
        store.save_pictures(&cache).unwrap();
        assert!(!contains(&std::fs::read(dir.path().join("pictures.dat")).unwrap(), b"c-1"));
        assert_eq!(store.load_pictures(), cache);
    }

    #[test]
    fn directory_of_an_older_version_has_no_pictures() {
        let old: DirectoryCache = serde_json::from_str(r#"{"owner":"a","timestamp":"t","contacts":[{"id":"c-1","first_name":"Erika"}]}"#).unwrap();
        assert!(!old.with_pictures && old.contacts[0].picture.is_none() && old.contacts[0].first_name == "Erika");
    }

    #[test]
    fn own_contacts_are_stored_encrypted_in_sqlite() {
        use crate::micollab::Phone;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        assert!(store.own_contacts().unwrap().is_empty());
        let person = |first: &str, number: &str| Contact {
            first_name: first.into(),
            last_name: "Muster".into(),
            phones: vec![Phone { number: number.into(), label: "Mobil".into() }],
            ..Contact::default()
        };
        let (mut erika, mut max) = (person("Erika", "0170 1234567"), person("Max", "0171 7654321"));
        store.save_own_contact(&mut erika).unwrap();
        store.save_own_contact(&mut max).unwrap();
        assert!(erika.id.starts_with("own-") && erika.id != max.id);

        // Changing a saved contact keeps its id and adds no row.
        erika.company = "Beispiel GmbH".into();
        store.save_own_contact(&mut erika).unwrap();
        drop(store);

        let raw = std::fs::read(dir.path().join("history.db")).unwrap();
        assert!(!contains(&raw, b"Erika") && !contains(&raw, b"0170") && !contains(&raw, b"Beispiel"));

        let store = Store::open_in(dir.path()).unwrap();
        assert_eq!(store.own_contacts().unwrap(), vec![erika.clone(), max.clone()]);
        store.delete_own_contact(&erika.id).unwrap();
        assert_eq!(store.own_contacts().unwrap(), vec![max]);
        assert!(store.save_own_contact(&mut erika).is_err(), "a deleted contact is not silently recreated");
        // Ids that are not ours are left alone.
        store.delete_own_contact("c-1").unwrap();
        assert_eq!(store.own_contacts().unwrap().len(), 1);
    }

    #[test]
    fn history_is_stored_encrypted_in_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        // One from before there was a note about calls handed over.
        assert!(serde_json::from_str(r#"{"peer":"1","incoming":false,"answered":false,"started":1,"duration_secs":null}"#).is_ok_and(|old: CallRecord| !old.forwarded));
        let call = |peer: &str, started| CallRecord { peer: peer.into(), incoming: true, answered: true, forwarded: false, started, duration_secs: Some(42) };
        for i in 0..5 {
            store.add_call(&call(&format!("Erika Muster (100{i})"), 1_800_000_000 + i)).unwrap();
        }
        drop(store);

        let raw = std::fs::read(dir.path().join("history.db")).unwrap();
        assert!(raw.starts_with(b"SQLite format 3"));
        assert!(!contains(&raw, b"Erika") && !contains(&raw, b"1001") && !contains(&raw, b"peer"));

        let store = Store::open_in(dir.path()).unwrap();
        let all = store.recent_calls(100).unwrap();
        assert_eq!(all.len(), 5);
        assert_eq!(all[0], call("Erika Muster (1000)", 1_800_000_000));
        // A limit keeps the newest entries, still oldest first.
        let last_two = store.recent_calls(2).unwrap();
        assert_eq!(last_two.iter().map(|c| c.started).collect::<Vec<_>>(), vec![1_800_000_003, 1_800_000_004]);

        // A row that cannot be decrypted is skipped instead of breaking the list.
        store.db.execute("INSERT INTO calls (record) VALUES (?1)", [b"garbage".to_vec()]).unwrap();
        assert_eq!(store.recent_calls(100).unwrap().len(), 5);

        store.clear_calls().unwrap();
        assert!(store.recent_calls(100).unwrap().is_empty());
    }
}
