//! JSON crosses the VM boundary as data. In particular, the bridge never
//! calls user-supplied getters, toJSON methods, or numeric coercions.

use std::collections::HashSet;

use rquickjs::function::Constructor;
use rquickjs::object::{Filter, Property};
use rquickjs::{Array, Atom, BigInt, Ctx, Function, Object, Value as JsValue};
use rustx_code_mode_protocol::{Diagnostic, FailureKind, MAX_DIAGNOSTIC_BYTES};
use serde_json::{Map, Number, Value};

const MAX_DEPTH: usize = 64;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
#[allow(clippy::cast_precision_loss)]
const MAX_SAFE_NUMBER: f64 = MAX_SAFE_INTEGER as f64;

pub(crate) struct JsCodec<'js> {
    object_prototype: Object<'js>,
    own_data: Function<'js>,
    bigint_decimal: Function<'js>,
    error: Constructor<'js>,
}

#[derive(Debug)]
pub(crate) enum ValueError {
    TooLarge,
    Invalid(&'static str),
    Vm(rquickjs::Error),
}

impl From<rquickjs::Error> for ValueError {
    fn from(error: rquickjs::Error) -> Self {
        Self::Vm(error)
    }
}

impl<'js> JsCodec<'js> {
    pub(crate) fn new(ctx: &Ctx<'js>) -> rquickjs::Result<Self> {
        Ok(Self {
            error: ctx.globals().get("Error")?,
            object_prototype: ctx.eval("Object.prototype")?,
            own_data: ctx.eval(
                "((descriptor, hasOwn) => (object, key) => {
                    const prop = descriptor(object, key);
                    return prop && hasOwn(prop, 'value') ? prop.value : undefined;
                })(Object.getOwnPropertyDescriptor, Object.hasOwn)",
            )?,
            bigint_decimal: ctx.eval(
                "(decimal => n => n >= -9223372036854775808n && n <= 18446744073709551615n
                    ? decimal(n) : undefined)(Function.prototype.call.bind(BigInt.prototype.toString))",
            )?,
        })
    }

    pub(crate) fn to_json(&self, value: &JsValue<'js>, limit: usize) -> Result<Value, ValueError> {
        self.encode(value, &mut Budget::new(limit), 0)
    }

    pub(crate) fn arguments(
        &self,
        values: &[JsValue<'js>],
        limit: usize,
    ) -> Result<Vec<Value>, ValueError> {
        // Repeated references to one large JS value still produce distinct
        // snapshots. Account for the entire argument list as one JSON array.
        let mut budget = Budget::new(limit);
        budget.charge(2 + values.len().saturating_sub(1))?;
        values
            .iter()
            .map(|value| self.encode(value, &mut budget, 0))
            .collect()
    }

    pub(crate) fn error(&self, code: &str, message: &str) -> rquickjs::Result<JsValue<'js>> {
        let error: Object = self.error.construct((message,))?;
        error.prop("code", data(code))?;
        Ok(error.into_value())
    }

    pub(crate) fn diagnose(
        &self,
        ctx: &Ctx<'js>,
        kind: FailureKind,
        error: &rquickjs::Error,
    ) -> Diagnostic {
        let message = if matches!(error, rquickjs::Error::Exception) {
            let thrown = ctx.catch();
            thrown
                .as_string()
                .cloned()
                .or_else(|| self.error_field(&thrown, "message"))
                .and_then(|string| string.to_cstring().ok())
                .map_or_else(
                    || format!("JavaScript threw a {}", thrown.type_of()),
                    |message| {
                        String::from_utf8_lossy(
                            &message.as_bytes()[..message.len().min(MAX_DIAGNOSTIC_BYTES)],
                        )
                        .into_owned()
                    },
                )
        } else {
            error.to_string()
        };
        let end = message.floor_char_boundary(MAX_DIAGNOSTIC_BYTES.min(message.len()));
        Diagnostic {
            kind,
            message: message[..end].to_owned(),
        }
    }

    pub(crate) fn console_argument(
        &self,
        value: &JsValue<'js>,
        limit: usize,
    ) -> Result<String, ValueError> {
        if value.is_undefined() {
            return Ok("undefined".into());
        }
        if value.is_error() && !value.is_proxy() {
            let message = self
                .error_field(value, "message")
                .map(|v| v.to_string())
                .transpose()?;
            return Ok(
                message.map_or_else(|| "Error".into(), |message| format!("Error: {message}"))
            );
        }
        Ok(match self.to_json(value, limit)? {
            Value::String(text) => text,
            other => other.to_string(),
        })
    }

    /// Read an own string data property without invoking any script hooks.
    fn error_field(&self, error: &JsValue<'js>, field: &str) -> Option<rquickjs::String<'js>> {
        if error.is_error() && !error.is_proxy() {
            let value: JsValue = self.own_data.call((error.clone(), field)).ok()?;
            return value.into_string();
        }
        None
    }

    fn encode(
        &self,
        value: &JsValue<'js>,
        budget: &mut Budget<'js>,
        depth: usize,
    ) -> Result<Value, ValueError> {
        if depth > MAX_DEPTH {
            return Err(ValueError::Invalid("JSON nesting exceeds 64 levels"));
        }
        if value.is_null() {
            budget.charge(4)?;
            return Ok(Value::Null);
        }
        if let Some(boolean) = value.as_bool() {
            budget.charge(if boolean { 4 } else { 5 })?;
            return Ok(Value::Bool(boolean));
        }
        if let Some(number) = value.as_number() {
            return budget.number(number_to_json(number)?);
        }
        if let Some(string) = value.as_string() {
            return budget.string(string.clone()).map(Value::String);
        }
        if value.is_big_int() {
            let decimal: Option<String> = self.bigint_decimal.call((value.clone(),))?;
            let number = decimal
                .and_then(|decimal| {
                    decimal
                        .parse::<i64>()
                        .map(Number::from)
                        .or_else(|_| decimal.parse::<u64>().map(Number::from))
                        .ok()
                })
                .ok_or(ValueError::Invalid("BigInt is outside the i64/u64 range"))?;
            return budget.number(number);
        }
        let Some(object) = value.as_object() else {
            return Err(ValueError::Invalid("value is not JSON data"));
        };
        if value.is_proxy() || value.is_function() || value.is_promise() {
            return Err(ValueError::Invalid(
                "proxies, functions and promises are not JSON data",
            ));
        }
        if !budget.ancestors.insert(object.clone()) {
            return Err(ValueError::Invalid("cyclic value is not JSON data"));
        }
        let result = if let Some(array) = value.as_array() {
            self.encode_array(array, budget, depth)
        } else {
            self.encode_object(object, budget, depth)
        };
        budget.ancestors.remove(object);
        result
    }

    fn encode_array(
        &self,
        array: &Array<'js>,
        budget: &mut Budget<'js>,
        depth: usize,
    ) -> Result<Value, ValueError> {
        let len = array.len();
        budget.charge(2 + len.saturating_sub(1))?;
        let object = array.as_object();
        if object.own_keys::<Atom>(enumerable_keys()).len() != len {
            return Err(ValueError::Invalid(
                "expected a dense array with only indexed data",
            ));
        }
        let mut result = Vec::new();
        for index in 0..len {
            let element: JsValue = self.own_data.call((object.clone(), index))?;
            result.push(self.encode(&element, budget, depth + 1)?);
        }
        Ok(Value::Array(result))
    }

    fn encode_object(
        &self,
        object: &Object<'js>,
        budget: &mut Budget<'js>,
        depth: usize,
    ) -> Result<Value, ValueError> {
        if object
            .get_prototype()
            .is_some_and(|p| p != self.object_prototype)
        {
            return Err(ValueError::Invalid("expected a plain object"));
        }
        budget.charge(2)?;
        let mut result = Map::new();
        for atom in object.own_keys::<Atom>(enumerable_keys()) {
            let key = atom?.to_value()?;
            let string = key
                .as_string()
                .ok_or(ValueError::Invalid("symbol property is not JSON data"))?;
            budget.charge(1 + usize::from(!result.is_empty()))?;
            let name = budget.string(string.clone())?;
            let property: JsValue = self.own_data.call((object.clone(), key))?;
            result.insert(name, self.encode(&property, budget, depth + 1)?);
        }
        Ok(Value::Object(result))
    }
}

fn enumerable_keys() -> Filter {
    Filter::new().string().symbol().enum_only()
}

#[allow(clippy::cast_possible_truncation)]
fn number_to_json(number: f64) -> Result<Number, ValueError> {
    if number.abs() > MAX_SAFE_NUMBER && number.fract() == 0.0 {
        return Err(ValueError::Invalid(
            "unsafe integer, use a BigInt for exact values",
        ));
    }
    if number.fract() == 0.0 && !(number == 0.0 && number.is_sign_negative()) {
        return Ok(Number::from(number as i64));
    }
    Number::from_f64(number).ok_or(ValueError::Invalid("non-finite number is not JSON data"))
}

struct Budget<'js> {
    remaining: usize,
    ancestors: HashSet<Object<'js>>,
}

impl Budget<'_> {
    fn new(limit: usize) -> Self {
        Self {
            remaining: limit,
            ancestors: HashSet::new(),
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), ValueError> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(ValueError::TooLarge)?;
        Ok(())
    }

    fn number(&mut self, number: Number) -> Result<Value, ValueError> {
        self.charge(number.to_string().len())?;
        Ok(Value::Number(number))
    }

    fn string(&mut self, string: rquickjs::String<'_>) -> Result<String, ValueError> {
        let bytes = string.to_cstring()?;
        self.charge(2 + bytes.len())?;
        let utf8 = bytes
            .validate()
            .map_err(|_| ValueError::Invalid("string contains an unpaired surrogate"))?;
        for byte in utf8.as_bytes() {
            self.charge(match byte {
                b'"' | b'\\' | b'\x08' | b'\t' | b'\n' | b'\x0c' | b'\r' => 1,
                0..=31 => 5,
                _ => 0,
            })?;
        }
        Ok(utf8.as_str().to_owned())
    }
}

pub(crate) fn to_js<'js>(
    ctx: &Ctx<'js>,
    value: Value,
    depth: usize,
) -> rquickjs::Result<JsValue<'js>> {
    if depth > MAX_DEPTH {
        return Err(rquickjs::Error::new_into_js_message(
            "JSON",
            "JS",
            "nesting exceeds 64 levels",
        ));
    }
    Ok(match value {
        Value::Null => JsValue::new_null(ctx.clone()),
        Value::Bool(value) => JsValue::new_bool(ctx.clone(), value),
        Value::Number(value) => return number_to_js(ctx, &value),
        Value::String(value) => rquickjs::String::from_str(ctx.clone(), &value)?.into_value(),
        Value::Array(values) => {
            let array = Array::new(ctx.clone())?;
            for (index, element) in (0_u32..).zip(values) {
                array
                    .as_object()
                    .prop(index, data(to_js(ctx, element, depth + 1)?))?;
            }
            array.into_value()
        }
        Value::Object(values) => {
            let object = Object::new(ctx.clone())?;
            for (key, element) in values {
                object.prop(key, data(to_js(ctx, element, depth + 1)?))?;
            }
            object.into_value()
        }
    })
}

fn data<T>(value: T) -> Property<T> {
    Property::from(value).enumerable().writable().configurable()
}

#[allow(clippy::cast_precision_loss)]
fn number_to_js<'js>(ctx: &Ctx<'js>, number: &Number) -> rquickjs::Result<JsValue<'js>> {
    if let Some(value) = number.as_i64() {
        if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
            return BigInt::from_i64(ctx.clone(), value).map(BigInt::into_value);
        }
        return Ok(JsValue::new_number(ctx.clone(), value as f64));
    }
    if let Some(value) = number.as_u64() {
        return BigInt::from_u64(ctx.clone(), value).map(BigInt::into_value);
    }
    let value = number
        .as_f64()
        .expect("serde_json numbers have a finite float projection");
    if value.abs() > MAX_SAFE_NUMBER && value.fract() == 0.0 {
        return Err(rquickjs::Error::new_into_js_message(
            "JSON",
            "JS",
            "unsafe floating-point integer",
        ));
    }
    Ok(JsValue::new_number(ctx.clone(), value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_counts_repeated_references_against_one_json_budget() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let codec = JsCodec::new(&ctx).unwrap();
            let query: JsValue = ctx.eval("({query:'abc'})").unwrap();
            let args = [query.clone(), query];
            let size = r#"[{"query":"abc"},{"query":"abc"}]"#.len();
            assert_eq!(codec.arguments(&args, size).unwrap().len(), 2);
            assert!(matches!(
                codec.arguments(&args, size - 1),
                Err(ValueError::TooLarge)
            ));
        });
    }
}
