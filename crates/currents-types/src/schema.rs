//! JSON Schema generated from the same field/variant declarations as Rust DTOs.
use serde_json::{Value, json};
pub fn required<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    T::deserialize(d)
}
pub trait Schema {
    fn schema() -> Value;
}
impl Schema for String {
    fn schema() -> Value {
        json!({"type":"string","maxLength":1048576})
    }
}
impl Schema for bool {
    fn schema() -> Value {
        json!({"type":"boolean"})
    }
}
impl Schema for u8 {
    fn schema() -> Value {
        json!({"type":"integer","minimum":0,"maximum":255})
    }
}
impl Schema for u32 {
    fn schema() -> Value {
        json!({"type":"integer","minimum":0,"maximum":4294967295u64})
    }
}
impl<T: Schema> Schema for Box<T> {
    fn schema() -> Value {
        T::schema()
    }
}
impl<T: Schema> Schema for Vec<T> {
    fn schema() -> Value {
        json!({"type":"array","items":T::schema(),"maxItems":16384})
    }
}
impl<T: Schema> Schema for Option<T> {
    fn schema() -> Value {
        json!({"anyOf":[T::schema(),{"type":"null"}]})
    }
}
// Parts of the schema of a hand-written enum that serde tags with `kind`
// and `value`, for an enum that mixes variants with and without a value.
/// A variant that holds `value`.
pub(crate) fn variant(kind: &str, value: Value) -> Value {
    json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":kind},"value":value}})
}
/// A variant that holds nothing, which serializes as its `kind` alone.
pub(crate) fn bare(kind: &str) -> Value {
    json!({"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":kind}}})
}
/// A struct variant's value: an object that requires each of `fields`.
pub(crate) fn fields(fields: &[(&str, Value)]) -> Value {
    let required: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
    let properties: serde_json::Map<String, Value> = fields
        .iter()
        .map(|(name, schema)| ((*name).to_owned(), schema.clone()))
        .collect();
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties})
}
#[macro_export]
macro_rules! dto { ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
 #[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
 #[serde(deny_unknown_fields)]
 pub struct $name {$(#[serde(deserialize_with="currents_types::schema::required")] pub $field:$ty),*}
 impl $crate::schema::Schema for $name {fn schema()->serde_json::Value{serde_json::json!({"type":"object","additionalProperties":false,"required":[$(stringify!($field)),*],"properties":{$(stringify!($field):<$ty as $crate::schema::Schema>::schema()),*}})}}
 impl $crate::walk::Walk for $name {fn walk(&self, walker: &mut dyn $crate::walk::Walker) {$( $crate::walk::Walk::walk(&self.$field, &mut *walker); )* let _ = walker;}}
}; }
#[macro_export]
macro_rules! choices { ($name:ident { $($variant:ident),* $(,)? }) => {
 #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
 pub enum $name {$($variant),*}
 impl $crate::schema::Schema for $name {fn schema()->serde_json::Value{serde_json::json!({"type":"string","enum":[$(stringify!($variant)),*]})}}
 impl $crate::walk::Walk for $name {fn walk(&self, _: &mut dyn $crate::walk::Walker) {}}
 impl $name {
  /// The variant's name, which is how it serializes.
  pub fn name(self) -> &'static str {match self {$( Self::$variant => stringify!($variant) ),*}}
 }
}; }
/// A closed set of snake-case codes, such as a query's reason codes. Each
/// variant serializes as its code, and values order by code.
#[macro_export]
macro_rules! codes { ($name:ident { $($variant:ident = $code:literal),* $(,)? }) => {
 #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
 pub enum $name {$(#[serde(rename = $code)] $variant),*}
 impl $crate::schema::Schema for $name {fn schema()->serde_json::Value{serde_json::json!({"type":"string","enum":[$($code),*]})}}
 impl $crate::walk::Walk for $name {fn walk(&self, _: &mut dyn $crate::walk::Walker) {}}
 impl $name {
  /// The value's code, which is how it serializes.
  pub fn code(self) -> &'static str {match self {$( Self::$variant => $code ),*}}
 }
 impl PartialOrd for $name {fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {Some(self.cmp(other))}}
 impl Ord for $name {fn cmp(&self, other: &Self) -> std::cmp::Ordering {self.code().cmp(other.code())}}
}; }
#[macro_export]
macro_rules! tagged { ($name:ident { $($variant:ident($ty:ty)),* $(,)? }) => {
 #[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
 #[serde(tag="kind",content="value",deny_unknown_fields)]
 pub enum $name {$($variant($ty)),*}
 // Each variant's schema is its own `json!` call. One call over every
 // variant nests a macro level per variant and passes the recursion limit.
 impl $crate::schema::Schema for $name {fn schema()->serde_json::Value{serde_json::json!({"oneOf":serde_json::Value::Array(vec![$( serde_json::json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":stringify!($variant)},"value":<$ty as $crate::schema::Schema>::schema()}})),*])})}}
 impl $crate::walk::Walk for $name {fn walk(&self, walker: &mut dyn $crate::walk::Walker) {match self {$( Self::$variant(value) => $crate::walk::Walk::walk(value, walker) ),*}}}
 impl $name {
  /// The variant's name, which its serialized `kind` tag carries.
  pub fn kind(&self) -> &'static str {match self {$( Self::$variant(_) => stringify!($variant) ),*}}
 }
}; }
