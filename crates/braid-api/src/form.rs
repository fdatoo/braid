use schemars::JsonSchema;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{fmt, marker::PhantomData};

/// Wrap a named-field form object, including nested DTOs, to reject positional
/// arrays that Serde derives otherwise accept. Use `deny_unknown_fields` on
/// the wrapped type to also reject unknown keys.
#[derive(Serialize, JsonSchema)]
#[serde(transparent)]
pub struct FormObject<T>(
    /// The decoded object.
    pub T,
);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for FormObject<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = FormObject<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                // Preserve the original map so Serde sees duplicate keys.
                T::deserialize(MapAccessDeserializer::new(map)).map(FormObject)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}
