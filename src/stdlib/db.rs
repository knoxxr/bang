//! 빌트인: 내장 데이터베이스 (SQLite, `sqlite` 기능 — 구현은 crate::db)

use super::prelude::*;

#[cfg(feature = "sqlite")]
mod on {
    use super::*;
    use crate::db::Db;

    fn db_arg<'a>(name: &str, v: &'a VmValue, span: Span) -> Result<&'a Arc<Db>, RuntimeError> {
        match v {
            VmValue::Db(d) => Ok(d),
            other => {
                let msg = format!("{name}(): db_open이 돌려준 값이 필요함, {} 발견", other.type_name());
                Err(RuntimeError::new(msg, span).with_kind(kind::ARGUMENT))
            }
        }
    }

    /// 에러에 함수 이름과 위치를 붙인다.
    fn at(name: &str, span: Span) -> impl Fn(RuntimeError) -> RuntimeError + '_ {
        move |mut e| {
            if !e.fatal {
                e.message = format!("{name}(): {}", e.message);
                e.span = span;
            }
            e
        }
    }

    fn me(vm: &Vm) -> usize {
        vm as *const Vm as usize
    }

    pub(crate) fn open(_vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        let path = str_arg("db_open", &args[0], span)?;
        let readonly = super::readonly_option(args.get(1))
            .map_err(|m| RuntimeError::new(format!("db_open(): {m}"), span).with_kind(kind::ARGUMENT))?;
        let db = Db::open(path, readonly, crate::permissions::active()).map_err(|mut e| {
            e.message = format!("'{path}': {}", e.message);
            at("db_open", span)(e)
        })?;
        Ok(VmValue::Db(Arc::new(db)))
    }

    pub(crate) fn query(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        let db = db_arg("db_query", &args[0], span)?;
        let sql = str_arg("db_query", &args[1], span)?;
        let rows = db.query(me(vm), sql, args.get(2).unwrap_or(&VmValue::Nil)).map_err(at("db_query", span))?;
        Ok(VmValue::list(rows))
    }

    pub(crate) fn exec(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        let db = db_arg("db_exec", &args[0], span)?;
        let sql = str_arg("db_exec", &args[1], span)?;
        let (changes, id) = db.exec(me(vm), sql, args.get(2).unwrap_or(&VmValue::Nil)).map_err(at("db_exec", span))?;
        let mut m = OrderedMap::new();
        m.insert("changes", VmValue::Int(changes));
        m.insert("last_id", VmValue::Int(id));
        Ok(VmValue::map(m))
    }

    pub(crate) fn transaction(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        let db = db_arg("db_transaction", &args[0], span)?;
        let mut from_body = false;
        db.transaction(me(vm), || {
            let r = vm.call_value(&args[1], [], span);
            from_body = r.is_err();
            r
        })
        .map_err(|e| if from_body { e } else { at("db_transaction", span)(e) })
    }

    pub(crate) fn close(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
        db_arg("db_close", &args[0], span)?.close(me(vm)).map_err(at("db_close", span))?;
        Ok(VmValue::Nil)
    }
}

#[cfg(not(feature = "sqlite"))]
mod on {
    use super::*;

    macro_rules! off {
        ($($f:ident $name:literal),*) => {$(
            pub(crate) fn $f(_vm: &mut Vm, _args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
                Err(RuntimeError::new(concat!($name, "(): 이 bang은 SQLite 없이 빌드됨 (sqlite 기능 필요)"), span))
            }
        )*};
    }
    off!(open "db_open", query "db_query", exec "db_exec", transaction "db_transaction", close "db_close");
}

/// db_open의 둘째 인자 {readonly: true}. 권한 검사도 같은 해석을 쓴다.
pub(crate) fn readonly_option(v: Option<&VmValue>) -> Result<bool, String> {
    let m = match v {
        None | Some(VmValue::Nil) => return Ok(false),
        Some(VmValue::Map(m)) => m,
        Some(other) => return Err(format!("옵션은 Map이어야 함, {} 발견", other.type_name())),
    };
    let mut readonly = false;
    for (k, v) in m.iter() {
        match (k.to_string().as_str(), v) {
            ("readonly", VmValue::Bool(b)) => readonly = *b,
            ("readonly", v) => return Err(format!("readonly는 true나 false여야 함, {} 발견", v.type_name())),
            (k, _) => return Err(format!("알 수 없는 옵션 '{k}' (가능: readonly)")),
        }
    }
    Ok(readonly)
}

/// 161: db_open(경로[, {readonly}]) → Db. 파일이 없으면 만든다. ":memory:"면 메모리에만 둔다.
pub(crate) fn b_db_open(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    on::open(vm, args, span)
}

/// 162: db_query(db, sql[, 값들]) → 행 맵의 리스트
pub(crate) fn b_db_query(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    on::query(vm, args, span)
}

/// 163: db_exec(db, sql[, 값들]) → {changes, last_id}
pub(crate) fn b_db_exec(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    on::exec(vm, args, span)
}

/// 164: db_transaction(db, f) → f의 결과. f가 에러를 내면 모두 되돌린다.
pub(crate) fn b_db_transaction(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    on::transaction(vm, args, span)
}

/// 165: db_close(db)
pub(crate) fn b_db_close(vm: &mut Vm, args: Vec<VmValue>, span: Span) -> Result<VmValue, RuntimeError> {
    on::close(vm, args, span)
}
