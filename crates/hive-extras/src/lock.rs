//! One file with everything in it: a tar, made small with gzip and locked in pieces with
//! XChaCha20-Poly1305, so it never has to fit in memory. The key comes from a password (Argon2id).

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read};
#[cfg(any(feature = "backup", test))]
use std::io::{BufWriter, Write};
#[cfg(any(feature = "backup", test))]
use std::path::PathBuf;
use std::path::{Component, Path};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use flate2::read::GzDecoder;
#[cfg(any(feature = "backup", test))]
use flate2::{Compression, write::GzEncoder};

/// How every backup starts, with the version of this format.
const MARK: &[u8; 8] = b"HIVEBK\x01\n";
const PIECE: usize = 1 << 20;
const TAG: usize = 16;

fn cipher(password: &str, salt: &[u8]) -> io::Result<XChaCha20Poly1305> {
    let failed = |e: argon2::Error| io::Error::other(e.to_string());
    let params = Params::new(64 * 1024, 3, 1, None).map_err(failed)?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(failed)?;
    Ok(XChaCha20Poly1305::new(&key.into()))
}

/// Every piece has its own number, so none can be moved.
fn nonce(start: &[u8; 16], number: u64) -> XNonce {
    let mut all = [0u8; 24];
    all[..16].copy_from_slice(start);
    all[16..].copy_from_slice(&number.to_be_bytes());
    all.into()
}

/// Locks what is written to it.
#[cfg(any(feature = "backup", test))]
struct Lock<W: Write> {
    to: W,
    cipher: XChaCha20Poly1305,
    start: [u8; 16],
    number: u64,
    held: Vec<u8>,
}

#[cfg(any(feature = "backup", test))]
impl<W: Write> Lock<W> {
    fn new(mut to: W, password: &str) -> io::Result<Self> {
        let (mut salt, mut start) = ([0u8; 16], [0u8; 16]);
        for random in [&mut salt, &mut start] {
            getrandom::fill(random).map_err(|e| io::Error::other(e.to_string()))?;
        }
        to.write_all(MARK)?;
        to.write_all(&salt)?;
        to.write_all(&start)?;
        Ok(Self {
            to,
            cipher: cipher(password, &salt)?,
            start,
            number: 0,
            held: Vec::with_capacity(PIECE),
        })
    }

    /// The last piece says that it is the last, so an end that is missing is noticed.
    fn put(&mut self, last: bool) -> io::Result<()> {
        let piece = Payload {
            msg: &self.held,
            aad: &[u8::from(last)],
        };
        let locked = self.cipher.encrypt(&nonce(&self.start, self.number), piece);
        let locked = locked.map_err(|_| io::Error::other("it can't be locked"))?;
        self.number += 1;
        self.held.clear();
        self.to.write_all(&locked)
    }

    fn end(mut self) -> io::Result<W> {
        self.put(true)?;
        self.to.flush()?;
        Ok(self.to)
    }
}

#[cfg(any(feature = "backup", test))]
impl<W: Write> Write for Lock<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // A full piece waits: only when more comes it is known not to be the last.
        if self.held.len() == PIECE {
            self.put(false)?;
        }
        let taken = bytes.len().min(PIECE - self.held.len());
        self.held.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Opens what was locked.
struct Unlock<R: Read> {
    from: R,
    cipher: XChaCha20Poly1305,
    start: [u8; 16],
    number: u64,
    /// The piece after this one, to know which is the last.
    next: Vec<u8>,
    now: Vec<u8>,
    at: usize,
    done: bool,
}

fn not_a_backup() -> io::Error {
    io::Error::other("this is not a backup, or one of a newer version")
}

fn piece(from: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut piece = Vec::new();
    from.take((PIECE + TAG) as u64).read_to_end(&mut piece)?;
    Ok(piece)
}

impl<R: Read> Unlock<R> {
    fn new(mut from: R, password: &str) -> io::Result<Self> {
        let (mut mark, mut salt, mut start) = ([0u8; 8], [0u8; 16], [0u8; 16]);
        for part in [&mut mark[..], &mut salt, &mut start] {
            from.read_exact(part).map_err(|_| not_a_backup())?;
        }
        if &mark != MARK {
            return Err(not_a_backup());
        }
        Ok(Self {
            cipher: cipher(password, &salt)?,
            next: piece(&mut from)?,
            from,
            start,
            number: 0,
            now: Vec::new(),
            at: 0,
            done: false,
        })
    }
}

impl<R: Read> Read for Unlock<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at == self.now.len() {
            if self.done {
                return Ok(0);
            }
            let after = piece(&mut self.from)?;
            self.done = after.is_empty();
            let locked = Payload {
                msg: &self.next,
                aad: &[u8::from(self.done)],
            };
            let open = self
                .cipher
                .decrypt(&nonce(&self.start, self.number), locked);
            let wrong = "the password is wrong, or the file is damaged";
            self.now = open.map_err(|_| io::Error::other(wrong))?;
            self.number += 1;
            self.at = 0;
            self.next = after;
        }
        let given = out.len().min(self.now.len() - self.at);
        out[..given].copy_from_slice(&self.now[self.at..self.at + given]);
        self.at += given;
        Ok(given)
    }
}

/// A new file that only the user of the app can read.
fn private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn about(path: &Path) -> impl Fn(io::Error) -> io::Error {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// What goes into a backup.
#[cfg(any(feature = "backup", test))]
pub(crate) struct Contents {
    /// A file or folder, and what it is called in the backup.
    pub parts: Vec<(PathBuf, PathBuf)>,
    /// Left out, wherever they are.
    pub skip: Vec<PathBuf>,
}

#[cfg(any(feature = "backup", test))]
impl Contents {
    fn add<W: Write>(
        &self,
        tar: &mut tar::Builder<W>,
        from: &Path,
        name: &Path,
        named: bool,
    ) -> io::Result<usize> {
        let whole = match fs::canonicalize(from) {
            Ok(whole) => whole,
            // Something in a folder can be gone a moment later. What was asked for can't.
            Err(e) if e.kind() == io::ErrorKind::NotFound && !named => return Ok(0),
            Err(e) => return Err(about(from)(e)),
        };
        if self.skip.contains(&whole) {
            return Ok(0);
        }
        let kind = fs::symlink_metadata(if named { &whole } else { from });
        let kind = kind.map_err(about(from))?.file_type();
        if kind.is_dir() {
            let all = fs::read_dir(from).map_err(about(from))?;
            let mut all: Vec<_> = all.collect::<io::Result<_>>().map_err(about(from))?;
            all.sort_by_key(|entry| entry.file_name());
            let mut files = 0;
            for entry in all {
                files += self.add(tar, &entry.path(), &name.join(entry.file_name()), false)?;
            }
            return Ok(files);
        }
        if !kind.is_file() {
            return Ok(0);
        }
        let mut file = match File::open(from) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !named => return Ok(0),
            Err(e) => return Err(about(from)(e)),
        };
        let mut head = [0u8; 16];
        let is_database =
            file.read_exact(&mut head).is_ok() && &head == b"SQLite format 3\0" && !named;
        if is_database {
            return Err(io::Error::other(format!(
                "{} is a database: a copy of its file can be broken. Add it with \
                 `Backup::database`",
                from.display()
            )));
        }
        io::Seek::rewind(&mut file)?;
        tar.append_file(name, &mut file).map_err(about(from))?;
        Ok(1)
    }

    /// Write everything to a new file, and give the number of files in it.
    pub fn pack(&self, to: &Path, password: &str) -> io::Result<usize> {
        // Outside of what is cleaned up below: this may be the file of someone else.
        let new = private(to).map_err(about(to))?;
        let made = (|| {
            let lock = Lock::new(BufWriter::new(new), password)?;
            let mut tar = tar::Builder::new(GzEncoder::new(lock, Compression::default()));
            tar.follow_symlinks(false);
            let mut files = 0;
            for (from, name) in &self.parts {
                files += self.add(&mut tar, from, name, true)?;
            }
            let file = tar.into_inner()?.finish()?.end()?;
            file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
            Ok(files)
        })();
        if made.is_err() {
            let _ = fs::remove_file(to);
        }
        made
    }
}

type Opened = tar::Archive<GzDecoder<Unlock<BufReader<File>>>>;

fn open(file: &Path, password: &str) -> io::Result<Opened> {
    let from = BufReader::new(File::open(file).map_err(about(file))?);
    Ok(tar::Archive::new(GzDecoder::new(Unlock::new(
        from, password,
    )?)))
}

/// Read a whole backup without writing anything: does the password fit, and is nothing missing?
/// Gives the number of files in it.
pub fn check(file: &Path, password: &str) -> io::Result<usize> {
    let mut all = open(file, password)?;
    let mut files = 0;
    for entry in all.entries()? {
        io::copy(&mut entry?, &mut io::sink())?;
        files += 1;
    }
    // To the very end, also after the last file.
    io::copy(&mut all.into_inner(), &mut io::sink())?;
    Ok(files)
}

/// Put everything from a backup in a new or empty folder, and give the number of files.
///
/// The databases are in `databases/`, and the rest where it was.
pub fn unpack(file: &Path, to: &Path, password: &str) -> io::Result<usize> {
    if to.exists() && fs::read_dir(to)?.next().is_some() {
        let text = format!("{} is not empty: choose a new folder", to.display());
        return Err(io::Error::other(text));
    }
    let files = check(file, password)?;
    fs::create_dir_all(to)?;
    let mut all = open(file, password)?;
    for entry in all.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        let inside = name.components().all(|c| matches!(c, Component::Normal(_)));
        if !entry.header().entry_type().is_file() || !inside {
            let text = format!("a strange name in the backup: {}", name.display());
            return Err(io::Error::other(text));
        }
        let path = to.join(name);
        fs::create_dir_all(path.parent().unwrap_or(to))?;
        let mut new = private(&path).map_err(about(&path))?;
        io::copy(&mut entry, &mut new)?;
        new.sync_all()?;
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let home = std::env::temp_dir().join(format!("hive-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let (from, file, to) = (home.join("from"), home.join("copy"), home.join("to"));
        fs::create_dir_all(from.join("photos/old")).unwrap();
        fs::create_dir_all(from.join("backups")).unwrap();
        fs::write(from.join("backups/yesterday"), "big").unwrap();
        fs::write(from.join("empty"), "").unwrap();
        let mut big = vec![0u8; 3 * PIECE + 77];
        getrandom::fill(&mut big).unwrap();
        fs::write(from.join("photos/old/fern.jpg"), &big).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hostname", from.join("photos/link")).unwrap();

        let mut contents = Contents {
            parts: vec![(from.clone(), "data".into())],
            skip: vec![fs::canonicalize(from.join("backups")).unwrap()],
        };
        assert_eq!(contents.pack(&file, "a long password").unwrap(), 2);
        assert!(
            contents.pack(&file, "a long password").is_err(),
            "over another"
        );
        assert_eq!(unpack(&file, &to, "a long password").unwrap(), 2);
        assert!(fs::read(to.join("data/photos/old/fern.jpg")).unwrap() == big);
        assert!(to.join("data/empty").exists());
        assert!(!to.join("data/backups").exists() && !to.join("data/photos/link").exists());

        let why = |password: &str| check(&file, password).unwrap_err().to_string();
        assert!(why("another password").contains("password is wrong"));
        assert!(unpack(&file, &to, "a long password").is_err(), "not empty");

        // Damaged, and cut off exactly between two pieces.
        let good = fs::read(&file).unwrap();
        let mut bad = good.clone();
        bad[PIECE] ^= 1;
        fs::write(&file, &bad).unwrap();
        assert!(why("a long password").contains("damaged"));
        fs::write(&file, &good[..40 + PIECE + TAG]).unwrap();
        assert!(why("a long password").contains("damaged"));
        fs::write(&file, "something else").unwrap();
        assert!(why("a long password").contains("not a backup"));

        fs::remove_file(&file).unwrap();
        fs::write(from.join("app.db"), b"SQLite format 3\0and more").unwrap();
        let said = contents
            .pack(&file, "a long password")
            .unwrap_err()
            .to_string();
        assert!(said.contains("is a database") && !file.exists(), "{said}");
        contents.parts = vec![(home.join("gone"), "gone".into())];
        assert!(contents.pack(&file, "a long password").is_err());
        fs::remove_dir_all(&home).unwrap();
    }
}
