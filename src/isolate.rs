//! 작업 경계 격리기 (Phase 53, 67에서 새 저장소로 이식).
//!
//! spawn·parallel_map·`bang test`가 새 작업으로 값을 넘길 때, 그 값에서 닿는 **모든 클로저**와 클로저가
//! 붙잡은 상태(변수 셀·모듈 전역)를 새로 복사한다. 그래서 작업 사이에는 공유 가변 값이 없다 (헌법 1조).
//!
//! - 같은 격리 안에서 상태를 공유하던 클로저들은 복사본에서도 서로 공유한다 (객체의 메서드끼리).
//! - 클로저가 들어 있지 않은 리스트·맵은 복사하지 않고 같은 Arc를 쓴다 (COW라 안전).
//! - 채널·TCP 핸들은 원래 공유 대상이라 그대로 두고, Future는 결과를 꺼낼 때 격리되는 것으로 바꾼다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::cycles::StateRef;
use crate::future::{TaskResult, VmFuture};
use crate::omap::OrderedMap;
use crate::value::{GlobalSlot, Globals, List, Map, VarCell, VmClosure, VmValue};

pub(crate) struct Isolator {
    closures: HashMap<usize, Arc<VmClosure>>,
    futures: HashMap<usize, Arc<VmFuture>>,
    cells: HashMap<usize, Arc<VarCell>>,
    globals: HashMap<usize, Arc<Globals>>,
    /// (원본, 복사본) — 아직 내용을 채우지 않은 상태
    pending: Vec<(StateRef, StateRef)>,
}

impl Isolator {
    pub(crate) fn new() -> Self {
        Self {
            closures: HashMap::new(),
            futures: HashMap::new(),
            cells: HashMap::new(),
            globals: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// 변수 셀의 복사본 자리를 만든다. 내용은 finish()에서 채운다.
    fn cell(&mut self, old: &Arc<VarCell>) -> Arc<VarCell> {
        let key = Arc::as_ptr(old) as usize;
        if let Some(n) = self.cells.get(&key) {
            return n.clone();
        }
        let n = Arc::new(VarCell::new(VmValue::Nil));
        self.cells.insert(key, n.clone());
        self.pending.push((StateRef::Cell(old.clone()), StateRef::Cell(n.clone())));
        n
    }

    pub(crate) fn globals(&mut self, old: &Arc<Globals>) -> Arc<Globals> {
        let key = Arc::as_ptr(old) as usize;
        if let Some(n) = self.globals.get(&key) {
            return n.clone();
        }
        let n = old.same_shape();
        self.globals.insert(key, n.clone());
        self.pending.push((StateRef::Globals(old.clone()), StateRef::Globals(n.clone())));
        n
    }

    pub(crate) fn closure(&mut self, c: &Arc<VmClosure>) -> Arc<VmClosure> {
        let key = Arc::as_ptr(c) as usize;
        if let Some(n) = self.closures.get(&key) {
            return n.clone();
        }
        let upvals = c.upvals.iter().map(|u| self.cell(u)).collect();
        let globals = self.globals(&c.globals);
        let n = Arc::new(VmClosure { func: c.func.clone(), upvals, globals });
        self.closures.insert(key, n.clone());
        n
    }

    /// 값 안의 클로저를 격리한 새 값. 바뀔 것이 없으면 None (원래 값을 그대로 쓰면 됨).
    fn value(&mut self, v: &VmValue) -> Option<VmValue> {
        match v {
            VmValue::Closure(c) => Some(VmValue::Closure(self.closure(c))),
            VmValue::Future(f) => {
                if f.is_plain_data() {
                    return None;
                }
                let key = Arc::as_ptr(f) as usize;
                let d = self.futures.entry(key).or_insert_with(|| VmFuture::derived(f)).clone();
                Some(VmValue::Future(d))
            }
            VmValue::List(items) => {
                if known_free(&free_cache().lists, items) {
                    return None;
                }
                let mut changed: Option<Vec<VmValue>> = None;
                for (i, x) in items.iter().enumerate() {
                    if let Some(nx) = crate::stack::deep(|| self.value(x)) {
                        changed.get_or_insert_with(|| items.to_vec())[i] = nx;
                    }
                }
                if changed.is_none() {
                    remember_free(&free_cache().lists, items);
                }
                changed.map(VmValue::list)
            }
            VmValue::Map(m) => {
                if known_free(&free_cache().maps, m) {
                    return None;
                }
                let mut changed: Option<OrderedMap<VmValue>> = None;
                for (k, x) in m.iter() {
                    if let Some(nx) = crate::stack::deep(|| self.value(x)) {
                        changed.get_or_insert_with(|| (***m).clone()).insert_key(k.clone(), nx);
                    }
                }
                if changed.is_none() {
                    remember_free(&free_cache().maps, m);
                }
                changed.map(VmValue::map)
            }
            _ => None,
        }
    }

    pub(crate) fn isolate(&mut self, v: VmValue) -> VmValue {
        self.value(&v).unwrap_or(v)
    }

    /// 자리만 만들어 둔 상태를 채운다 (채우는 중 새로 발견된 것도 반복 처리 — 순환 안전).
    /// isolate/closure를 모두 부른 뒤 마지막에 한 번 호출한다.
    /// 새로 만든 상태들을 돌려준다 — 작업이 끝나면 cycles::collect에 넘겨 순환을 정리한다.
    pub(crate) fn finish(mut self) -> Vec<StateRef> {
        let mut made = Vec::with_capacity(self.pending.len());
        while let Some((old, new)) = self.pending.pop() {
            match (&old, &new) {
                (StateRef::Cell(a), StateRef::Cell(b)) => {
                    let v = a.get();
                    drop(b.replace(self.isolate(v)));
                }
                (StateRef::Globals(a), StateRef::Globals(b)) => {
                    for (i, slot) in a.slots.iter().enumerate() {
                        let v = match slot {
                            GlobalSlot::Const(c) => c.get().cloned(),
                            GlobalSlot::Var(c) => Some(c.get()),
                        };
                        if let Some(v) = v {
                            b.set(i, self.isolate(v));
                        }
                    }
                }
                _ => {}
            }
            made.push(new);
        }
        made
    }
}

/// 클로저 하나를 새 작업용으로 격리.
pub(crate) fn isolate_closure(c: &Arc<VmClosure>) -> (Arc<VmClosure>, Vec<StateRef>) {
    let mut iso = Isolator::new();
    let n = iso.closure(c);
    (n, iso.finish())
}

/// 작업의 결과(값 또는 throw 값)를 격리한 사본.
pub(crate) fn isolate_result(r: &TaskResult) -> TaskResult {
    let mut iso = Isolator::new();
    let out = match r {
        Ok(v) => Ok(iso.isolate(v.clone())),
        Err(e) => {
            let mut e = e.clone();
            e.thrown = e.thrown.map(|t| Box::new(iso.isolate(*t)));
            Err(e)
        }
    };
    iso.finish();
    out
}

// ── "클로저 없음" 캐시 ───────────────────────────────────────────────────────
//
// spawn마다 같은 큰 리스트를 다시 훑지 않게 한다. 약한 참조(Weak)만 보관한다: 약한 참조가 있으면
// `Arc::make_mut`은 제자리 변경 대신 새 할당으로 옮기므로, 내용이 바뀐 컨테이너는 다른 포인터가 되어
// 캐시에 절대 맞지 않는다. 약한 참조가 할당을 붙잡고 있어 주소 재사용도 없다.

struct FreeCache {
    lists: Mutex<HashMap<usize, Weak<List>>>,
    maps: Mutex<HashMap<usize, Weak<Map>>>,
}

fn free_cache() -> &'static FreeCache {
    static CACHE: OnceLock<FreeCache> = OnceLock::new();
    CACHE.get_or_init(|| FreeCache { lists: Mutex::new(HashMap::new()), maps: Mutex::new(HashMap::new()) })
}

/// 이 크기 미만은 훑는 비용이 캐시 비용보다 싸서 캐시하지 않는다.
const FREE_CACHE_MIN_LEN: usize = 64;
const FREE_CACHE_CAP: usize = 4096;

trait HasLen {
    fn size(&self) -> usize;
}
impl HasLen for List {
    fn size(&self) -> usize {
        self.len()
    }
}
impl HasLen for Map {
    fn size(&self) -> usize {
        self.len()
    }
}

/// 값 안에 클로저(또는 클로저를 담고 있을 수 있는 Future)가 있는가 — 복사 없는 순수 검사.
pub(crate) fn contains_closure(v: &VmValue) -> bool {
    match v {
        VmValue::Closure(_) => true,
        VmValue::Future(f) => !f.is_plain_data(),
        VmValue::List(l) => {
            !known_free(&free_cache().lists, l) && crate::stack::deep(|| l.iter().any(contains_closure))
        }
        VmValue::Map(m) => {
            !known_free(&free_cache().maps, m) && crate::stack::deep(|| m.values().any(contains_closure))
        }
        _ => false,
    }
}

fn known_free<T: HasLen>(cache: &Mutex<HashMap<usize, Weak<T>>>, a: &Arc<T>) -> bool {
    if a.size() < FREE_CACHE_MIN_LEN {
        return false;
    }
    let Ok(g) = cache.lock() else { return false };
    g.get(&(Arc::as_ptr(a) as usize)).and_then(|w| w.upgrade()).is_some_and(|b| Arc::ptr_eq(&b, a))
}

fn remember_free<T: HasLen>(cache: &Mutex<HashMap<usize, Weak<T>>>, a: &Arc<T>) {
    if a.size() < FREE_CACHE_MIN_LEN {
        return;
    }
    let Ok(mut g) = cache.lock() else { return };
    if g.len() >= FREE_CACHE_CAP {
        g.retain(|_, w| w.strong_count() > 0);
        if g.len() >= FREE_CACHE_CAP {
            g.clear();
        }
    }
    g.insert(Arc::as_ptr(a) as usize, Arc::downgrade(a));
}
