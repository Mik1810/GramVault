//! Strict JSON reader: one pass that rejects duplicate keys, non-integer
//! numbers and anything over the structural budget, producing a `Value` for
//! typed decoding. serde_json alone keeps the last duplicate key silently.

use crate::{ProtocolError, limits::JsonBudget};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::fmt;

#[derive(Debug, Clone, Copy)]
enum Violation {
    TooDeep,
    StringTooLong,
    ArrayTooLong,
    TooManyKeys,
    DuplicateKey,
    NonInteger,
}

pub(crate) fn parse(bytes: &[u8], budget: &JsonBudget) -> Result<Value, ProtocolError> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(ProtocolError::ByteOrderMark);
    }
    let violation = Cell::new(None);
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let seed = Seed {
        budget,
        depth: 0,
        violation: &violation,
    };
    let result = seed
        .deserialize(&mut deserializer)
        .and_then(|value| deserializer.end().map(|()| value));
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(match violation.get() {
            Some(found) => violation_error(found, budget),
            None => ProtocolError::Syntax {
                line: error.line(),
                column: error.column(),
            },
        }),
    }
}

fn violation_error(found: Violation, budget: &JsonBudget) -> ProtocolError {
    match found {
        Violation::TooDeep => ProtocolError::TooDeep {
            limit: budget.max_depth,
        },
        Violation::StringTooLong => ProtocolError::StringTooLong {
            limit: budget.max_string_bytes,
        },
        Violation::ArrayTooLong => ProtocolError::ArrayTooLong {
            limit: budget.max_array_len,
        },
        Violation::TooManyKeys => ProtocolError::TooManyKeys {
            limit: budget.max_object_keys,
        },
        Violation::DuplicateKey => ProtocolError::DuplicateKey,
        Violation::NonInteger => ProtocolError::NonIntegerNumber,
    }
}

#[derive(Clone, Copy)]
struct Seed<'a> {
    budget: &'a JsonBudget,
    depth: usize,
    violation: &'a Cell<Option<Violation>>,
}

impl Seed<'_> {
    fn fail<E: de::Error>(&self, found: Violation) -> E {
        self.violation.set(Some(found));
        E::custom("strict JSON violation")
    }

    fn nested<E: de::Error>(self) -> Result<Self, E> {
        if self.depth + 1 > self.budget.max_depth {
            return Err(self.fail(Violation::TooDeep));
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }

    fn string<E: de::Error>(&self, text: &str) -> Result<(), E> {
        if text.len() > self.budget.max_string_bytes {
            return Err(self.fail(Violation::StringTooLong));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Value, E> {
        Err(self.fail(Violation::NonInteger))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        self.string(value)?;
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        self.string(&value)?;
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let child = self.nested()?;
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(child)? {
            if items.len() == self.budget.max_array_len {
                return Err(self.fail(Violation::ArrayTooLong));
            }
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let child = self.nested()?;
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            self.string(&key)?;
            if object.contains_key(&key) {
                return Err(self.fail(Violation::DuplicateKey));
            }
            if object.len() == self.budget.max_object_keys {
                return Err(self.fail(Violation::TooManyKeys));
            }
            let value = map.next_value_seed(child)?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: JsonBudget = JsonBudget {
        max_depth: 3,
        max_string_bytes: 8,
        max_array_len: 2,
        max_object_keys: 2,
    };

    fn check(text: &str) -> Result<Value, ProtocolError> {
        parse(text.as_bytes(), &BUDGET)
    }

    #[test]
    fn accepts_budgeted_documents() {
        assert!(check(r#"{"a":{"b":[1,-2]},"c":null}"#).is_ok());
        assert!(check(&format!("{{\"a\":{}}}", u64::MAX)).is_ok());
    }

    #[test]
    fn rejects_each_violation_with_a_stable_error() {
        assert_eq!(check(r#"{"a":1,"a":1}"#), Err(ProtocolError::DuplicateKey));
        assert_eq!(
            check(r#"{"a":{"a":1,"a":2}}"#),
            Err(ProtocolError::DuplicateKey)
        );
        assert_eq!(check(r#"{"a":1.0}"#), Err(ProtocolError::NonIntegerNumber));
        assert_eq!(check(r#"{"a":1e2}"#), Err(ProtocolError::NonIntegerNumber));
        assert_eq!(
            check(r#"{"a":18446744073709551616}"#),
            Err(ProtocolError::NonIntegerNumber)
        );
        assert_eq!(
            check(r#"{"a":{"b":{"c":{}}}}"#),
            Err(ProtocolError::TooDeep { limit: 3 })
        );
        assert_eq!(
            check(r#"{"a":"123456789"}"#),
            Err(ProtocolError::StringTooLong { limit: 8 })
        );
        assert_eq!(
            check(r#"{"123456789":1}"#),
            Err(ProtocolError::StringTooLong { limit: 8 })
        );
        assert_eq!(
            check(r#"{"a":[1,2,3]}"#),
            Err(ProtocolError::ArrayTooLong { limit: 2 })
        );
        assert_eq!(
            check(r#"{"a":1,"b":2,"c":3}"#),
            Err(ProtocolError::TooManyKeys { limit: 2 })
        );
    }

    #[test]
    fn rejects_bom_trailing_data_and_invalid_text() {
        assert_eq!(
            parse(b"\xEF\xBB\xBF{}", &BUDGET),
            Err(ProtocolError::ByteOrderMark)
        );
        assert!(matches!(check("{} {}"), Err(ProtocolError::Syntax { .. })));
        assert!(matches!(
            parse(b"{\"a\":\"\xff\"}", &BUDGET),
            Err(ProtocolError::Syntax { .. })
        ));
        assert!(matches!(
            check(r#"{"a":"\ud800"}"#),
            Err(ProtocolError::Syntax { .. })
        ));
    }
}
