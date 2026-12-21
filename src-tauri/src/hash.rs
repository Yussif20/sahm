//! Checking a finished file against the hash its website publishes
//! ("SHA-256: 3f2a…"). The algorithm follows from the hash's length, so the
//! user only pastes what the site shows.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::Digest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl Algo {
    pub fn name(self) -> &'static str {
        match self {
            Algo::Md5 => "MD5",
            Algo::Sha1 => "SHA-1",
            Algo::Sha256 => "SHA-256",
            Algo::Sha512 => "SHA-512",
        }
    }

    fn from_len(len: usize) -> Option<Self> {
        Some(match len {
            32 => Algo::Md5,
            40 => Algo::Sha1,
            64 => Algo::Sha256,
            128 => Algo::Sha512,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HashResult {
    pub algo: &'static str,
    pub hash: String,
    /// `None` when there was nothing to compare with.
    pub matched: Option<bool>,
    pub expected: Option<String>,
}

/// The hash inside what the user pasted or copied: the first run of hex
/// digits with a hash's length. Accepts "SHA256: ABCD…", "abcd… *file.iso",
/// hashes split by spaces are not guessed at.
pub fn find_hash(text: &str) -> Option<String> {
    if text.len() > 4096 {
        return None;
    }
    text.split(|c: char| !c.is_ascii_hexdigit())
        .find(|run| Algo::from_len(run.len()).is_some())
        .map(|run| run.to_ascii_lowercase())
}

/// Hashes the file, calling `progress(done, total)` a few times a second.
pub fn hash_file(
    path: &Path,
    expected: Option<&str>,
    mut progress: impl FnMut(u64, u64),
) -> Result<HashResult, String> {
    let expected = match expected.map(str::trim).filter(|e| !e.is_empty()) {
        Some(text) => Some(find_hash(text).ok_or_else(|| {
            tr!("دي مش بصمة: البصمة حروف وأرقام إنجليزي (0-9 و a-f) وطولها 32 أو 40 أو 64 أو 128", "That's not a hash: a hash is 0-9 and a-f, 32, 40, 64 or 128 characters long").to_string()
        })?),
        None => None,
    };
    let algo = expected.as_deref().map_or(Algo::Sha256, |e| Algo::from_len(e.len()).unwrap());
    let file = File::open(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => tr!("الملف مش موجود في مكانه، يمكن اتنقل أو اتمسح", "The file isn't where it was, maybe it was moved or deleted").to_string(),
        _ => tr!("مقدرتش أفتح الملف: {e}", "Couldn't open the file: {e}"),
    })?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut report = |done: u64| progress(done, total);
    let hash = match algo {
        Algo::Md5 => digest::<md5::Md5>(file, &mut report),
        Algo::Sha1 => digest::<sha1::Sha1>(file, &mut report),
        Algo::Sha256 => digest::<sha2::Sha256>(file, &mut report),
        Algo::Sha512 => digest::<sha2::Sha512>(file, &mut report),
    }
    .map_err(|e| tr!("حصلت مشكلة وأنا بقرا الملف: {e}", "Problem while reading the file: {e}"))?;
    let matched = expected.as_ref().map(|e| *e == hash);
    Ok(HashResult { algo: algo.name(), hash, matched, expected })
}

fn digest<D: Digest>(mut file: File, report: &mut impl FnMut(u64)) -> io::Result<String> {
    let mut hasher = D::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut last = Instant::now();
    report(0);
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() >= Duration::from_millis(150) {
            last = Instant::now();
            report(done);
        }
    }
    report(done);
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("sahm-hash-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn known_hashes() {
        let path = temp_file(b"abc");
        let check = |expected: &str, algo: &str| {
            let r = hash_file(&path, Some(expected), |_, _| {}).unwrap();
            assert_eq!(r.algo, algo);
            assert_eq!(r.matched, Some(true), "{algo}: {}", r.hash);
        };
        check("900150983cd24fb0d6963f7d28e17f72", "MD5");
        check("A9993E364706816ABA3E25717850C26C9CD0D89D", "SHA-1");
        check("SHA256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "SHA-256");
        check(
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "SHA-512",
        );
        let wrong = hash_file(&path, Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae"), |_, _| {}).unwrap();
        assert_eq!(wrong.matched, Some(false));
        let none = hash_file(&path, None, |_, _| {}).unwrap();
        assert_eq!((none.algo, none.matched), ("SHA-256", None));
        assert!(hash_file(&path, Some("not a hash"), |_, _| {}).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn finds_hash_in_text() {
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(find_hash(&format!("{h} *ubuntu.iso")).as_deref(), Some(h));
        assert_eq!(find_hash(&format!("SHA256 ({h})")).as_deref(), Some(h));
        assert_eq!(find_hash("https://example.com/file.zip"), None);
        assert_eq!(find_hash("deadbeef"), None);
    }

    /// SAHM_TEST_HASH_FILE=path: prints its SHA-256 and MD5, to compare with Get-FileHash.
    #[test]
    #[ignore]
    fn live_hash() {
        let path = std::env::var("SAHM_TEST_HASH_FILE").expect("SAHM_TEST_HASH_FILE");
        let path = Path::new(&path);
        let sha = hash_file(path, None, |_, _| {}).unwrap().hash;
        let md5 = hash_file(path, Some(&"0".repeat(32)), |_, _| {}).unwrap().hash;
        println!("SHA256={sha}\nMD5={md5}");
    }

    #[test]
    fn reports_progress_on_big_files() {
        let path = temp_file(&vec![7u8; 3 << 20]);
        let mut last = (0, 0);
        hash_file(&path, None, |d, t| last = (d, t)).unwrap();
        assert_eq!(last, (3 << 20, 3 << 20));
        let _ = std::fs::remove_file(path);
    }
}
