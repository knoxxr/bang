//! 순환 참조 수집 (Phase 60, 67에서 새 저장소로 이식)
//!
//! bang의 값은 참조 카운팅(Arc)으로 관리된다. 리스트·맵은 값이라 서로를 가리킬 수 없지만,
//! **클로저는 변수(셀)와 모듈 전역을 붙잡으므로** "셀 → (맵/리스트 →) 클로저 → 같은 셀" 순환이 생길 수 있다.
//! 참조 카운팅만으로는 이런 순환이 해제되지 않는다 (SPEC 15장).
//!
//! 후보 상태에서 닿는 부분 그래프만 보고 "외부에서 들어오는 참조가 있는가"를 센다 (trial deletion):
//!
//! 1. 후보에서 출발해 셀·클로저·(클로저를 품은) 리스트/맵을 노드로 모은다. 클로저가 없는 컨테이너는 순환의
//!    일부가 될 수 없으므로 건너뛴다. Future·채널 등은 불투명(간선 없음). 모듈 전역은 **후보일 때만** 노드다 —
//!    후보가 아닌 전역은 실행 중인 작업이 쥐고 있어 살아 있고, 그 전역이 쥔 것은 외부 참조로 세어진다.
//! 2. 노드마다 "그래프 안에서 들어오는 참조 수"(internal)를 센다. Arc 강한 참조 수에서 우리가 쥔 1개와
//!    internal을 빼면 외부 참조 수다.
//! 3. 외부 참조가 있는 노드에서 닿는 모든 노드는 살아 있다. 나머지는 순환 안에서만 서로를 가리키는
//!    쓰레기이므로, 쓰레기 상태를 비워 순환을 끊는다(그러면 Arc가 연쇄적으로 해제된다).
//!
//! 안전성: 노드는 이 작업(스레드)의 것이다 — 작업 경계에서 Isolator가 클로저·상태를 복사하므로 다른 작업이
//! 같은 상태를 쥐지 않는다. 다른 스레드가 쥔 참조가 있다면 외부 참조로 세어져 "살아 있음"이 된다(안전한 방향).
//! 쓰레기 노드에는 바깥에서 닿는 길이 없으므로 판정 뒤에 새 참조가 생길 수도 없다.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::isolate::contains_closure;
use crate::value::{Globals, List, Map, VarCell, VmClosure, VmValue};

/// 클로저가 붙잡는 상태 — 순환이 생기려면 반드시 이 중 하나를 지난다.
#[derive(Clone)]
pub(crate) enum StateRef {
    Cell(Arc<VarCell>),
    Globals(Arc<Globals>),
}

enum Node {
    State(StateRef),
    Closure(Arc<VmClosure>),
    List(Arc<List>),
    Map(Arc<Map>),
}

fn addr<T: ?Sized>(a: &Arc<T>) -> usize {
    Arc::as_ptr(a) as *const u8 as usize
}

impl Node {
    fn key(&self) -> usize {
        match self {
            Node::State(StateRef::Cell(a)) => addr(a),
            Node::State(StateRef::Globals(a)) => addr(a),
            Node::Closure(a) => addr(a),
            Node::List(a) => addr(a),
            Node::Map(a) => addr(a),
        }
    }

    fn strong(&self) -> usize {
        match self {
            Node::State(StateRef::Cell(a)) => Arc::strong_count(a),
            Node::State(StateRef::Globals(a)) => Arc::strong_count(a),
            Node::Closure(a) => Arc::strong_count(a),
            Node::List(a) => Arc::strong_count(a),
            Node::Map(a) => Arc::strong_count(a),
        }
    }

    fn children(&self, out: &mut Vec<Node>) {
        match self {
            Node::State(StateRef::Cell(c)) => value_children(&c.get(), out),
            Node::State(StateRef::Globals(g)) => {
                for i in 0..g.slots.len() {
                    if let Some(v) = g.get(i) {
                        value_children(&v, out);
                    }
                }
            }
            Node::Closure(c) => {
                out.extend(c.upvals.iter().map(|u| Node::State(StateRef::Cell(u.clone()))));
                out.push(Node::State(StateRef::Globals(c.globals.clone())));
            }
            Node::List(l) => l.iter().for_each(|v| value_children(v, out)),
            Node::Map(m) => m.values().for_each(|v| value_children(v, out)),
        }
    }
}

fn value_children(v: &VmValue, out: &mut Vec<Node>) {
    match v {
        VmValue::Closure(c) => out.push(Node::Closure(c.clone())),
        VmValue::List(l) if contains_closure(v) => out.push(Node::List(l.clone())),
        VmValue::Map(m) if contains_closure(v) => out.push(Node::Map(m.clone())),
        _ => {}
    }
}

struct Info {
    node: Node,
    internal: usize,
    edges: Vec<usize>,
    live: bool,
}

impl Info {
    fn new(node: Node, internal: usize) -> Self {
        Self { node, internal, edges: Vec::new(), live: false }
    }
}

static FREED_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// 지금까지 순환을 끊어 비운 상태의 총수 (테스트·진단용).
pub fn freed_cells_total() -> usize {
    FREED_TOTAL.load(Ordering::Relaxed)
}

/// 후보 상태들에서 닿는 부분에서, 바깥에서 닿지 않는 순환을 끊는다. 살아 있는 후보를 돌려준다.
/// 호출자는 후보를 넘긴 뒤 자기 쪽 복사본을 쥐고 있지 않아야 한다(쥐고 있으면 살아 있다고 판정될 뿐 안전하다).
pub(crate) fn collect(candidates: Vec<StateRef>) -> Vec<StateRef> {
    let mut infos: HashMap<usize, Info> = HashMap::with_capacity(candidates.len() * 2);
    let mut queue: Vec<usize> = Vec::with_capacity(candidates.len());
    for c in candidates {
        let n = Node::State(c);
        let k = n.key();
        infos.entry(k).or_insert_with(|| {
            queue.push(k);
            Info::new(n, 0)
        });
    }
    if infos.is_empty() {
        return Vec::new();
    }
    let candidate_keys = queue.clone();

    // 1. 부분 그래프 수집 + 내부 참조 수
    let mut kids: Vec<Node> = Vec::new();
    while let Some(k) = queue.pop() {
        if let Some(info) = infos.get(&k) {
            info.node.children(&mut kids);
        }
        let mut edges = Vec::with_capacity(kids.len());
        for kid in kids.drain(..) {
            let kk = kid.key();
            match infos.get_mut(&kk) {
                Some(i) => i.internal += 1, // kid(임시 복사본)는 여기서 버려진다
                None if matches!(kid, Node::State(StateRef::Globals(_))) => continue,
                None => {
                    infos.insert(kk, Info::new(kid, 1));
                    queue.push(kk);
                }
            }
            edges.push(kk);
        }
        if let Some(info) = infos.get_mut(&k) {
            info.edges = edges;
        }
    }

    // 2. 외부 참조가 있는 노드 = 살아 있음의 뿌리 (우리가 쥔 복사본 1개를 뺀다)
    let mut work: Vec<usize> = Vec::new();
    for (k, i) in infos.iter_mut() {
        if i.node.strong() != i.internal + 1 {
            i.live = true;
            work.push(*k);
        }
    }
    // 3. 살아 있는 노드에서 닿는 모든 노드도 살아 있다
    while let Some(k) = work.pop() {
        let edges = infos.get_mut(&k).map(|i| std::mem::take(&mut i.edges)).unwrap_or_default();
        for e in edges {
            if let Some(i) = infos.get_mut(&e) {
                if !i.live {
                    i.live = true;
                    work.push(e);
                }
            }
        }
    }

    // 4. 쓰레기 상태를 비워 순환을 끊는다 (꺼낸 값은 모두 꺼낸 뒤에 한꺼번에 버린다)
    let mut trash: Vec<VmValue> = Vec::new();
    let mut freed = 0;
    for i in infos.values().filter(|i| !i.live) {
        match &i.node {
            Node::State(StateRef::Cell(c)) => {
                trash.push(c.replace(VmValue::Nil));
                freed += 1;
            }
            // Safety: 외부 참조가 없다고 판정된 전역 — 이 함수 말고는 아무도 닿지 못한다.
            Node::State(StateRef::Globals(g)) => {
                trash.extend(unsafe { g.clear_garbage() });
                freed += 1;
            }
            _ => {}
        }
    }
    FREED_TOTAL.fetch_add(freed, Ordering::Relaxed);
    let mut survivors = Vec::new();
    for k in candidate_keys {
        if let Some(Info { node: Node::State(s), live: true, .. }) = infos.remove(&k) {
            survivors.push(s);
        }
    }
    drop(infos);
    drop(trash);
    survivors
}
