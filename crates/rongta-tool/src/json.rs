//! A small JSON writer for `--json`.
//!
//! The text is plain ASCII: every other character is written as `\uXXXX`.
//! Windows PowerShell 5.1 and `cmd` read the output of a program in the code
//! page of the console, which would garble a queue name such as "Küche".

use std::fmt::{self, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(i64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

/// An object from `"name" => value` pairs, in this order.
macro_rules! object {
    ($($name:literal => $value:expr),* $(,)?) => {
        $crate::json::Json::Object(vec![$(($name, $crate::json::Json::from($value))),*])
    };
}
pub(crate) use object;

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Json::Bool(value)
    }
}

macro_rules! from_integers {
    ($($t:ty)*) => {$(
        impl From<$t> for Json {
            fn from(value: $t) -> Self {
                // No count or time in this program comes near the limit.
                Json::Number(i64::try_from(value).unwrap_or(i64::MAX))
            }
        }
    )*};
}
from_integers!(u8 u16 u32 i32 i64 u64 usize);

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Json::Text(value.to_string())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Json::Text(value)
    }
}

impl From<&String> for Json {
    fn from(value: &String) -> Self {
        Json::Text(value.clone())
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(value: Option<T>) -> Self {
        value.map_or(Json::Null, Into::into)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(values: Vec<T>) -> Self {
        Json::List(values.into_iter().map(Into::into).collect())
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(value) => write!(f, "{value}"),
            Json::Number(value) => write!(f, "{value}"),
            Json::Text(text) => write_text(f, text),
            Json::List(values) => {
                f.write_char('[')?;
                for (i, value) in values.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    value.fmt(f)?;
                }
                f.write_char(']')
            }
            Json::Object(fields) => {
                f.write_char('{')?;
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write_text(f, name)?;
                    f.write_char(':')?;
                    value.fmt(f)?;
                }
                f.write_char('}')
            }
        }
    }
}

fn write_text(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    f.write_char('"')?;
    for c in text.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            ' '..='~' => f.write_char(c)?,
            // Characters outside the basic plane need two units.
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    write!(f, "\\u{unit:04x}")?;
                }
            }
        }
    }
    f.write_char('"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_nest_and_keep_their_order() {
        let document = object! {
            "b" => 1u32,
            "a" => vec!["x", "y"],
            "none" => None::<&str>,
            "deep" => object! { "on" => true, "list" => Vec::<Json>::new() },
            "low" => -5i32,
        };
        assert_eq!(
            document.to_string(),
            r#"{"b":1,"a":["x","y"],"none":null,"deep":{"on":true,"list":[]},"low":-5}"#
        );
    }

    #[test]
    fn text_is_escaped_to_ascii() {
        let text = "K\u{fc}che \"1\" C:\\x\n\r\t\u{0}\u{1b}\u{7f}\u{1f5a8}\u{2028}";
        assert_eq!(
            Json::from(text).to_string(),
            r#""K\u00fcche \"1\" C:\\x\n\r\t\u0000\u001b\u007f\ud83d\udda8\u2028""#
        );
    }
}
