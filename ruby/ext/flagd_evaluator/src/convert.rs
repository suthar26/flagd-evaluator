//! Conversion between Ruby values and JSON.

use flagd_evaluator::limits::MAX_JSON_DEPTH;
use magnus::{
    prelude::*,
    r_hash::ForEach,
    value::{Qfalse, Qnil, Qtrue},
    Error, Float, Integer, RArray, RHash, RString, Ruby, Symbol, Value,
};
use serde_json::{Map, Value as Json};

/// A Ruby value as JSON, or the reason it breaks the context rule every
/// binding applies:
///
/// - containers are `Hash` and `Array` (and their subclasses) only; hash keys
///   are `String` or `Symbol`;
/// - scalars are `nil`, `true`, `false`, `String` (convertible to UTF-8),
///   `Integer` in the range `[-2^63, 2^64)` and finite `Float`s;
/// - containers nest at most `MAX_JSON_DEPTH` deep, counting the context itself
///   as depth 1, as the core's `ContextSize` counts. A cycle hits the limit.
///
/// `serde_magnus` is not used: it has no depth limit.
pub fn to_json(value: Value, depth: usize) -> Result<Json, String> {
    if let Some(string) = RString::from_value(value) {
        return string_to_json(string).map(Json::String);
    }
    if let Some(integer) = Integer::from_value(value) {
        return integer
            .to_i64()
            .map(Json::from)
            .or_else(|_| integer.to_u64().map(Json::from))
            .map_err(|_| "an integer outside [-2^63, 2^64)".to_string());
    }
    if Qnil::from_value(value).is_some() {
        return Ok(Json::Null);
    }
    if Qtrue::from_value(value).is_some() {
        return Ok(Json::Bool(true));
    }
    if Qfalse::from_value(value).is_some() {
        return Ok(Json::Bool(false));
    }
    if let Some(float) = Float::from_value(value) {
        return serde_json::Number::from_f64(float.to_f64())
            .map(Json::Number)
            .ok_or_else(|| "a float that is not finite (NaN or Infinity)".to_string());
    }
    if let Some(hash) = RHash::from_value(value) {
        return hash_to_json(hash, depth, None).map(Json::Object);
    }
    if let Some(array) = RArray::from_value(value) {
        check_depth(depth)?;
        let mut items = Vec::with_capacity(array.len());
        for i in 0..array.len() {
            let item: Value = array.entry(i as isize).map_err(|e| e.to_string())?;
            items.push(to_json(item, depth + 1)?);
        }
        return Ok(Json::Array(items));
    }
    // SAFETY: the name is copied before anything else can run.
    let class = unsafe { value.classname() }.into_owned();
    Err(format!("unsupported type {class}"))
}

/// The entries of a hash at `depth`, under the rule of [`to_json`], without the
/// key `skip`. When a key is there as a String and as a Symbol, the String wins.
pub fn hash_to_json(
    hash: RHash,
    depth: usize,
    skip: Option<&str>,
) -> Result<Map<String, Json>, String> {
    check_depth(depth)?;
    let mut map = Map::new();
    let mut error = None;
    hash.foreach(|key: Value, value: Value| {
        Ok(match insert(&mut map, key, value, depth, skip) {
            Ok(()) => ForEach::Continue,
            Err(e) => {
                error = Some(e);
                ForEach::Stop
            }
        })
    })
    .map_err(|e| e.to_string())?;
    match error {
        Some(e) => Err(e),
        None => Ok(map),
    }
}

fn insert(
    map: &mut Map<String, Json>,
    key: Value,
    value: Value,
    depth: usize,
    skip: Option<&str>,
) -> Result<(), String> {
    let (key, is_symbol) = if let Some(string) = RString::from_value(key) {
        (string_to_json(string)?, false)
    } else if let Some(symbol) = Symbol::from_value(key) {
        let name = symbol.name().map_err(|e| e.to_string())?;
        (name.into_owned(), true)
    } else {
        return Err("a hash key that is not a String or Symbol".to_string());
    };
    if skip == Some(key.as_str()) {
        return Ok(());
    }
    let value = to_json(value, depth + 1)?;
    if is_symbol && map.contains_key(&key) {
        return Ok(());
    }
    map.insert(key, value);
    Ok(())
}

fn string_to_json(string: RString) -> Result<String, String> {
    string
        .to_string()
        .map_err(|_| "a string that is not valid UTF-8".to_string())
}

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "nesting deeper than {MAX_JSON_DEPTH} levels (or a cycle)"
        ));
    }
    Ok(())
}

/// The value of `key`, as a String key or else as a Symbol key. Looking up a
/// String or a Symbol calls no method of the hash's own keys, so it cannot raise.
pub fn lookup(ruby: &Ruby, hash: RHash, key: &str) -> Option<Value> {
    hash.get(ruby.str_new(key))
        .or_else(|| hash.get(ruby.to_symbol(key)))
}

pub fn to_ruby(ruby: &Ruby, value: &Json) -> Result<Value, Error> {
    Ok(match value {
        Json::Null => ruby.qnil().as_value(),
        Json::Bool(true) => ruby.qtrue().as_value(),
        Json::Bool(false) => ruby.qfalse().as_value(),
        Json::Number(number) => {
            if let Some(i) = number.as_i64() {
                ruby.integer_from_i64(i).as_value()
            } else if let Some(u) = number.as_u64() {
                ruby.integer_from_u64(u).as_value()
            } else {
                let float = number.as_f64().unwrap_or(f64::NAN);
                ruby.float_from_f64(float).as_value()
            }
        }
        Json::String(string) => ruby.str_new(string).as_value(),
        Json::Array(items) => {
            let array = ruby.ary_new_capa(items.len());
            for item in items {
                array.push(to_ruby(ruby, item)?)?;
            }
            array.as_value()
        }
        Json::Object(map) => entries_to_ruby(ruby, map)?.as_value(),
    })
}

/// A new Hash with String keys.
pub fn entries_to_ruby<'a>(
    ruby: &Ruby,
    entries: impl IntoIterator<Item = (&'a String, &'a Json)>,
) -> Result<RHash, Error> {
    let hash = ruby.hash_new();
    for (key, value) in entries {
        hash.aset(ruby.str_new(key), to_ruby(ruby, value)?)?;
    }
    Ok(hash)
}
