//! 내장 데이터베이스 — SQLite 연결 (Phase 70, `sqlite` 기능).
//!
//! 연결 하나를 여러 작업이 함께 쓸 수 있다. 한 번에 한 작업만 문장을 실행하고, 트랜잭션을 연 작업이 끝낼 때까지
//! 다른 작업은 기다린다. 오래 도는 질의도 취소(`timeout`·`cancel`)로 끊을 수 있다.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::fallible_iterator::FallibleIterator as _;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Null, ValueRef};
use rusqlite::{Connection, OpenFlags, Statement};

use crate::omap::{Key, OrderedMap};
use crate::runtime::{kind, RuntimeError};
use crate::task::{self, Signal};
use crate::value::VmValue;

/// 다른 작업(또는 다른 프로세스)이 붙잡고 있을 때 기다리는 최대 시간.
const BUSY: Duration = Duration::from_secs(5);

pub struct Db {
    conn: Mutex<Option<Connection>>,
    turn: Mutex<Turn>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Db")
    }
}

/// 누가 쓰고 있는가. 작업은 그 작업의 VM 주소로 구별한다.
#[derive(Default)]
struct Turn {
    owner: usize,
    /// 겹쳐 연 트랜잭션 수
    depth: u32,
    waiters: Vec<Arc<Signal>>,
}

fn err(msg: impl Into<String>) -> RuntimeError {
    RuntimeError::no_span(msg).with_kind(kind::IO)
}

fn arg_err(msg: impl Into<String>) -> RuntimeError {
    RuntimeError::no_span(msg).with_kind(kind::ARGUMENT)
}

/// SQLite의 에러 → bang의 에러. 문장이나 값이 틀린 것은 value, 바깥 사정은 io.
fn sql_err(e: rusqlite::Error) -> RuntimeError {
    use rusqlite::ErrorCode as C;
    // 취소로 끊긴 것이면 취소 에러가 우선이다
    if let Err(c) = task::check_cancel() {
        return c;
    }
    let k = match e.sqlite_error_code() {
        Some(C::DatabaseBusy | C::DatabaseLocked) => kind::TIMEOUT,
        Some(C::AuthorizationForStatementDenied) => kind::PERMISSION,
        Some(C::ConstraintViolation | C::Unknown | C::TypeMismatch | C::TooBig | C::ParameterOutOfRange) => kind::VALUE,
        Some(_) => kind::IO,
        None => kind::VALUE,
    };
    let msg = match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m,
        rusqlite::Error::SqlInputError { msg, sql, offset, .. } => {
            let near: String =
                usize::try_from(offset).ok().and_then(|o| sql.get(o..)).unwrap_or("").chars().take(30).collect();
            if near.is_empty() {
                msg
            } else {
                format!("{msg} (여기: {near})")
            }
        }
        rusqlite::Error::MultipleStatement => "문장이 여럿임 — 인자와 함께 쓸 때는 하나씩 실행해야 함".into(),
        rusqlite::Error::InvalidParameterCount(got, want) => format!("SQL의 자리는 {want}개인데 값은 {got}개임"),
        e => e.to_string(),
    };
    RuntimeError::no_span(msg).with_kind(k)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// 차례를 쥐고 있는 동안. 마지막 것이 사라지면 다음 작업을 깨운다.
struct TurnGuard<'a>(&'a Db);

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        let mut t = lock(&self.0.turn);
        t.depth -= 1;
        if t.depth == 0 {
            t.owner = 0;
            t.waiters.drain(..).for_each(|w| w.set());
        }
    }
}

impl Db {
    /// `readonly`가 아니면 파일이 없을 때 만든다. `confined`면 다른 데이터베이스 파일을 붙이지 못한다(권한 모드).
    pub fn open(path: &str, readonly: bool, confined: bool) -> Result<Db, RuntimeError> {
        let mode = if readonly {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        };
        // 경로를 URI로 해석하지 않는다: 이름에 ?나 %가 있어도 그대로 파일 이름이다
        let mut conn =
            Connection::open_with_flags(Path::new(path), mode | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(sql_err)?;
        conn.busy_timeout(BUSY).map_err(sql_err)?;
        conn.pragma_update(None, "foreign_keys", true).map_err(sql_err)?;
        if confined {
            conn.authorizer(Some(|c: AuthContext<'_>| match c.action {
                // VACUUM은 이름 없는 임시 데이터베이스를 붙인다
                AuthAction::Attach { filename: "" | ":memory:" } => Authorization::Allow,
                AuthAction::Attach { .. } => Authorization::Deny,
                AuthAction::Unknown { code: rusqlite::ffi::SQLITE_ATTACH, .. } => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .map_err(sql_err)?;
        }
        // 오래 도는 질의도 취소로 끊는다 (문장은 부른 작업의 스레드에서 돈다)
        conn.progress_handler(10_000, Some(|| task::check_cancel().is_err())).map_err(sql_err)?;
        Ok(Db { conn: Mutex::new(Some(conn)), turn: Mutex::default() })
    }

    /// 차례를 기다린다. 이미 이 작업이 쥐고 있으면(트랜잭션 안) 바로 돌아온다.
    fn turn(&self, me: usize) -> Result<TurnGuard<'_>, RuntimeError> {
        let deadline = Instant::now() + BUSY;
        loop {
            let s = Signal::new();
            {
                let mut t = lock(&self.turn);
                if t.depth == 0 || t.owner == me {
                    t.owner = me;
                    t.depth += 1;
                    return Ok(TurnGuard(self));
                }
                t.waiters.push(s.clone());
            }
            if !s.wait(Some(deadline))? {
                let msg = "다른 작업의 트랜잭션이 끝나기를 5초 동안 기다렸지만 끝나지 않음 \
                           (트랜잭션 안에서 시작한 작업은 같은 연결을 쓸 수 없음)";
                return Err(RuntimeError::no_span(msg).with_kind(kind::TIMEOUT));
            }
        }
    }

    /// 연결을 빌려 일을 한다.
    fn with<T>(&self, me: usize, f: impl FnOnce(&Connection) -> Result<T, RuntimeError>) -> Result<T, RuntimeError> {
        let _t = self.turn(me)?;
        let conn = lock(&self.conn);
        let conn = conn.as_ref().ok_or_else(|| err("이미 닫힌 데이터베이스"))?;
        task::check_cancel()?;
        f(conn)
    }

    pub fn close(&self, me: usize) -> Result<(), RuntimeError> {
        let _t = self.turn(me)?;
        drop(lock(&self.conn).take());
        Ok(())
    }

    /// 행을 돌려주는 문장을 실행한다: 행마다 {열 이름: 값}.
    pub fn query(&self, me: usize, sql: &str, params: &VmValue) -> Result<Vec<VmValue>, RuntimeError> {
        self.with(me, |c| {
            let mut st = c.prepare(sql).map_err(sql_err)?;
            if st.column_count() == 0 {
                return Err(arg_err("행을 돌려주지 않는 문장임 — db_exec를 써야 함"));
            }
            bind(&mut st, params)?;
            let keys: Vec<Key> = st.column_names().map(Key::str).collect();
            if let Some(k) = keys.iter().enumerate().find_map(|(i, k)| keys[..i].contains(k).then_some(k)) {
                return Err(arg_err(format!("같은 이름의 열이 둘임: {} — AS로 다른 이름을 붙여야 함", k.quoted())));
            }
            let mut rows = st.raw_query();
            let mut out = Vec::new();
            while let Some(r) = rows.next().map_err(sql_err)? {
                let mut m = OrderedMap::with_capacity(keys.len());
                for (i, k) in keys.iter().enumerate() {
                    m.insert_key(k.clone(), from_sql(r.get_ref(i).map_err(sql_err)?)?);
                }
                out.push(VmValue::map(m));
            }
            Ok(out)
        })
    }

    /// 문장을 실행하고 (바뀐 행 수, 마지막으로 넣은 행의 id)를 돌려준다. 인자가 없으면 여러 문장을 한꺼번에 실행할 수 있다.
    pub fn exec(&self, me: usize, sql: &str, params: &VmValue) -> Result<(i64, i64), RuntimeError> {
        self.with(me, |c| {
            // 문장이 직접 바꾼 행만 센다 (외래 키나 트리거가 함께 바꾼 것은 빼고).
            // changes()는 바꾸지 않는 문장 뒤에 앞의 값을 그대로 돌려주므로 정말 바뀌었는지부터 본다
            let run = |st: &mut Statement| {
                let before = c.total_changes();
                // SELECT나 RETURNING이 붙은 문장도 끝까지 실행한다
                let mut rows = st.raw_query();
                while rows.next().map_err(sql_err)?.is_some() {}
                Ok(if c.total_changes() == before { 0 } else { c.changes() as i64 })
            };
            let mut n = 0;
            if matches!(params, VmValue::Nil) {
                let mut all = rusqlite::Batch::new(c, sql);
                while let Some(mut st) = all.next().map_err(sql_err)? {
                    n += run(&mut st)?;
                }
            } else {
                let mut st = c.prepare(sql).map_err(sql_err)?;
                bind(&mut st, params)?;
                n = run(&mut st)?;
            }
            Ok((n, c.last_insert_rowid()))
        })
    }

    /// 트랜잭션 안에서 f를 부른다. f가 에러를 내면 되돌린다. 겹쳐 쓰면 안쪽만 따로 되돌릴 수 있다.
    pub fn transaction<T>(&self, me: usize, f: impl FnOnce() -> Result<T, RuntimeError>) -> Result<T, RuntimeError> {
        let _t = self.turn(me)?;
        let depth = lock(&self.turn).depth;
        let run = |sql: String| self.with(me, |c| c.execute_batch(&sql).map_err(sql_err));
        let outer = depth == 1;
        // IMMEDIATE: 쓰기 잠금을 처음에 얻는다 — 도중에 다른 프로세스와 부딪혀 실패하는 일이 없다
        run(if outer { "BEGIN IMMEDIATE".into() } else { format!("SAVEPOINT s{depth}") })?;
        let undo = || {
            let sql = if outer { "ROLLBACK".to_string() } else { format!("ROLLBACK TO s{depth}; RELEASE s{depth}") };
            // 심각한 에러에서는 SQLite가 이미 되돌렸을 수 있다. 취소된 뒤에도 되돌리기는 해야 한다.
            if let Some(c) = lock(&self.conn).as_ref() {
                let _ = c.execute_batch(&sql);
            }
        };
        match f() {
            Ok(v) => {
                let done = run(if outer { "COMMIT".into() } else { format!("RELEASE s{depth}") });
                done.inspect_err(|_| undo())?;
                Ok(v)
            }
            Err(e) => {
                undo();
                Err(e)
            }
        }
    }
}

fn from_sql(v: ValueRef<'_>) -> Result<VmValue, RuntimeError> {
    Ok(match v {
        ValueRef::Null => VmValue::Nil,
        ValueRef::Integer(n) => VmValue::Int(n),
        ValueRef::Real(x) => VmValue::Float(x),
        ValueRef::Text(t) => VmValue::str(
            std::str::from_utf8(t)
                .map_err(|_| RuntimeError::no_span("UTF-8이 아닌 글이 들어 있음").with_kind(kind::VALUE))?,
        ),
        ValueRef::Blob(b) => VmValue::Bytes(Arc::new(b.to_vec())),
    })
}

fn bind_one(st: &mut Statement<'_>, i: usize, what: &str, v: &VmValue) -> Result<(), RuntimeError> {
    match v {
        VmValue::Nil => st.raw_bind_parameter(i, Null),
        VmValue::Bool(b) => st.raw_bind_parameter(i, *b),
        VmValue::Int(n) => st.raw_bind_parameter(i, *n),
        VmValue::Float(x) => st.raw_bind_parameter(i, *x),
        VmValue::Str(s) => st.raw_bind_parameter(i, s.as_str()),
        VmValue::Bytes(b) => st.raw_bind_parameter(i, b.as_slice()),
        other => {
            let hint = match other {
                VmValue::List(_) | VmValue::Map(_) => " (json_stringify로 글로 바꿔 넣을 수 있음)",
                _ => "",
            };
            return Err(arg_err(format!("{what} 값으로 {}은(는) 넣을 수 없음{hint}", other.type_name())));
        }
    }
    .map_err(sql_err)
}

/// 리스트는 `?`에 차례로, 맵은 `:이름`에 넣는다.
fn bind(st: &mut Statement<'_>, params: &VmValue) -> Result<(), RuntimeError> {
    let want = st.parameter_count();
    match params {
        VmValue::Nil if want == 0 => {}
        VmValue::Nil => return Err(sql_err(rusqlite::Error::InvalidParameterCount(0, want))),
        VmValue::List(items) => {
            if items.len() != want {
                return Err(sql_err(rusqlite::Error::InvalidParameterCount(items.len(), want)));
            }
            for (i, v) in items.iter().enumerate() {
                bind_one(st, i + 1, &format!("{}번째", i + 1), v)?;
            }
        }
        VmValue::Map(m) => {
            for i in 1..=want {
                let name = st.parameter_name(i).map(|n| n[1..].to_string());
                let Some(name) = name else {
                    return Err(arg_err("맵으로 값을 주려면 SQL의 자리를 :이름 으로 적어야 함"));
                };
                let v = m.get(&name).ok_or_else(|| arg_err(format!("SQL의 :{name}에 넣을 값이 맵에 없음")))?;
                bind_one(st, i, &format!(":{name}"), v)?;
            }
            let used =
                |k: &Key| [":", "@", "$"].iter().any(|p| matches!(st.parameter_index(&format!("{p}{k}")), Ok(Some(_))));
            if let Some(k) = m.keys().find(|k| !used(k)) {
                return Err(arg_err(format!("SQL에 :{k}이(가) 없음")));
            }
        }
        other => return Err(arg_err(format!("SQL에 넣을 값은 리스트나 맵이어야 함, {} 발견", other.type_name()))),
    }
    Ok(())
}
