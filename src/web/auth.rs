//! 单用户登录安全体系：PBKDF2-HMAC-SHA256（20万轮+16字节随机盐）、内存会话、失败限流锁定与访问码生成。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use sha2::Sha256;

pub const PBKDF2_ITERATIONS: u32 = 200_000;
pub const SESSION_COOKIE: &str = "basalt_session";
pub const LOCK_AFTER_FAILS: usize = 5;
pub const LOCK_WINDOW_SECS: u64 = 1800;
pub const SESSION_TTL_SECS: u64 = 24 * 3600;
pub const ACTIVE_CLIENT_WINDOW_SECS: u64 = 12;

pub fn generate_access_code(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = vec![0u8; len];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes
        .into_iter()
        .map(|b| ALPHABET[(b as usize) % ALPHABET.len()] as char)
        .collect()
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex_encode(&bytes)
}

pub fn hash_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let mut dk = [0u8; 32];
    let _ = pbkdf2::<Hmac<Sha256>>(password.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut dk);
    format!(
        "pbkdf2_sha256${}${}${}",
        PBKDF2_ITERATIONS,
        hex_encode(&salt),
        hex_encode(&dk)
    )
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2_sha256" {
        return false;
    }
    let Ok(rounds) = parts[1].parse::<u32>() else {
        return false;
    };
    let (Some(salt), Some(expected)) = (hex_decode(parts[2]), hex_decode(parts[3])) else {
        return false;
    };
    if expected.len() != 32 || rounds == 0 {
        return false;
    }
    let mut dk = [0u8; 32];
    if pbkdf2::<Hmac<Sha256>>(password.as_bytes(), &salt, rounds, &mut dk).is_err() {
        return false;
    }
    constant_time_eq(&dk, &expected)
}

pub fn password_is_set(stored: &str) -> bool {
    stored.starts_with("pbkdf2_sha256$") && stored.split('$').count() == 4
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = from_hex_digit(pair[0])?;
        let lo = from_hex_digit(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct SessionEntry {
    expiry: Instant,
    last_seen: Instant,
}

#[derive(Default)]
struct AuthInner {
    sessions: HashMap<String, SessionEntry>,
    anon_clients: HashMap<String, Instant>,
    failures: HashMap<String, Vec<Instant>>,
}

pub struct AuthStore {
    inner: Mutex<AuthInner>,
}

impl AuthStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(AuthInner::default()),
        }
    }

    pub fn new_session(&self) -> String {
        let token = generate_session_token();
        let now = Instant::now();
        let entry = SessionEntry {
            expiry: now + Duration::from_secs(SESSION_TTL_SECS),
            last_seen: now,
        };
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.insert(token.clone(), entry);
        }
        token
    }

    pub fn session_valid(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let now = Instant::now();
        match g.sessions.get_mut(token) {
            Some(entry) if entry.expiry > now => {
                entry.last_seen = now;
                true
            }
            Some(_) => {
                g.sessions.remove(token);
                false
            }
            None => false,
        }
    }

    pub fn touch_anon_client(&self, peer_ip: &str) {
        if peer_ip.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            g.anon_clients.insert(peer_ip.to_owned(), Instant::now());
        }
    }

    pub fn active_client_count(&self) -> usize {
        let Ok(mut g) = self.inner.lock() else {
            return 0;
        };
        let now = Instant::now();
        let active_window = Duration::from_secs(ACTIVE_CLIENT_WINDOW_SECS);
        g.sessions.retain(|_, entry| entry.expiry > now);
        g.anon_clients
            .retain(|_, &mut seen| now.duration_since(seen) <= active_window);

        let active_sessions = g
            .sessions
            .values()
            .filter(|entry| now.duration_since(entry.last_seen) <= active_window)
            .count();
        active_sessions + g.anon_clients.len()
    }

    pub fn drop_session(&self, token: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.remove(token);
        }
    }

    pub fn drop_all_sessions(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.clear();
            g.anon_clients.clear();
        }
    }

    pub fn locked_for_secs(&self, ip: &str) -> u64 {
        let Ok(mut g) = self.inner.lock() else {
            return 0;
        };
        let now = Instant::now();
        let window = Duration::from_secs(LOCK_WINDOW_SECS);
        let hits = g.failures.entry(ip.to_owned()).or_default();
        hits.retain(|&t| now.duration_since(t) < window);
        if hits.len() < LOCK_AFTER_FAILS {
            if hits.is_empty() {
                g.failures.remove(ip);
            }
            return 0;
        }
        let oldest = hits[0];
        window
            .saturating_sub(now.duration_since(oldest))
            .as_secs()
    }

    pub fn note_failure(&self, ip: &str) -> u64 {
        {
            if let Ok(mut g) = self.inner.lock() {
                let now = Instant::now();
                let window = Duration::from_secs(LOCK_WINDOW_SECS);
                let hits = g.failures.entry(ip.to_owned()).or_default();
                hits.retain(|&t| now.duration_since(t) < window);
                hits.push(now);
            }
        }
        self.locked_for_secs(ip)
    }

    pub fn clear_failures(&self, ip: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.failures.remove(ip);
        }
    }

    pub fn locked_ips(&self) -> Vec<(String, u64)> {
        let ips: Vec<String> = self
            .inner
            .lock()
            .map(|g| g.failures.keys().cloned().collect())
            .unwrap_or_default();
        ips.into_iter()
            .filter_map(|ip| {
                let secs = self.locked_for_secs(&ip);
                (secs > 0).then_some((ip, secs))
            })
            .collect()
    }

    pub fn clear_all_failures(&self) -> usize {
        if let Ok(mut g) = self.inner.lock() {
            let n = g.failures.len();
            g.failures.clear();
            n
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_verifies_pbkdf2_password() {
        let hash = hash_password("s3cr3t-pass!");
        assert!(password_is_set(&hash));
        assert!(verify_password("s3cr3t-pass!", &hash));
        assert!(!verify_password("wrong-pass", &hash));
    }

    #[test]
    fn locks_ip_after_five_failures_and_clears() {
        let store = AuthStore::new();
        for _ in 0..4 {
            assert_eq!(store.note_failure("10.0.0.5"), 0);
        }
        assert!(store.note_failure("10.0.0.5") > 0);
        assert_eq!(store.locked_ips().len(), 1);
        store.clear_all_failures();
        assert_eq!(store.locked_for_secs("10.0.0.5"), 0);
    }

    #[test]
    fn manages_memory_sessions() {
        let store = AuthStore::new();
        let tok = store.new_session();
        assert!(store.session_valid(&tok));
        assert_eq!(store.active_client_count(), 1);
        store.touch_anon_client("127.0.0.1");
        assert_eq!(store.active_client_count(), 2);
        store.drop_session(&tok);
        assert!(!store.session_valid(&tok));
        assert_eq!(store.active_client_count(), 1);
        store.drop_all_sessions();
        assert_eq!(store.active_client_count(), 0);
    }
}
