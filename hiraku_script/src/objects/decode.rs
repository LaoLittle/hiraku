use super::{HeapSnapshot, ObjectId, Value};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use std::{collections::BTreeSet, fmt};

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Field {
    Objects,
    NextId,
    ReadOnly,
    #[serde(other)]
    Ignore,
}

#[derive(Default)]
struct Fields {
    objects: Option<Vec<(ObjectId, Value)>>,
    next_id: Option<u32>,
    read_only: Option<BTreeSet<ObjectId>>,
}

impl Fields {
    // Required-field errors and final construction do not occupy recursive frames.
    #[inline(never)]
    fn finish<E: de::Error>(self) -> Result<HeapSnapshot, E> {
        Ok(HeapSnapshot {
            objects: self.objects.ok_or_else(|| E::missing_field("objects"))?,
            next_id: self.next_id.ok_or_else(|| E::missing_field("next_id"))?,
            read_only: self
                .read_only
                .ok_or_else(|| E::missing_field("read_only"))?,
        })
    }
}

#[inline(never)]
fn read_field<'de, T: Deserialize<'de>, A: MapAccess<'de>>(
    field: &mut Option<T>,
    access: &mut A,
    name: &'static str,
) -> Result<(), A::Error> {
    if field.is_some() {
        return Err(de::Error::duplicate_field(name));
    }
    *field = Some(access.next_value()?);
    Ok(())
}

struct HeapVisitor;
impl<'de> Visitor<'de> for HeapVisitor {
    type Value = HeapSnapshot;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct HeapSnapshot")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<HeapSnapshot, A::Error> {
        let mut fields = Fields::default();
        while let Some(field) = access.next_key()? {
            match field {
                Field::Objects => read_field(&mut fields.objects, &mut access, "objects")?,
                Field::NextId => read_field(&mut fields.next_id, &mut access, "next_id")?,
                Field::ReadOnly => read_field(&mut fields.read_only, &mut access, "read_only")?,
                Field::Ignore => {
                    access.next_value::<de::IgnoredAny>()?;
                }
            }
        }
        fields.finish()
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<HeapSnapshot, A::Error> {
        Ok(HeapSnapshot {
            objects: access
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(0, &self))?,
            next_id: access
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(1, &self))?,
            read_only: access
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(2, &self))?,
        })
    }
}

impl<'de> Deserialize<'de> for HeapSnapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct(
            "HeapSnapshot",
            &["objects", "next_id", "read_only"],
            HeapVisitor,
        )
    }
}
