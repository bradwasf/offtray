//! `serde` helpers that reproduce Zod's null/absent semantics exactly.
//!
//! | Zod                     | Rust field                                                     |
//! | ----------------------- | -------------------------------------------------------------- |
//! | `.nullable()`           | `Option<T>` + `deserialize_with = "wire::nullable"`: key required, `null` allowed, always serialized |
//! | `.optional()`           | `Option<T>` + `default, deserialize_with = "wire::present", skip_serializing_if = "Option::is_none"`: key may be absent, `null` rejected |
//! | `.nullable().optional()`| `Option<Option<T>>` + `default, deserialize_with = "wire::double_option", skip_serializing_if = "Option::is_none"` |
//! | `.default(x)`           | `#[serde(default = ...)]`, always serialized                    |
//!
//! Query-string fields additionally use [`query_bool`] (`"true"`/`"false"`
//! only, like the contract's `queryBool`) and [`query_uint`] (`z.coerce.number()`
//! restricted to plain decimal integers).

use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serializer};

/// `.nullable()`: the key must be present; `null` maps to `None`.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// `.optional()`: used with `#[serde(default)]`; a present key must hold a
/// value, `null` is rejected.
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// `.nullable().optional()` (or `.optional()` of a nullable field, as in
/// `.partial()`): absent is `None`, `null` is `Some(None)`.
#[allow(clippy::option_option)]
pub fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// The contract's `queryBool`: exactly the strings `"true"` and `"false"`.
/// Serializes back to the same strings so a serialized query re-parses.
pub mod query_bool {
    use super::{Deserialize, Deserializer, Serializer, de};

    #[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)]
    pub fn serialize<S: Serializer>(
        value: &Option<bool>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(true) => serializer.serialize_str("true"),
            Some(false) => serializer.serialize_str("false"),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<bool>, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err(de::Error::custom("expected \"true\" or \"false\"")),
        }
    }
}

/// `z.coerce.number().int()` for query strings: a JSON integer, or a string
/// of ASCII decimal digits. (Zod's `Number()` coercion also accepts
/// whitespace, exponents, hex and `""`; those are rejected here.)
pub fn query_uint<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    struct UintVisitor;

    impl Visitor<'_> for UintVisitor {
        type Value = u32;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a non-negative integer")
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u32, E> {
            u32::try_from(v).map_err(|_| E::custom("integer out of range"))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u32, E> {
            u32::try_from(v).map_err(|_| E::custom("integer out of range"))
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<u32, E> {
            if v.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&v) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                Ok(v as u32)
            } else {
                Err(E::custom("expected an integer"))
            }
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<u32, E> {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(E::custom("expected a decimal integer"));
            }
            v.parse::<u32>()
                .map_err(|_| E::custom("integer out of range"))
        }
    }

    deserializer.deserialize_any(UintVisitor)
}
