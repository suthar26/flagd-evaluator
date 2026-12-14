//! Native Ruby bindings for flagd-evaluator, built with magnus. They follow the
//! "Wrapper API Contract" in ARCHITECTURE.md.

mod coerce;
mod convert;

use coerce::{coerce, ExpectedType};
use convert::{entries_to_ruby, hash_to_json, lookup, to_json, to_ruby};
use flagd_evaluator::limits::ContextSize;
use flagd_evaluator::{
    binary_result, get_current_time, operators, ErrorCode, EvaluationResult, ResolutionReason,
    UpdateStateResponse, ValidationMode,
};
use magnus::{
    function, method,
    prelude::*,
    scan_args::{get_kwargs, scan_args},
    value::LazyId,
    Error, RHash, RString, Ruby, Value,
};
use serde_json::{json, Map, Value as Json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

static VALUE: LazyId = LazyId::new("value");
static VARIANT: LazyId = LazyId::new("variant");
static REASON: LazyId = LazyId::new("reason");
static ERROR_CODE: LazyId = LazyId::new("error_code");
static ERROR_MESSAGE: LazyId = LazyId::new("error_message");
static FLAG_METADATA: LazyId = LazyId::new("flag_metadata");

/// What the host knows about the flags of the last accepted configuration.
#[derive(Default)]
struct Caches {
    /// Results of static and disabled flags, which do not read the context.
    pre_evaluated: HashMap<String, EvaluationResult>,
    /// The context keys a flag's rule reads; absent when they are unknown.
    required_context_keys: HashMap<String, Vec<String>>,
    flag_indices: HashMap<String, u32>,
}

struct State {
    core: flagd_evaluator::FlagEvaluator,
    caches: Arc<Caches>,
    flag_set_metadata: Map<String, Json>,
}

/// The state is `None` after `close`.
///
/// The GVL serializes access, but reading a context can run Ruby code (the first
/// conversion of a String from another encoding loads its converter), and another
/// thread can then run `update_state` or `close`. So no borrow is held while a
/// context is converted: see [`Self::with_core`].
#[magnus::wrap(class = "FlagdEvaluator::FlagEvaluator")]
struct FlagEvaluator(RefCell<Option<State>>);

/// A flag evaluation whose context has been read from Ruby.
enum Prepared {
    /// The result is known without the core's evaluation.
    Done(EvaluationResult),
    /// The keys the rule reads, with `$flagd`.
    Filtered(Json),
    /// The whole context; the core filters and enriches it.
    Full(Json),
}

fn closed_error(ruby: &Ruby) -> Error {
    Error::new(ruby.exception_runtime_error(), "evaluator is closed")
}

/// The core's FALLBACK (no variant: the caller's default applies) is reported
/// as DEFAULT, as in every other binding.
fn report_fallback_as_default(mut result: EvaluationResult) -> EvaluationResult {
    if result.reason == ResolutionReason::Fallback {
        result.reason = ResolutionReason::Default;
    }
    result
}

fn invalid_context(message: String) -> EvaluationResult {
    EvaluationResult::error(
        ErrorCode::InvalidContext,
        format!("Context cannot be converted to JSON: {message}"),
    )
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

impl Caches {
    fn new(response: &mut UpdateStateResponse) -> Self {
        Caches {
            pre_evaluated: response
                .pre_evaluated
                .take()
                .unwrap_or_default()
                .into_iter()
                .map(|(key, result)| (key, report_fallback_as_default(result)))
                .collect(),
            required_context_keys: response
                .required_context_keys
                .take()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            flag_indices: response
                .flag_indices
                .take()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }
    }

    /// Reads from the context what the flag needs: nothing for a static,
    /// disabled or unknown flag, else the keys its rule reads when they are
    /// known. A context that cannot be read is an INVALID_CONTEXT result.
    fn prepare(&self, ruby: &Ruby, flag_key: &str, context: RHash) -> Prepared {
        if let Some(result) = self.pre_evaluated.get(flag_key) {
            return Prepared::Done(result.clone());
        }
        if let Some(keys) = self.required_context_keys.get(flag_key) {
            return match filtered_context(ruby, flag_key, context, keys) {
                Ok(context) => Prepared::Filtered(context),
                Err(result) => Prepared::Done(*result),
            };
        }
        if !self.flag_indices.contains_key(flag_key) {
            // The core answers FLAG_NOT_FOUND, with the flag-set metadata.
            return Prepared::Full(json!({}));
        }
        // A caller's $flagd is left out: the core replaces it anyway.
        match hash_to_json(context, 1, Some("$flagd")) {
            Ok(context) => Prepared::Full(Json::Object(context)),
            Err(message) => Prepared::Done(invalid_context(message)),
        }
    }
}

/// Only the keys the flag's rule reads, plus `$flagd`. Measured against the
/// context limits before `$flagd` is added: the core does not measure an
/// enriched context again.
fn filtered_context(
    ruby: &Ruby,
    flag_key: &str,
    context: RHash,
    required_keys: &[String],
) -> Result<Json, Box<EvaluationResult>> {
    let mut filtered = Map::new();
    let mut size = ContextSize::new();
    for key in required_keys {
        // The evaluator's own $flagd (a user key like `$flagdUser` is read).
        if key == "$flagd" || key.starts_with("$flagd.") {
            continue;
        }
        let value = lookup(ruby, context, key)
            .map(|value| to_json(value, 2))
            .transpose()
            .map_err(|message| Box::new(invalid_context(message)))?;
        if let Some(value) = value {
            size.add_entry(key, &value);
            filtered.insert(key.clone(), value);
        }
    }
    size.finish(&filtered)
        .map_err(|message| Box::new(EvaluationResult::error(ErrorCode::InvalidContext, message)))?;
    filtered.insert(
        "$flagd".to_string(),
        json!({"flagKey": flag_key, "timestamp": get_current_time()}),
    );
    Ok(Json::Object(filtered))
}

impl Prepared {
    /// Calls the core. Runs no Ruby code.
    fn run(self, core: &flagd_evaluator::FlagEvaluator, flag_key: &str) -> EvaluationResult {
        report_fallback_as_default(match self {
            Prepared::Done(result) => result,
            Prepared::Filtered(context) => core.evaluate_flag_pre_enriched(flag_key, context),
            Prepared::Full(context) => core.evaluate_flag(flag_key, context),
        })
    }
}

/// Evaluates the flags in `batch` with one call into the core, the whole context
/// (JSON text) parsed once. `None` when the context was rejected: the flags must
/// then be evaluated one by one, as their filtered contexts can still be fine (a
/// bad value under a key no rule reads).
fn run_batch(
    core: &flagd_evaluator::FlagEvaluator,
    batch: &[(&String, u32)],
    context: &str,
) -> Option<Vec<EvaluationResult>> {
    let indices: Vec<u32> = batch.iter().map(|(_, index)| *index).collect();
    let outputs = core.evaluate_by_index_batch_bin(&indices, context, get_current_time() as i64);
    let table = core.variant_table();
    let results = outputs
        .iter()
        .zip(&indices)
        .map(|(output, index)| {
            binary_result::decode(
                output.code,
                output.message.as_deref(),
                table.get(*index as usize)?,
            )
        })
        .collect::<Option<Vec<_>>>()?;
    // The core's public API does not say that the context was rejected, but then
    // every flag has the same context error. Rules that all fail alike look the
    // same; evaluating those one by one gives the same results.
    let same_output = outputs
        .windows(2)
        .all(|w| w[0].code == w[1].code && w[0].message == w[1].message);
    let context_error = results.first().is_some_and(|result| {
        matches!(
            result.error_code,
            Some(ErrorCode::InvalidContext | ErrorCode::ParseError)
        )
    });
    if same_output && context_error {
        return None;
    }
    Some(
        results
            .into_iter()
            .map(report_fallback_as_default)
            .collect(),
    )
}

/// The result Hash: all six keys, always. `value` replaces the result's own.
fn result_hash(ruby: &Ruby, result: EvaluationResult, value: Value) -> Result<RHash, Error> {
    let hash = ruby.hash_new();
    hash.aset(*VALUE, value)?;
    hash.aset(*VARIANT, result.variant)?;
    hash.aset(*REASON, result.reason.as_str())?;
    hash.aset(*ERROR_CODE, result.error_code.as_ref().map(error_code_name))?;
    hash.aset(*ERROR_MESSAGE, result.error_message)?;
    let metadata = entries_to_ruby(ruby, result.flag_metadata.iter().flatten())?;
    hash.aset(*FLAG_METADATA, metadata)?;
    Ok(hash)
}

fn raw_result_hash(ruby: &Ruby, result: EvaluationResult) -> Result<RHash, Error> {
    let value = to_ruby(ruby, &result.value)?;
    result_hash(ruby, result, value)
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
        Ok(FlagEvaluator(RefCell::new(Some(State {
            core: flagd_evaluator::FlagEvaluator::new(mode),
            caches: Arc::default(),
            flag_set_metadata: Map::new(),
        }))))
    }

    fn caches(&self, ruby: &Ruby) -> Result<Arc<Caches>, Error> {
        match self.0.borrow().as_ref() {
            Some(state) => Ok(state.caches.clone()),
            None => Err(closed_error(ruby)),
        }
    }

    /// Runs `f` on the core, or returns `None` when the configuration is no
    /// longer the one `caches` describes (it was replaced while the context was
    /// read): the caller starts again. `f` must not run Ruby code.
    fn with_core<T>(
        &self,
        ruby: &Ruby,
        caches: &Arc<Caches>,
        f: impl FnOnce(&flagd_evaluator::FlagEvaluator) -> T,
    ) -> Result<Option<T>, Error> {
        match self.0.borrow().as_ref() {
            Some(state) if Arc::ptr_eq(&state.caches, caches) => Ok(Some(f(&state.core))),
            Some(_) => Ok(None),
            None => Err(closed_error(ruby)),
        }
    }

    fn evaluate_flag(
        &self,
        ruby: &Ruby,
        flag_key: &str,
        context: RHash,
    ) -> Result<EvaluationResult, Error> {
        loop {
            let caches = self.caches(ruby)?;
            let prepared = caches.prepare(ruby, flag_key, context);
            if let Some(result) =
                self.with_core(ruby, &caches, |core| prepared.run(core, flag_key))?
            {
                return Ok(result);
            }
        }
    }

    fn evaluate_typed(
        ruby: &Ruby,
        rb_self: &Self,
        flag_key: String,
        context: RHash,
        default: Value,
        expected: ExpectedType,
    ) -> Result<RHash, Error> {
        let mut result = coerce(rb_self.evaluate_flag(ruby, &flag_key, context)?, expected);
        // The default is returned as given: not converted, not checked.
        let value = if result.error_code.is_some() || result.value.is_null() {
            result.variant = None;
            default
        } else {
            to_ruby(ruby, &result.value)?
        };
        result_hash(ruby, result, value)
    }

    fn update_state(ruby: &Ruby, rb_self: &Self, config: RString) -> Result<RHash, Error> {
        // A String that is not valid UTF-8 is bad data, not misuse.
        let config = config.to_string();
        let mut response = {
            let mut guard = rb_self.0.borrow_mut();
            let state = guard.as_mut().ok_or_else(|| closed_error(ruby))?;
            match config {
                Ok(config) => {
                    let mut response = state.core.update_state_json_or_yaml(&config);
                    // After a rejected update the core keeps its state, and so do we.
                    if response.success {
                        state.caches = Arc::new(Caches::new(&mut response));
                        state.flag_set_metadata = response
                            .flag_set_metadata
                            .take()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|(key, _)| !key.starts_with('$'))
                            .collect();
                    }
                    response
                }
                Err(e) => UpdateStateResponse::rejected(e.to_string()),
            }
        };
        let mut changed_flags = match response.changed_flags.take() {
            Some(changed_flags) if response.success => changed_flags,
            _ => Vec::new(),
        };
        changed_flags.sort();
        let result = ruby.hash_new();
        result.aset(ruby.to_symbol("success"), response.success)?;
        result.aset(ruby.to_symbol("error"), response.error)?;
        result.aset(ruby.to_symbol("changed_flags"), changed_flags)?;
        Ok(result)
    }

    fn evaluate(
        ruby: &Ruby,
        rb_self: &Self,
        flag_key: String,
        context: RHash,
    ) -> Result<RHash, Error> {
        raw_result_hash(ruby, rb_self.evaluate_flag(ruby, &flag_key, context)?)
    }

    fn evaluate_all(ruby: &Ruby, rb_self: &Self, context: RHash) -> Result<RHash, Error> {
        let mut results = loop {
            let caches = rb_self.caches(ruby)?;
            let mut batch: Vec<(&String, u32)> = caches
                .flag_indices
                .iter()
                .filter(|(key, _)| !caches.pre_evaluated.contains_key(*key))
                .map(|(key, index)| (key, *index))
                .collect();
            batch.sort_by_key(|(_, index)| *index);

            let mut evaluated = Some(Vec::new());
            if !batch.is_empty() {
                let context = hash_to_json(context, 1, Some("$flagd")).ok();
                evaluated = match context.map(|context| Json::Object(context).to_string()) {
                    Some(text) => {
                        let run = |core: &_| run_batch(core, &batch, &text);
                        match rb_self.with_core(ruby, &caches, run)? {
                            Some(evaluated) => evaluated,
                            None => continue,
                        }
                    }
                    None => None,
                };
            }
            let evaluated = match evaluated {
                Some(evaluated) => evaluated,
                None => {
                    let prepared: Vec<Prepared> = batch
                        .iter()
                        .map(|(key, _)| caches.prepare(ruby, key, context))
                        .collect();
                    let run = |core: &_| {
                        let flags = prepared.into_iter().zip(&batch);
                        flags.map(|(p, (key, _))| p.run(core, key)).collect()
                    };
                    match rb_self.with_core(ruby, &caches, run)? {
                        Some(evaluated) => evaluated,
                        None => continue,
                    }
                }
            };
            let mut results: Vec<(String, EvaluationResult)> = caches
                .pre_evaluated
                .iter()
                .map(|(key, result)| (key.clone(), result.clone()))
                .collect();
            let keys = batch.iter().map(|(key, _)| (*key).clone());
            results.extend(keys.zip(evaluated));
            break results;
        };
        results.sort_by(|a, b| a.0.cmp(&b.0));
        let all = ruby.hash_new();
        for (key, result) in results {
            all.aset(ruby.str_new(&key), raw_result_hash(ruby, result)?)?;
        }
        Ok(all)
    }

    fn flag_set_metadata(ruby: &Ruby, rb_self: &Self) -> Result<RHash, Error> {
        let metadata = match rb_self.0.borrow().as_ref() {
            Some(state) => state.flag_set_metadata.clone(),
            None => return Err(closed_error(ruby)),
        };
        entries_to_ruby(ruby, &metadata)
    }

    fn close(&self) {
        self.0.borrow_mut().take();
    }
}

/// Defines the typed methods.
macro_rules! typed_methods {
    ($($name:ident => $expected:ident),* $(,)?) => {
        impl FlagEvaluator {
            $(fn $name(
                ruby: &Ruby,
                rb_self: &Self,
                flag_key: String,
                context: RHash,
                default: Value,
            ) -> Result<RHash, Error> {
                Self::evaluate_typed(
                    ruby, rb_self, flag_key, context, default, ExpectedType::$expected,
                )
            })*
        }
    };
}

typed_methods! {
    evaluate_boolean => Boolean,
    evaluate_string => String,
    evaluate_number => Number,
    evaluate_integer => Integer,
    evaluate_float => Float,
    evaluate_object => Object,
}

/// Evaluates a JSON Logic rule with the flagd operators against a context.
fn evaluate_targeting(ruby: &Ruby, targeting: RHash, context: RHash) -> Result<RHash, Error> {
    let to_text = |name: &str, hash: RHash| {
        hash_to_json(hash, 1, None)
            .map(|map| Json::Object(map).to_string())
            .map_err(|message| {
                Error::new(
                    ruby.exception_arg_error(),
                    format!("{name} cannot be converted to JSON: {message}"),
                )
            })
    };
    let targeting = to_text("targeting", targeting)?;
    let context = to_text("context", context)?;
    let (value, error) = match operators::create_evaluator().evaluate_json(&targeting, &context) {
        Ok(value) => (value, None),
        Err(e) => (Json::Null, Some(e.to_string())),
    };
    let result = ruby.hash_new();
    result.aset(ruby.to_symbol("success"), error.is_none())?;
    result.aset(ruby.to_symbol("result"), to_ruby(ruby, &value)?)?;
    result.aset(ruby.to_symbol("error"), error)?;
    Ok(result)
}

#[magnus::init(name = "flagd_evaluator")]
fn init(ruby: &Ruby) -> Result<(), Error> {
    let module = ruby.define_module("FlagdEvaluator")?;
    module.define_module_function("evaluate_targeting", function!(evaluate_targeting, 2))?;
    let class = module.define_class("FlagEvaluator", ruby.class_object())?;
    class.define_singleton_method("new", function!(FlagEvaluator::new, -1))?;
    class.define_method("update_state", method!(FlagEvaluator::update_state, 1))?;
    class.define_method("evaluate", method!(FlagEvaluator::evaluate, 2))?;
    class.define_method("evaluate_all", method!(FlagEvaluator::evaluate_all, 1))?;
    class.define_method(
        "evaluate_boolean",
        method!(FlagEvaluator::evaluate_boolean, 3),
    )?;
    class.define_method(
        "evaluate_string",
        method!(FlagEvaluator::evaluate_string, 3),
    )?;
    class.define_method(
        "evaluate_number",
        method!(FlagEvaluator::evaluate_number, 3),
    )?;
    class.define_method(
        "evaluate_integer",
        method!(FlagEvaluator::evaluate_integer, 3),
    )?;
    class.define_method("evaluate_float", method!(FlagEvaluator::evaluate_float, 3))?;
    class.define_method(
        "evaluate_object",
        method!(FlagEvaluator::evaluate_object, 3),
    )?;
    class.define_method(
        "flag_set_metadata",
        method!(FlagEvaluator::flag_set_metadata, 0),
    )?;
    class.define_method("close", method!(FlagEvaluator::close, 0))?;
    Ok(())
}
