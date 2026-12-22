//! Content-addressed PNGs and a byte-bounded in-memory peer LRU.
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::Arc};
pub const MAX_ICON: usize = 48 * 1024;
pub const CACHE_BYTES: usize = 4 * 1024 * 1024;
pub fn id(png: &[u8]) -> String {
    Sha256::digest(png)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
pub fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn valid(png: &[u8]) -> bool {
    png.len() <= MAX_ICON
        && png.len() >= 33
        && png[..8] == *b"\x89PNG\r\n\x1a\n"
        && png[12..16] == *b"IHDR"
        && png[16..20] == 128u32.to_be_bytes()
        && png[20..24] == 128u32.to_be_bytes()
}
#[derive(Default)]
pub struct Cache {
    entries: VecDeque<(String, Arc<Vec<u8>>)>,
    bytes: usize,
}
impl Cache {
    pub fn get(&mut self, id: &str) -> Option<Arc<Vec<u8>>> {
        let i = self.entries.iter().position(|(key, _)| key == id)?;
        let entry = self.entries.remove(i)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }
    pub fn insert(&mut self, key: String, png: Vec<u8>) -> bool {
        if !valid(&png) || id(&png) != key {
            return false;
        }
        if self.get(&key).is_some() {
            return true;
        }
        while self.bytes + png.len() > CACHE_BYTES {
            if let Some((_, old)) = self.entries.pop_front() {
                self.bytes -= old.len();
            } else {
                break;
            }
        }
        self.bytes += png.len();
        self.entries.push_back((key, Arc::new(png)));
        true
    }
}
#[derive(Default, Debug)]
pub struct Owned {
    pub apps: std::collections::BTreeMap<String, Option<String>>,
    pub pngs: std::collections::BTreeMap<String, Arc<Vec<u8>>>,
}
impl Owned {
    pub fn get(&self, id: &str, own_apps: &[crate::App], machine: &str) -> Option<Arc<Vec<u8>>> {
        if !own_apps
            .iter()
            .any(|a| a.machine_id == machine && a.icon_id.as_deref() == Some(id))
        {
            return None;
        }
        self.pngs.get(id).cloned()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn png(n: u8) -> Vec<u8> {
        let mut p = vec![n; MAX_ICON];
        p[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        p[12..16].copy_from_slice(b"IHDR");
        p[16..20].copy_from_slice(&128u32.to_be_bytes());
        p[20..24].copy_from_slice(&128u32.to_be_bytes());
        p
    }
    #[test]
    fn stable_ids_size_limit_and_lru() {
        let mut c = Cache::default();
        let first = png(0);
        let second = png(1);
        assert_eq!(id(&first), id(&first.clone()));
        assert_ne!(id(&first), id(&second));
        let mut big = first.clone();
        big.push(0);
        assert!(!valid(&big));
        for n in 0..85 {
            let p = png(n);
            assert!(c.insert(id(&p), p));
        }
        assert!(c.get(&id(&first)).is_some());
        let p = png(85);
        c.insert(id(&p), p);
        assert!(c.bytes <= CACHE_BYTES);
        assert!(c.get(&id(&first)).is_some());
        assert!(c.get(&id(&second)).is_none());
    }
    #[test]
    fn owner_refuses_foreign_ids_even_if_cached() {
        let p = png(1);
        let key = id(&p);
        let mut own = Owned::default();
        own.pngs.insert(key.clone(), Arc::new(p));
        assert!(own.get(&key, &[], "self").is_none());
        assert!(!valid_id("../foreign"));
        assert!(valid_id(&key));
    }
}

#[derive(Clone, Default, Debug)]
pub struct Store(pub Arc<std::sync::Mutex<Owned>>);
// Volatile cache contents do not participate in model equality, just as they
// do not participate in serialization or structural change notifications.
impl PartialEq for Store {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}
