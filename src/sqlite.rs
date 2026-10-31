//! Read-only SQLite access shaped like `node:sqlite` (`DatabaseSync(path, { readOnly: true })`).
//! Rows come back as JSON objects: INTEGER/REAL -> number, TEXT -> string, NULL -> null, BLOB -> byte array.

use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde_json::{Map, Value};

pub fn open_ro(path: &str) -> Option<Connection> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    // node:sqlite has no busy timeout; a short one only turns transient SQLITE_BUSY failures into successful reads.
    let _ = c.busy_timeout(std::time::Duration::from_millis(1000));
    Some(c)
}

fn to_value(v: ValueRef) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::Array(b.iter().map(|x| Value::from(*x)).collect()),
    }
}

/// `db.prepare(sql).all(...params)`; Err when prepare or execution fails (the TS code catches these).
pub fn all(db: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Vec<Map<String, Value>>, String> {
    let mut stmt = db.prepare(sql).map_err(|e| e.to_string())?;
    let names: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
    let mut rows = stmt.query(params).map_err(|e| e.to_string())?;
    let mut out = vec![];
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let mut m = Map::new();
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), r.get_ref(i).map(to_value).unwrap_or(Value::Null));
        }
        out.push(m);
    }
    Ok(out)
}

/// `db.prepare(sql).get(...params)`
pub fn get(db: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Option<Map<String, Value>>, String> {
    Ok(all(db, sql, params)?.into_iter().next())
}

/// Column names of a table (`PRAGMA table_info`).
pub fn columns(db: &Connection, table: &str) -> Vec<String> {
    all(db, &format!("PRAGMA table_info({table})"), &[])
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect()
}
