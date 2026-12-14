//! Native Ruby bindings for flagd-evaluator, built with magnus.

use flagd_evaluator::limits::{ContextSize, MAX_JSON_DEPTH};
use flagd_evaluator::{
    get_current_time, ErrorCode, EvaluationResult, ResolutionReason, ValidationMode,
};
use magnus::{
    function, method,
    prelude::*,
    r_hash::ForEach,
    scan_args::{get_kwargs, scan_args},
    value::{LazyId, Qfalse, Qnil, Qtrue},
    Error, Float, Integer, RArray, RHash, RModule, RString, Ruby, Symbol, Value,
};
use serde_json::{json, Map, Value as Json};
use std::cell::RefCell;
use std::collections::HashMap;

static VALUE: LazyId = LazyId::new("value");
static VARIANT: LazyId = LazyId::new("variant");
static REASON: LazyId = LazyId::new("reason");
static ERROR_CODE: LazyId = LazyId::new("error_code");
static ERROR_MESSAGE: LazyId = LazyId::new("error_message");
static FLAG_METADATA: LazyId = LazyId::new("flag_metadata");

/// The core evaluator and the caches built from the last accepted configuration.
struct State {
    inner: flagd_evaluator::FlagEvaluator,
    /// Results of static and disabled flags, which do not depend on the context.
    pre_evaluated: HashMap<String, EvaluationResult>,
    /// The only context keys converted for a flag, when they are known.
    required_context_keys: HashMap<String, Vec<String>>,
    flag_indices: HashMap<String, u32>,
}

/// magnus methods take `&self`; the GVL serializes the calls.
#[magnus::wrap(class = "FlagdEvaluator::FlagEvaluator")]
struct FlagEvaluator(RefCell<State>);

/// The core's FALLBACK (no variant: the caller's default applies) is reported
/// as DEFAULT, as in every other binding.
fn report_fallback_as_default(mut result: EvaluationResult) -> EvaluationResult {
    if result.reason == ResolutionReason::Fallback {
        result.reason = ResolutionReason::Default;
    }
    result
}

fn invalid_context(message: String) -> EvaluationResult {
    EvaluationResult::error(ErrorCode::InvalidContext, message)
}

fn error_code_name(code: &ErrorCode) -> &'static str {
    match code {
        ErrorCode::FlagNotFound => "FLAG_NOT_FOUND",
        ErrorCode::ParseError => "PARSE_ERROR",
        ErrorCode::TypeMismatch => "TYPE_MISMATCH",
        ErrorCode::General => "GENERAL",
        ErrorCode::InvalidContext => "INVALID_CONTEXT",
    }
}

/// A context value as JSON, or why it has no JSON form. Containers nest at most
/// `MAX_JSON_DEPTH` deep, the context itself being depth 1, so a cycle ends too.
fn to_json(value: Value, depth: usize) -> Result<Json, String> {
    if let Some(string) = RString::from_value(value) {
        return string
            .to_string()
            .map(Json::String)
            .map_err(|e| e.to_string());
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
        return hash_to_json(hash, depth);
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
    Err(format!("unsupported type {}", value.class()))
}

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "nesting deeper than {MAX_JSON_DEPTH} levels (or a cycle)"
        ));
    }
    Ok(())
}

fn hash_to_json(hash: RHash, depth: usize) -> Result<Json, String> {
    check_depth(depth)?;
    let mut map = Map::with_capacity(hash.len());
    let mut error = None;
    hash.foreach(|key: Value, value: Value| {
        match key_to_string(key).and_then(|key| Ok((key, to_json(value, depth + 1)?))) {
            Ok((key, value)) => {
                map.insert(key, value);
                Ok(ForEach::Continue)
            }
            Err(e) => {
                error = Some(e);
                Ok(ForEach::Stop)
            }
        }
    })
    .map_err(|e| e.to_string())?;
    match error {
        Some(e) => Err(e),
        None => Ok(Json::Object(map)),
    }
}

fn key_to_string(key: Value) -> Result<String, String> {
    if let Some(string) = RString::from_value(key) {
        return string.to_string().map_err(|e| e.to_string());
    }
    if let Some(symbol) = Symbol::from_value(key) {
        return symbol
            .name()
            .map(|name| name.into_owned())
            .map_err(|e| e.to_string());
    }
    Err("a hash key that is not a String or Symbol".to_string())
}

fn to_ruby(ruby: &Ruby, value: &Json) -> Result<Value, Error> {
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
                ruby.float_from_f64(number.as_f64().unwrap_or(f64::NAN))
                    .as_value()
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
        Json::Object(map) => {
            let hash = ruby.hash_new();
            for (key, value) in map {
                hash.aset(ruby.str_new(key), to_ruby(ruby, value)?)?;
            }
            hash.as_value()
        }
    })
}

/// Only the keys the flag's rule reads, plus `$flagd`. A key is looked up as a
/// String first, then as a Symbol.
fn filtered_context(
    ruby: &Ruby,
    flag_key: &str,
    context: RHash,
    required_keys: &[String],
) -> Result<Json, String> {
    let mut filtered = Map::new();
    let mut size = ContextSize::new();
    for key in required_keys {
        if key == "$flagd" || key.starts_with("$flagd.") {
            continue;
        }
        let found = context
            .get(ruby.str_new(key))
            .or_else(|| context.get(ruby.to_symbol(key)));
        if let Some(value) = found {
            let value = to_json(value, 2)?;
            size.add_entry(key, &value);
            filtered.insert(key.clone(), value);
        }
    }
    size.finish(&filtered)?;
    filtered.insert(
        "$flagd".to_string(),
        json!({"flagKey": flag_key, "timestamp": get_current_time()}),
    );
    Ok(Json::Object(filtered))
}

impl State {
    fn evaluate(&self, ruby: &Ruby, flag_key: &str, context: RHash) -> EvaluationResult {
        if let Some(result) = self.pre_evaluated.get(flag_key) {
            return result.clone();
        }
        let result =
            match self.required_context_keys.get(flag_key) {
                Some(keys) => filtered_context(ruby, flag_key, context, keys).map(|context| {
                    match self.flag_indices.get(flag_key) {
                        Some(index) => self.inner.evaluate_flag_by_index(*index, context),
                        None => self.inner.evaluate_flag_pre_enriched(flag_key, context),
                    }
                }),
                None => hash_to_json(context, 1)
                    .map(|context| self.inner.evaluate_flag(flag_key, context)),
            };
        report_fallback_as_default(result.unwrap_or_else(invalid_context))
    }
}

impl FlagEvaluator {
    /// `new(permissive: false)`: permissive validation accepts a configuration
    /// that breaks the schema.
    fn new(args: &[Value]) -> Result<Self, Error> {
        let args = scan_args::<(), (), (), (), RHash, ()>(args)?;
        let kwargs = get_kwargs::<_, (), (Option<bool>,), ()>(args.keywords, &[], &["permissive"])?;
        let mode = match kwargs.optional.0 {
            Some(true) => ValidationMode::Permissive,
            _ => ValidationMode::Strict,
        };
        Ok(FlagEvaluator(RefCell::new(State {
            inner: flagd_evaluator::FlagEvaluator::new(mode),
            pre_evaluated: HashMap::new(),
            required_context_keys: HashMap::new(),
            flag_indices: HashMap::new(),
        })))
    }

    /// Loads a JSON or YAML configuration. A rejected one does not raise: the
    /// loaded configuration and its caches keep serving.
    fn update_state(ruby: &Ruby, rb_self: &Self, config: String) -> Result<RHash, Error> {
        let mut state = rb_self.0.borrow_mut();
        let response = state.inner.update_state_json_or_yaml(&config);
        let mut changed_flags = Vec::new();
        if response.success {
            changed_flags = response.changed_flags.unwrap_or_default();
            state.pre_evaluated = response
                .pre_evaluated
                .unwrap_or_default()
                .into_iter()
                .map(|(key, result)| (key, report_fallback_as_default(result)))
                .collect();
            state.required_context_keys = response
                .required_context_keys
                .unwrap_or_default()
                .into_iter()
                .collect();
            state.flag_indices = response
                .flag_indices
                .unwrap_or_default()
                .into_iter()
                .collect();
        }
        let result = ruby.hash_new();
        result.aset(ruby.to_symbol("success"), response.success)?;
        result.aset(ruby.to_symbol("error"), response.error)?;
        result.aset(ruby.to_symbol("changed_flags"), changed_flags)?;
        Ok(result)
    }

    /// Evaluates a flag without checking the type of its value. `default` is
    /// the value on an error or when the flag resolves to no value.
    fn evaluate(
        ruby: &Ruby,
        rb_self: &Self,
        flag_key: String,
        context: RHash,
        default: Value,
    ) -> Result<RHash, Error> {
        let result = rb_self.0.borrow().evaluate(ruby, &flag_key, context);
        let use_default = result.error_code.is_some() || result.value.is_null();
        let (value, variant) = if use_default {
            (default, None)
        } else {
            (to_ruby(ruby, &result.value)?, result.variant)
        };
        let metadata = ruby.hash_new();
        for (key, value) in result.flag_metadata.iter().flatten() {
            metadata.aset(ruby.str_new(key), to_ruby(ruby, value)?)?;
        }
        let details = ruby.hash_new();
        details.aset(*VALUE, value)?;
        details.aset(*VARIANT, variant)?;
        details.aset(*REASON, result.reason.as_str())?;
        details.aset(*ERROR_CODE, result.error_code.as_ref().map(error_code_name))?;
        details.aset(*ERROR_MESSAGE, result.error_message)?;
        details.aset(*FLAG_METADATA, metadata)?;
        Ok(details)
    }
}

#[magnus::init(name = "flagd_evaluator")]
fn init(ruby: &Ruby) -> Result<(), Error> {
    let module: RModule = ruby.define_module("FlagdEvaluator")?;
    let class = module.define_class("FlagEvaluator", ruby.class_object())?;
    class.define_singleton_method("new", function!(FlagEvaluator::new, -1))?;
    class.define_method("update_state", method!(FlagEvaluator::update_state, 1))?;
    class.define_method("evaluate", method!(FlagEvaluator::evaluate, 3))?;
    Ok(())
}
