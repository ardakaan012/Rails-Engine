//! Game data packs: all files of a project in one blob, so an exported game
//! can be a single executable. The pack is appended to the game runner's
//! executable; at start the runner finds it at its own end and unpacks it.
//!
//! Layout (little endian):
//! ```text
//! "RPAK" version:u32 count:u32 { path_len:u32 path data_len:u64 data }*
//! ```
//! Appended to an executable: `exe bytes, pack, pack_len:u64, "RAILPAK!"`.

const MAGIC: &[u8; 4] = b"RPAK";
const VERSION: u32 = 1;
const TRAILER: &[u8; 8] = b"RAILPAK!";

/// Build a pack from (relative path with `/`, file bytes) entries.
pub fn write(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + files.iter().map(|(p, d)| p.len() + d.len() + 12).sum::<usize>());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (path, data) in files {
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
    }
    out
}

/// Read a pack back into (path, bytes) entries.
pub fn read(pack: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = pack.get(at..at + n).ok_or("the game data is cut short")?;
        at += n;
        Ok(s)
    };
    if take(4)? != MAGIC {
        return Err("not a Rail game data pack".into());
    }
    let version = u32::from_le_bytes(take(4)?.try_into().expect("4 bytes"));
    if version != VERSION {
        return Err(format!("game data pack version {version} is not supported"));
    }
    let count = u32::from_le_bytes(take(4)?.try_into().expect("4 bytes")) as usize;
    let mut files = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let n = u32::from_le_bytes(take(4)?.try_into().expect("4 bytes")) as usize;
        let path = std::str::from_utf8(take(n)?).map_err(|_| "a file name in the game data is not UTF-8")?.to_string();
        if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.split('/').any(|p| p == ".." || p.contains(':')) {
            return Err(format!("unsafe file name in the game data: {path}"));
        }
        let len = u64::from_le_bytes(take(8)?.try_into().expect("8 bytes")) as usize;
        files.push((path, take(len)?.to_vec()));
    }
    Ok(files)
}

/// `exe` with `pack` appended (and the trailer that finds it again).
pub fn append_to_exe(exe: &[u8], pack: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(exe.len() + pack.len() + 16);
    out.extend_from_slice(exe);
    out.extend_from_slice(pack);
    out.extend_from_slice(&(pack.len() as u64).to_le_bytes());
    out.extend_from_slice(TRAILER);
    out
}

/// The pack at the end of an executable, if it has one.
pub fn find_in_exe(exe: &[u8]) -> Option<&[u8]> {
    let n = exe.len();
    if n < 16 || &exe[n - 8..] != TRAILER {
        return None;
    }
    let len = u64::from_le_bytes(exe[n - 16..n - 8].try_into().ok()?) as usize;
    let start = (n - 16).checked_sub(len)?;
    Some(&exe[start..n - 16])
}

/// A short hex fingerprint of some bytes (FNV-1a), e.g. to name a cache folder.
pub fn fingerprint(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Write the files of a pack under `dir` (creating folders).
pub fn extract(pack: &[u8], dir: &std::path::Path) -> Result<usize, String> {
    let files = read(pack)?;
    for (path, data) in &files {
        let dst = dir.join(path);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&dst, data).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_round_trip_inside_an_executable() {
        let files = vec![("project.rail".to_string(), b"Project(name: \"x\")".to_vec()), ("scripts/a.rail".to_string(), vec![0, 1, 2, 255]), ("empty.txt".to_string(), Vec::new())];
        let pack = write(&files);
        assert_eq!(read(&pack).unwrap(), files);
        let exe = vec![0x4d, 0x5a, 7, 7, 7];
        let game = append_to_exe(&exe, &pack);
        assert_eq!(&game[..exe.len()], &exe[..], "the program itself is unchanged");
        assert_eq!(find_in_exe(&game), Some(&pack[..]));
        assert_eq!(find_in_exe(&exe), None);
        assert_ne!(fingerprint(&pack), fingerprint(&exe));
        let dir = std::env::temp_dir().join(format!("rail-pack-{}", std::process::id()));
        assert_eq!(extract(&pack, &dir).unwrap(), 3);
        assert_eq!(std::fs::read(dir.join("scripts/a.rail")).unwrap(), vec![0, 1, 2, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_or_unsafe_packs_are_refused() {
        assert!(read(b"nope").is_err());
        let pack = write(&[("a".into(), vec![1, 2, 3])]);
        assert!(read(&pack[..pack.len() - 1]).unwrap_err().contains("cut short"));
        for bad in ["../evil", "/abs", "c:/x", "a\\b"] {
            assert!(read(&write(&[(bad.into(), vec![])])).is_err(), "{bad}");
        }
    }
}
