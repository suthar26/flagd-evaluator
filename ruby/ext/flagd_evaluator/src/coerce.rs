//! The coercion rule of the typed methods (ARCHITECTURE.md, "Coercion rule").

use flagd_evaluator::{as_lossless_i64, ErrorCode, EvaluationResult, ResolutionReason};
use serde_json::{Number, Value as Json};

/// The type a typed method asks for: the types of the OpenFeature Ruby SDK.
#[derive(Clone, Copy, PartialEq)]
pub enum ExpectedType {
    Boolean,
    String,
    /// Any number, as it is in the configuration (an Integer or a Float).
    Number,
    Integer,
    Float,
    Object,
}

impl ExpectedType {
    fn name(self) -> &'static str {
        match self {
            ExpectedType::Boolean => "boolean",
            ExpectedType::String => "string",
            ExpectedType::Number => "number",
            ExpectedType::Integer => "integer",
            ExpectedType::Float => "float",
            ExpectedType::Object => "object",
        }
    }
}

fn json_type_name(value: &Json) -> &'static str {
    match value {
        Json::Null => "null",
        Json::Bool(_) => "boolean",
        Json::Number(n) if n.is_f64() => "float",
        Json::Number(_) => "integer",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}

/// A result with an error code or without a value is returned as is; a value of
/// the requested type is converted (integer: losslessly; float: an integer
/// becomes a float); any other value is a TYPE_MISMATCH that keeps the flag's
/// metadata.
pub fn coerce(mut result: EvaluationResult, expected: ExpectedType) -> EvaluationResult {
    if result.error_code.is_some() || result.value.is_null() {
        return result;
    }
    let value = &result.value;
    let converted = match expected {
        ExpectedType::Boolean if value.is_boolean() => return result,
        ExpectedType::String if value.is_string() => return result,
        ExpectedType::Number if value.is_number() => return result,
        ExpectedType::Object if value.is_object() => return result,
        ExpectedType::Integer => as_lossless_i64(value).map(Json::from),
        ExpectedType::Float => value.as_f64().and_then(Number::from_f64).map(Json::Number),
        _ => None,
    };
    if let Some(converted) = converted {
        result.value = converted;
        return result;
    }
    let message = if expected == ExpectedType::Integer && value.is_number() {
        format!(
            "Flag value has incorrect type. Expected integer, got {value} (not an integer in the i64 range)"
        )
    } else {
        format!(
            "Flag value has incorrect type. Expected {}, got {}",
            expected.name(),
            json_type_name(value)
        )
    };
    EvaluationResult {
        value: Json::Null,
        variant: None,
        reason: ResolutionReason::Error,
        error_code: Some(ErrorCode::TypeMismatch),
        error_message: Some(message),
        flag_metadata: result.flag_metadata,
    }
}
