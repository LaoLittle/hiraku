use super::{
    HSON_ENUM_PAYLOAD_FIELD, HSON_ENUM_TOKEN, HSON_ENUM_TYPE_FIELD, HSON_ENUM_VARIANT_FIELD,
    HsonError, HsonMap, HsonValue,
};
use serde::{
    Serialize,
    ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    },
};

pub(super) fn serialize<T: Serialize + ?Sized>(
    value: &T,
    max_bytes: usize,
    max_depth: usize,
    max_values: usize,
) -> Result<HsonValue, HsonError> {
    let mut budget = Budget {
        bytes: max_bytes,
        values: max_values,
        max_depth,
    };
    value.serialize(HsonSerializer {
        budget: &mut budget,
        depth: 0,
        key: false,
    })
}

struct Budget {
    bytes: usize,
    values: usize,
    max_depth: usize,
}
impl Budget {
    fn bytes(&mut self, count: usize) -> Result<(), HsonError> {
        self.bytes = self
            .bytes
            .checked_sub(count)
            .ok_or_else(|| HsonError::new("document exceeds byte budget"))?;
        Ok(())
    }
    fn value(&mut self, depth: usize, text_bytes: usize) -> Result<(), HsonError> {
        self.children(1, depth)?;
        let bytes = text_bytes
            .checked_add(1)
            .ok_or_else(|| HsonError::new("document exceeds byte budget"))?;
        self.bytes(bytes)?;
        self.values -= 1;
        Ok(())
    }
    fn children(&self, count: usize, depth: usize) -> Result<(), HsonError> {
        if count != 0
            && depth
                > self
                    .max_depth
                    .min(crate::limits::serialization_depth_limit())
        {
            return Err(HsonError::new("nesting exceeds depth budget"));
        }
        if count > self.values {
            return Err(HsonError::new("document exceeds value budget"));
        }
        if count > self.bytes {
            return Err(HsonError::new("document exceeds byte budget"));
        }
        Ok(())
    }
}

struct HsonSerializer<'a> {
    budget: &'a mut Budget,
    depth: usize,
    key: bool,
}
impl HsonSerializer<'_> {
    fn scalar(&mut self, text_bytes: usize) -> Result<(), HsonError> {
        if self.key {
            self.budget.bytes(text_bytes)
        } else {
            self.budget.value(self.depth, text_bytes)
        }
    }
    fn container(&mut self, text_bytes: usize) -> Result<(), HsonError> {
        if self.key {
            return Err(HsonError::new(
                "HSON map keys must be strings or scalar values",
            ));
        }
        self.budget.value(self.depth, text_bytes)
    }
}
impl<'a> ser::Serializer for HsonSerializer<'a> {
    type Ok = HsonValue;
    type Error = HsonError;
    type SerializeSeq = ArraySerializer<'a>;
    type SerializeTuple = ArraySerializer<'a>;
    type SerializeTupleStruct = ArraySerializer<'a>;
    type SerializeTupleVariant = VariantArraySerializer<'a>;
    type SerializeMap = MapSerializer<'a>;
    type SerializeStruct = StructOrEnumSerializer<'a>;
    type SerializeStructVariant = VariantMapSerializer<'a>;

    fn serialize_bool(mut self, value: bool) -> Result<Self::Ok, Self::Error> {
        self.scalar(0)?;
        Ok(HsonValue::Bool(value))
    }
    fn serialize_i8(self, value: i8) -> Result<Self::Ok, Self::Error> {
        self.serialize_i64(value.into())
    }
    fn serialize_i16(self, value: i16) -> Result<Self::Ok, Self::Error> {
        self.serialize_i64(value.into())
    }
    fn serialize_i32(self, value: i32) -> Result<Self::Ok, Self::Error> {
        self.serialize_i64(value.into())
    }
    fn serialize_i64(mut self, value: i64) -> Result<Self::Ok, Self::Error> {
        self.scalar(0)?;
        Ok(HsonValue::Integer(value))
    }
    fn serialize_u8(self, value: u8) -> Result<Self::Ok, Self::Error> {
        self.serialize_u64(value.into())
    }
    fn serialize_u16(self, value: u16) -> Result<Self::Ok, Self::Error> {
        self.serialize_u64(value.into())
    }
    fn serialize_u32(self, value: u32) -> Result<Self::Ok, Self::Error> {
        self.serialize_u64(value.into())
    }
    fn serialize_u64(mut self, value: u64) -> Result<Self::Ok, Self::Error> {
        self.scalar(0)?;
        Ok(HsonValue::Unsigned(value))
    }
    fn serialize_f32(self, value: f32) -> Result<Self::Ok, Self::Error> {
        self.serialize_f64(value.into())
    }
    fn serialize_f64(mut self, value: f64) -> Result<Self::Ok, Self::Error> {
        if !value.is_finite() {
            return Err(HsonError::new("HSON numbers must be finite"));
        }
        self.scalar(0)?;
        Ok(HsonValue::Float(value))
    }
    fn serialize_char(self, value: char) -> Result<Self::Ok, Self::Error> {
        let mut bytes = [0; 4];
        self.serialize_str(value.encode_utf8(&mut bytes))
    }
    fn serialize_str(mut self, value: &str) -> Result<Self::Ok, Self::Error> {
        self.scalar(value.len())?;
        Ok(HsonValue::String(value.to_owned()))
    }
    fn serialize_bytes(mut self, value: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.container(0)?;
        self.budget.children(value.len(), self.depth + 1)?;
        self.budget.bytes(value.len())?;
        self.budget.values -= value.len();
        Ok(HsonValue::Array(
            value
                .iter()
                .map(|value| HsonValue::Unsigned(u64::from(*value)))
                .collect(),
        ))
    }
    fn serialize_none(mut self) -> Result<Self::Ok, Self::Error> {
        self.scalar(0)?;
        Ok(HsonValue::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
        self.serialize_unit()
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.serialize_str(variant)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        mut self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.container(variant.len())?;
        let value = value.serialize(HsonSerializer {
            budget: self.budget,
            depth: self.depth + 1,
            key: false,
        })?;
        Ok(HsonValue::Map(HsonMap::from([(variant.to_owned(), value)])))
    }
    fn serialize_seq(mut self, length: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.container(0)?;
        self.budget.children(length.unwrap_or(0), self.depth + 1)?;
        Ok(ArraySerializer {
            values: Vec::with_capacity(length.unwrap_or(0)),
            budget: self.budget,
            depth: self.depth + 1,
        })
    }
    fn collect_seq<I>(self, values: I) -> Result<Self::Ok, Self::Error>
    where
        I: IntoIterator,
        I::Item: Serialize,
    {
        let values = values.into_iter();
        let (lower, upper) = values.size_hint();
        let mut array = self.serialize_seq((upper == Some(lower)).then_some(lower))?;
        for value in values {
            array.values.push(value.serialize(HsonSerializer {
                budget: array.budget,
                depth: array.depth,
                key: false,
            })?);
        }
        Ok(HsonValue::Array(array.values))
    }
    fn serialize_tuple(self, length: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.serialize_seq(Some(length))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        length: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.serialize_seq(Some(length))
    }
    fn serialize_tuple_variant(
        mut self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.container(variant.len())?;
        self.budget.value(self.depth + 1, 0)?;
        self.budget.children(length, self.depth + 2)?;
        Ok(VariantArraySerializer {
            variant,
            values: Vec::with_capacity(length),
            budget: self.budget,
            depth: self.depth + 2,
        })
    }
    fn serialize_map(mut self, length: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.container(0)?;
        self.budget.children(length.unwrap_or(0), self.depth + 1)?;
        Ok(MapSerializer {
            map: HsonMap::new(),
            key: None,
            budget: self.budget,
            depth: self.depth + 1,
        })
    }
    fn collect_map<K, V, I>(self, entries: I) -> Result<Self::Ok, Self::Error>
    where
        K: Serialize,
        V: Serialize,
        I: IntoIterator<Item = (K, V)>,
    {
        let entries = entries.into_iter();
        let (lower, upper) = entries.size_hint();
        let mut map = self.serialize_map((upper == Some(lower)).then_some(lower))?;
        for (key, value) in entries {
            let key = map_key(&key, map.budget, map.depth)?;
            let value = value.serialize(HsonSerializer {
                budget: map.budget,
                depth: map.depth,
                key: false,
            })?;
            map.map.insert(key, value);
        }
        Ok(HsonValue::Map(map.map))
    }
    fn serialize_struct(
        mut self,
        name: &'static str,
        length: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        if name == HSON_ENUM_TOKEN {
            self.container(0)?;
            return Ok(StructOrEnumSerializer::Enum(EnumValueSerializer {
                type_name: None,
                variant: None,
                payload: None,
                budget: self.budget,
                depth: self.depth,
            }));
        }
        Ok(StructOrEnumSerializer::Map(self.serialize_map(Some(length))?))
    }
    fn serialize_struct_variant(
        mut self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.container(variant.len())?;
        self.budget.value(self.depth + 1, 0)?;
        self.budget.children(length, self.depth + 2)?;
        Ok(VariantMapSerializer {
            variant,
            map: HsonMap::new(),
            budget: self.budget,
            depth: self.depth + 2,
        })
    }
}

struct ArraySerializer<'a> {
    values: Vec<HsonValue>,
    budget: &'a mut Budget,
    depth: usize,
}
impl SerializeSeq for ArraySerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.values.push(value.serialize(HsonSerializer {
            budget: self.budget,
            depth: self.depth,
            key: false,
        })?);
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(HsonValue::Array(self.values))
    }
}
impl SerializeTuple for ArraySerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        SerializeSeq::end(self)
    }
}
impl SerializeTupleStruct for ArraySerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        SerializeSeq::end(self)
    }
}

struct VariantArraySerializer<'a> {
    variant: &'static str,
    values: Vec<HsonValue>,
    budget: &'a mut Budget,
    depth: usize,
}
impl SerializeTupleVariant for VariantArraySerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.values.push(value.serialize(HsonSerializer {
            budget: self.budget,
            depth: self.depth,
            key: false,
        })?);
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(HsonValue::Map(HsonMap::from([(
            self.variant.to_owned(),
            HsonValue::Array(self.values),
        )])))
    }
}

struct MapSerializer<'a> {
    map: HsonMap,
    key: Option<String>,
    budget: &'a mut Budget,
    depth: usize,
}
impl SerializeMap for MapSerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.key = Some(map_key(key, self.budget, self.depth)?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key = self
            .key
            .take()
            .ok_or_else(|| HsonError::new("map value serialized before key"))?;
        self.map.insert(
            key,
            value.serialize(HsonSerializer {
                budget: self.budget,
                depth: self.depth,
                key: false,
            })?,
        );
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(HsonValue::Map(self.map))
    }
}
enum StructOrEnumSerializer<'a> {
    Map(MapSerializer<'a>),
    Enum(EnumValueSerializer<'a>),
}

struct EnumValueSerializer<'a> {
    type_name: Option<Option<String>>,
    variant: Option<String>,
    payload: Option<Vec<HsonValue>>,
    budget: &'a mut Budget,
    depth: usize,
}

impl SerializeStruct for StructOrEnumSerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        match self {
            Self::Map(map) => SerializeStruct::serialize_field(map, key, value),
            Self::Enum(ev) => match key {
                HSON_ENUM_TYPE_FIELD => {
                    let type_name = value.serialize(EnumMetaStringSerializer { budget: ev.budget })?;
                    ev.type_name = Some(type_name);
                    Ok(())
                }
                HSON_ENUM_VARIANT_FIELD => {
                    let variant = value.serialize(EnumMetaStringSerializer { budget: ev.budget })?;
                    match variant {
                        Some(s) => {
                            ev.variant = Some(s);
                            Ok(())
                        }
                        None => Err(HsonError::new("invalid HsonValue::Enum variant")),
                    }
                }
                HSON_ENUM_PAYLOAD_FIELD => {
                    let items = value.serialize(EnumPayloadSerializer {
                        budget: ev.budget,
                        depth: ev.depth + 1,
                    })?;
                    ev.payload = Some(items);
                    Ok(())
                }
                _ => Err(HsonError::new("unexpected HsonValue::Enum field")),
            },
        }
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        match self {
            Self::Map(map) => SerializeStruct::end(map),
            Self::Enum(ev) => Ok(HsonValue::Enum {
                type_name: ev.type_name.flatten(),
                variant: ev
                    .variant
                    .ok_or_else(|| HsonError::new("missing HsonValue::Enum variant"))?,
                payload: ev.payload.unwrap_or_default(),
            }),
        }
    }
}

/// Private metadata serializer for `HsonValue::Enum` `type_name` and `variant` fields.
/// Accounts for string bytes without charging synthetic graph values or depth scopes (R2-P1-08).
struct EnumMetaStringSerializer<'a> {
    budget: &'a mut Budget,
}

impl ser::Serializer for EnumMetaStringSerializer<'_> {
    type Ok = Option<String>;
    type Error = HsonError;
    type SerializeSeq = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeTuple = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeTupleStruct = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeTupleVariant = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeMap = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeStruct = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeStructVariant = ser::Impossible<Self::Ok, Self::Error>;

    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Ok(None)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_str(self, value: &str) -> Result<Self::Ok, Self::Error> {
        self.budget.bytes(value.len())?;
        Ok(Some(value.to_owned()))
    }
    fn serialize_bool(self, _: bool) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_i8(self, _: i8) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_i16(self, _: i16) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_i32(self, _: i32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_i64(self, _: i64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_u8(self, _: u8) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_u16(self, _: u16) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_u32(self, _: u32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_u64(self, _: u64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_f32(self, _: f32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_f64(self, _: f64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_char(self, _: char) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Ok(None)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum metadata"))
    }
}

/// Private payload serializer for `HsonValue::Enum::payload`.
/// Charges only the actual payload elements at `enum_depth + 1` without an extra wrapper value (R2-P1-08).
struct EnumPayloadSerializer<'a> {
    budget: &'a mut Budget,
    depth: usize,
}

impl<'a> ser::Serializer for EnumPayloadSerializer<'a> {
    type Ok = Vec<HsonValue>;
    type Error = HsonError;
    type SerializeSeq = EnumPayloadSeqSerializer<'a>;
    type SerializeTuple = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeTupleStruct = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeTupleVariant = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeMap = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeStruct = ser::Impossible<Self::Ok, Self::Error>;
    type SerializeStructVariant = ser::Impossible<Self::Ok, Self::Error>;

    fn serialize_seq(self, length: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.budget.children(length.unwrap_or(0), self.depth)?;
        Ok(EnumPayloadSeqSerializer {
            values: Vec::with_capacity(length.unwrap_or(0)),
            budget: self.budget,
            depth: self.depth,
        })
    }
    fn collect_seq<I>(self, values: I) -> Result<Self::Ok, Self::Error>
    where
        I: IntoIterator,
        I::Item: Serialize,
    {
        let values = values.into_iter();
        let (lower, upper) = values.size_hint();
        let mut seq = self.serialize_seq((upper == Some(lower)).then_some(lower))?;
        for value in values {
            seq.values.push(value.serialize(HsonSerializer {
                budget: seq.budget,
                depth: seq.depth,
                key: false,
            })?);
        }
        Ok(seq.values)
    }
    fn serialize_bool(self, _: bool) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_i8(self, _: i8) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_i16(self, _: i16) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_i32(self, _: i32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_i64(self, _: i64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_u8(self, _: u8) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_u16(self, _: u16) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_u32(self, _: u32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_u64(self, _: u64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_f32(self, _: f32) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_f64(self, _: f64) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_char(self, _: char) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_str(self, _: &str) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Err(HsonError::new("invalid HsonValue::Enum payload"))
    }
}

struct EnumPayloadSeqSerializer<'a> {
    values: Vec<HsonValue>,
    budget: &'a mut Budget,
    depth: usize,
}

impl SerializeSeq for EnumPayloadSeqSerializer<'_> {
    type Ok = Vec<HsonValue>;
    type Error = HsonError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.values.push(value.serialize(HsonSerializer {
            budget: self.budget,
            depth: self.depth,
            key: false,
        })?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.values)
    }
}

impl SerializeStruct for MapSerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.budget.bytes(key.len())?;
        self.map.insert(
            key.to_owned(),
            value.serialize(HsonSerializer {
                budget: self.budget,
                depth: self.depth,
                key: false,
            })?,
        );
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(HsonValue::Map(self.map))
    }
}

struct VariantMapSerializer<'a> {
    variant: &'static str,
    map: HsonMap,
    budget: &'a mut Budget,
    depth: usize,
}
impl SerializeStructVariant for VariantMapSerializer<'_> {
    type Ok = HsonValue;
    type Error = HsonError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.budget.bytes(key.len())?;
        self.map.insert(
            key.to_owned(),
            value.serialize(HsonSerializer {
                budget: self.budget,
                depth: self.depth,
                key: false,
            })?,
        );
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(HsonValue::Map(HsonMap::from([(
            self.variant.to_owned(),
            HsonValue::Map(self.map),
        )])))
    }
}

fn map_key<T: Serialize + ?Sized>(
    key: &T,
    budget: &mut Budget,
    depth: usize,
) -> Result<String, HsonError> {
    let key = key.serialize(HsonSerializer {
        budget,
        depth,
        key: true,
    })?;
    let text = match key {
        HsonValue::String(value) => return Ok(value),
        HsonValue::Integer(value) => value.to_string(),
        HsonValue::Unsigned(value) => value.to_string(),
        HsonValue::Bool(value) => value.to_string(),
        _ => {
            return Err(HsonError::new(
                "HSON map keys must be strings or scalar values",
            ));
        }
    };
    budget.bytes(text.len())?;
    Ok(text)
}
