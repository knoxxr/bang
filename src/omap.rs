//! 삽입 순서를 지키는 맵 — bang 맵 값(`VmValue::Map`)의 저장소 (Phase 51, 67에서 재작성).
//!
//! Python dict처럼 키를 처음 넣은 순서대로 순회·표시한다. 이미 있는 키에 다시 넣으면 값만 바뀌고
//! 위치는 그대로다. 키는 str 또는 int이며 1과 "1"은 다른 키다 (외부 의존성 없음 — 헌법 5조).
//!
//! 구조: 엔트리 벡터(해시·키·값) + 열린 주소법 색인(u32). 엔트리가 8개 이하면 색인 없이 훑는다 —
//! 레코드처럼 쓰는 작은 맵이 대부분이라 할당 하나와 해시 비교 몇 번으로 끝난다.
//! 삭제는 빈자리 표시(tombstone)로 O(1), 빈자리가 절반을 넘으면 한 번에 정리한다.

use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::value::{Str, StrObj};

/// 맵 키: 문자열 또는 정수.
#[derive(Clone, Debug)]
pub enum Key {
    Str(Str),
    Int(i64),
}

impl Key {
    /// 메시지에 쓰는 표기 (문자열 키는 따옴표).
    pub fn quoted(&self) -> String {
        match self {
            Key::Str(s) => format!("{:?}", s.as_str()),
            Key::Int(n) => n.to_string(),
        }
    }

    pub fn str(s: impl Into<String>) -> Key {
        Key::Str(Arc::new(StrObj::new(s.into())))
    }

    #[inline]
    fn hash(&self) -> u64 {
        match self {
            Key::Str(s) => s.hash64(),
            Key::Int(n) => hash_int(*n),
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::Str(a), Key::Str(b)) => Arc::ptr_eq(a, b) || a.as_str() == b.as_str(),
            (Key::Int(a), Key::Int(b)) => a == b,
            _ => false,
        }
    }
}

impl PartialEq<str> for Key {
    fn eq(&self, other: &str) -> bool {
        matches!(self, Key::Str(s) if s.as_str() == other)
    }
}

impl PartialEq<&str> for Key {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Str(s) => f.write_str(s),
            Key::Int(n) => write!(f, "{n}"),
        }
    }
}

impl From<&str> for Key {
    fn from(s: &str) -> Key {
        Key::str(s)
    }
}
impl From<String> for Key {
    fn from(s: String) -> Key {
        Key::str(s)
    }
}

// ── 해시 ─────────────────────────────────────────────────────────────────────
// 128비트 곱셈을 접는 방식(wyhash 계열)에 프로세스마다 다른 씨앗을 섞는다 — 외부 입력(JSON 등)으로
// 충돌을 일부러 만들어 느리게 하는 공격(hash flooding)을 막기 위해서다.

fn seed() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new().build_hasher().finish() | 1
    })
}

#[inline]
fn fold(a: u64, b: u64) -> u64 {
    let r = (a as u128).wrapping_mul(b as u128);
    (r as u64) ^ ((r >> 64) as u64)
}

const M1: u64 = 0xa076_1d64_78bd_642f;
const M2: u64 = 0xe703_7ed1_a0b4_28db;

#[inline]
fn read_u64(b: &[u8]) -> u64 {
    let mut x = [0u8; 8];
    let n = b.len().min(8);
    x[..n].copy_from_slice(&b[..n]);
    u64::from_le_bytes(x)
}

/// 문자열 해시 (0은 "계산 전" 표시로 쓰므로 돌려주지 않는다).
pub(crate) fn hash_str(s: &str) -> u64 {
    let b = s.as_bytes();
    let sd = seed();
    let mut h = sd ^ M1;
    let mut chunks = b.chunks_exact(16);
    for c in &mut chunks {
        h = fold(read_u64(&c[..8]) ^ sd ^ M2, read_u64(&c[8..]) ^ h);
    }
    let rest = chunks.remainder();
    let (x, y) = if rest.len() > 8 { (read_u64(&rest[..8]), read_u64(&rest[8..])) } else { (read_u64(rest), 0) };
    h = fold(x ^ sd ^ M2, y ^ h);
    fold(h ^ M1, (b.len() as u64) ^ sd ^ M2) | 1
}

#[inline]
fn hash_int(n: i64) -> u64 {
    let sd = seed();
    fold((n as u64) ^ M1, sd ^ M2) | 1
}

// ── 맵 ───────────────────────────────────────────────────────────────────────

const SMALL: usize = 8;
const EMPTY: u32 = u32::MAX;
const DELETED: u32 = u32::MAX - 1;

#[derive(Clone, Debug)]
struct Entry<V> {
    hash: u64,
    /// None = 지워진 자리
    kv: Option<(Key, V)>,
}

#[derive(Clone, Debug)]
pub struct OrderedMap<V> {
    entries: Vec<Entry<V>>,
    /// 해시 → 엔트리 위치. 엔트리가 SMALL개 이하면 비어 있다.
    index: Vec<u32>,
    live: usize,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self { entries: Vec::new(), index: Vec::new(), live: 0 }
    }
}

impl<V> OrderedMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(n: usize) -> Self {
        Self { entries: Vec::with_capacity(n), index: Vec::new(), live: 0 }
    }

    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[inline]
    fn find(&self, hash: u64, eq: impl Fn(&Key) -> bool) -> Option<usize> {
        if self.index.is_empty() {
            return self.entries.iter().position(|e| e.hash == hash && matches!(&e.kv, Some((k, _)) if eq(k)));
        }
        let mask = self.index.len() - 1;
        let mut p = hash as usize & mask;
        loop {
            match self.index[p] {
                EMPTY => return None,
                DELETED => {}
                i => {
                    let e = &self.entries[i as usize];
                    if e.hash == hash && matches!(&e.kv, Some((k, _)) if eq(k)) {
                        return Some(i as usize);
                    }
                }
            }
            p = (p + 1) & mask;
        }
    }

    fn at(&self, i: usize) -> Option<&V> {
        self.entries[i].kv.as_ref().map(|(_, v)| v)
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.find(hash_str(key), |k| k == key).and_then(|i| self.at(i))
    }

    #[inline]
    pub fn get_key(&self, key: &Key) -> Option<&V> {
        self.find(key.hash(), |k| k == key).and_then(|i| self.at(i))
    }

    /// 문자열 값으로 찾기 — 해시가 문자열에 캐시되어 있어 반복 조회가 싸다.
    #[inline]
    pub fn get_str(&self, key: &Str) -> Option<&V> {
        let eq = |k: &Key| matches!(k, Key::Str(s) if Arc::ptr_eq(s, key) || s.as_str() == key.as_str());
        self.find(key.hash64(), eq).and_then(|i| self.at(i))
    }

    pub fn get_mut_key(&mut self, key: &Key) -> Option<&mut V> {
        let i = self.find(key.hash(), |k| k == key)?;
        self.entries[i].kv.as_mut().map(|(_, v)| v)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn contains(&self, key: &Key) -> bool {
        self.get_key(key).is_some()
    }

    /// 넣기. 이미 있는 키면 값을 바꾸고(위치 유지) 이전 값을 돌려준다.
    pub fn insert(&mut self, key: impl Into<Key>, value: V) -> Option<V> {
        self.insert_key(key.into(), value)
    }

    pub fn insert_key(&mut self, key: Key, value: V) -> Option<V> {
        let hash = key.hash();
        if let Some(i) = self.find(hash, |k| *k == key) {
            return self.entries[i].kv.as_mut().map(|(_, v)| std::mem::replace(v, value));
        }
        let pos = self.entries.len();
        self.entries.push(Entry { hash, kv: Some((key, value)) });
        self.live += 1;
        if !self.index.is_empty() && (self.entries.len() + 1) * 4 <= self.index.len() * 3 {
            self.index_put(hash, pos as u32);
        } else if self.entries.len() > SMALL {
            self.rebuild();
        }
        None
    }

    fn index_put(&mut self, hash: u64, pos: u32) {
        let mask = self.index.len() - 1;
        let mut p = hash as usize & mask;
        while self.index[p] < DELETED {
            p = (p + 1) & mask;
        }
        self.index[p] = pos;
    }

    /// 빈자리를 걷어 내고 색인을 다시 만든다.
    fn rebuild(&mut self) {
        if self.live < self.entries.len() {
            self.entries.retain(|e| e.kv.is_some());
        }
        if self.entries.len() <= SMALL {
            self.index = Vec::new();
            return;
        }
        let cap = (self.entries.len() * 2).next_power_of_two().max(32);
        self.index.clear();
        self.index.resize(cap, EMPTY);
        for i in 0..self.entries.len() {
            let h = self.entries[i].hash;
            self.index_put(h, i as u32);
        }
    }

    /// 지우기 — 남은 엔트리의 순서는 그대로 (분할 상환 O(1)).
    pub fn remove(&mut self, key: &str) -> Option<V> {
        self.remove_key(&Key::str(key))
    }

    pub fn remove_key(&mut self, key: &Key) -> Option<V> {
        let hash = key.hash();
        let i = self.find(hash, |k| k == key)?;
        let (_, v) = self.entries[i].kv.take()?;
        self.live -= 1;
        if !self.index.is_empty() {
            let mask = self.index.len() - 1;
            let mut p = hash as usize & mask;
            while self.index[p] != i as u32 {
                p = (p + 1) & mask;
            }
            self.index[p] = DELETED;
        }
        if self.entries.len() > SMALL && self.live * 2 < self.entries.len() {
            self.rebuild();
        } else if self.index.is_empty() {
            self.entries.remove(i);
        }
        Some(v)
    }

    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Key, &V)> {
        self.entries.iter().filter_map(|e| e.kv.as_ref().map(|(k, v)| (k, v)))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Key, &mut V)> {
        self.entries.iter_mut().filter_map(|e| e.kv.as_mut().map(|(k, v)| (&*k, v)))
    }

    /// 순회용: `from` 위치부터 첫 엔트리와 그다음 위치 (for k, v in m).
    #[inline]
    pub fn next_from(&self, mut from: usize) -> Option<(&Key, &V, usize)> {
        while let Some(e) = self.entries.get(from) {
            from += 1;
            if let Some((k, v)) = &e.kv {
                return Some((k, v, from));
            }
        }
        None
    }
}

impl<V, K: Into<Key>> FromIterator<(K, V)> for OrderedMap<V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut m = OrderedMap::new();
        for (k, v) in iter {
            m.insert_key(k.into(), v);
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<V>(m: &OrderedMap<V>) -> Vec<String> {
        m.keys().map(|k| k.to_string()).collect()
    }

    #[test]
    fn keeps_insertion_order_and_updates_in_place() {
        let mut m = OrderedMap::new();
        m.insert("b", 1);
        m.insert("a", 2);
        m.insert("c", 3);
        assert_eq!(m.insert("a", 20), Some(2));
        assert_eq!(names(&m), ["b", "a", "c"]);
        assert_eq!(m.get("a"), Some(&20));
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn remove_keeps_order_and_index() {
        let mut m: OrderedMap<i32> = [("x", 1), ("y", 2), ("z", 3)].into_iter().collect();
        assert_eq!(m.remove("x"), Some(1));
        assert_eq!(m.get("z"), Some(&3));
        assert_eq!(names(&m), ["y", "z"]);
        m.insert("x", 9);
        assert_eq!(names(&m), ["y", "z", "x"]);
        assert_eq!(m.remove("nope"), None);
    }

    #[test]
    fn int_and_str_keys_are_distinct() {
        let mut m = OrderedMap::new();
        m.insert_key(Key::Int(1), "int");
        m.insert_key(Key::str("1"), "str");
        assert_eq!(m.len(), 2);
        assert_eq!(m.get_key(&Key::Int(1)), Some(&"int"));
        assert_eq!(m.get("1"), Some(&"str"));
    }

    /// 많은 삽입·삭제를 섞어도 std HashMap + 순서 목록과 같은 결과여야 한다.
    #[test]
    fn matches_reference_model_under_churn() {
        let mut m = OrderedMap::new();
        let mut order: Vec<i64> = Vec::new();
        let mut model = std::collections::HashMap::new();
        let mut x = 12345u64;
        for step in 0..20_000i64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let k = ((x >> 33) % 300) as i64;
            if (x >> 20) & 3 == 0 {
                let a = m.remove_key(&Key::Int(k));
                assert_eq!(a, model.remove(&k));
                if a.is_some() {
                    order.retain(|y| *y != k);
                }
            } else {
                let a = m.insert_key(Key::Int(k), step);
                assert_eq!(a, model.insert(k, step));
                if a.is_none() {
                    order.push(k);
                }
            }
        }
        assert_eq!(m.len(), order.len());
        let got: Vec<i64> = m.keys().map(|k| if let Key::Int(n) = k { *n } else { -1 }).collect();
        assert_eq!(got, order);
        for k in &order {
            assert_eq!(m.get_key(&Key::Int(*k)), model.get(k));
        }
    }
}
