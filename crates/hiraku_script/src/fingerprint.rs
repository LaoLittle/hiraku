//! Content identities for executable layouts. These are compatibility checks,
//! not signatures authenticating an untrusted save file.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramFingerprint(pub String);

impl crate::Bytecode {
    /// Includes the bytecode ABI, source identity, native manifest identity,
    /// symbols, constants, signatures and register/instruction layout.
    pub fn fingerprint(&self) -> Result<ProgramFingerprint, crate::hson::HsonError> {
        fingerprint(&StandaloneCodeIdentity(self))
    }
}

struct StandaloneCodeIdentity<'a>(&'a crate::Bytecode);

impl Serialize for StandaloneCodeIdentity<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        // Preserve the exact pre-change 17-field Bytecode identity so additive
        // compiler schema metadata (`global_declarations`, `nominal_types`,
        // `nominal_type_symbols`) never invalidates existing checkpoints.
        let crate::Bytecode {
            debug, version, source_hash, builtin_manifest_hash, symbols,
            global_types, strings, globals, global_declarations: _, nominal_types: _,
            nominal_type_symbols: _, global_layout, global_slots, locals,
            local_count, shared_locals, register_count, instructions, functions,
            regions, callable_signatures: _, linked_callables: _, prepared_functions: _,
        } = self.0;
        let mut state = serializer.serialize_struct("Bytecode", 17)?;
        state.serialize_field("debug", debug)?;
        state.serialize_field("version", version)?;
        state.serialize_field("source_hash", source_hash)?;
        state.serialize_field("builtin_manifest_hash", builtin_manifest_hash)?;
        state.serialize_field("symbols", symbols)?;
        state.serialize_field("global_types", global_types)?;
        state.serialize_field("strings", strings)?;
        state.serialize_field("globals", globals)?;
        state.serialize_field("global_layout", global_layout)?;
        state.serialize_field("global_slots", global_slots)?;
        state.serialize_field("locals", locals)?;
        state.serialize_field("local_count", local_count)?;
        state.serialize_field("shared_locals", shared_locals)?;
        state.serialize_field("register_count", register_count)?;
        state.serialize_field("instructions", instructions)?;
        state.serialize_field("functions", functions)?;
        state.serialize_field("regions", regions)?;
        state.end()
    }
}

pub(crate) fn fingerprint(
    value: &impl Serialize,
) -> Result<ProgramFingerprint, crate::hson::HsonError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku/executable-layout/v2\0");
    value.serialize(HashSerializer { hasher: &mut hasher })?;
    Ok(ProgramFingerprint(hasher.finalize().to_hex().to_string()))
}

struct HashSerializer<'a> {
    hasher: &'a mut blake3::Hasher,
}

impl HashSerializer<'_> {
    fn tag(&mut self, tag: u8) {
        self.hasher.update(&[tag]);
    }
    fn bytes_with_len(&mut self, bytes: &[u8]) {
        self.hasher.update(&(bytes.len() as u64).to_le_bytes());
        self.hasher.update(bytes);
    }
    fn str_with_len(&mut self, text: &str) {
        self.bytes_with_len(text.as_bytes());
    }
}

impl<'a> serde::Serializer for HashSerializer<'a> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(mut self, v: bool) -> Result<(), Self::Error> {
        self.tag(0x01);
        self.tag(u8::from(v));
        Ok(())
    }
    fn serialize_i8(mut self, v: i8) -> Result<(), Self::Error> {
        self.tag(0x02);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_i16(mut self, v: i16) -> Result<(), Self::Error> {
        self.tag(0x03);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_i32(mut self, v: i32) -> Result<(), Self::Error> {
        self.tag(0x04);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_i64(mut self, v: i64) -> Result<(), Self::Error> {
        self.tag(0x05);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_i128(mut self, v: i128) -> Result<(), Self::Error> {
        self.tag(0x06);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_u8(mut self, v: u8) -> Result<(), Self::Error> {
        self.tag(0x07);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_u16(mut self, v: u16) -> Result<(), Self::Error> {
        self.tag(0x08);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_u32(mut self, v: u32) -> Result<(), Self::Error> {
        self.tag(0x09);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_u64(mut self, v: u64) -> Result<(), Self::Error> {
        self.tag(0x0A);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_u128(mut self, v: u128) -> Result<(), Self::Error> {
        self.tag(0x0B);
        self.hasher.update(&v.to_le_bytes());
        Ok(())
    }
    fn serialize_f32(mut self, v: f32) -> Result<(), Self::Error> {
        self.tag(0x0C);
        self.hasher.update(&v.to_bits().to_le_bytes());
        Ok(())
    }
    fn serialize_f64(mut self, v: f64) -> Result<(), Self::Error> {
        self.tag(0x0D);
        self.hasher.update(&v.to_bits().to_le_bytes());
        Ok(())
    }
    fn serialize_char(mut self, v: char) -> Result<(), Self::Error> {
        self.tag(0x0E);
        self.hasher.update(&u32::from(v).to_le_bytes());
        Ok(())
    }
    fn serialize_str(mut self, v: &str) -> Result<(), Self::Error> {
        self.tag(0x0F);
        self.str_with_len(v);
        Ok(())
    }
    fn serialize_bytes(mut self, v: &[u8]) -> Result<(), Self::Error> {
        self.tag(0x10);
        self.bytes_with_len(v);
        Ok(())
    }
    fn serialize_none(mut self) -> Result<(), Self::Error> {
        self.tag(0x11);
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(mut self, value: &T) -> Result<(), Self::Error> {
        self.tag(0x12);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn serialize_unit(mut self) -> Result<(), Self::Error> {
        self.tag(0x13);
        Ok(())
    }
    fn serialize_unit_struct(mut self, name: &'static str) -> Result<(), Self::Error> {
        self.tag(0x14);
        self.str_with_len(name);
        Ok(())
    }
    fn serialize_unit_variant(
        mut self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
    ) -> Result<(), Self::Error> {
        self.tag(0x15);
        self.str_with_len(name);
        self.hasher.update(&variant_index.to_le_bytes());
        self.str_with_len(variant);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        mut self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.tag(0x16);
        self.str_with_len(name);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        mut self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.tag(0x17);
        self.str_with_len(name);
        self.hasher.update(&variant_index.to_le_bytes());
        self.str_with_len(variant);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn serialize_seq(mut self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.tag(0x18);
        Ok(self)
    }
    fn serialize_tuple(mut self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.tag(0x19);
        self.hasher.update(&(len as u64).to_le_bytes());
        Ok(self)
    }
    fn serialize_tuple_struct(
        mut self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.tag(0x1A);
        self.str_with_len(name);
        self.hasher.update(&(len as u64).to_le_bytes());
        Ok(self)
    }
    fn serialize_tuple_variant(
        mut self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.tag(0x1B);
        self.str_with_len(name);
        self.hasher.update(&variant_index.to_le_bytes());
        self.str_with_len(variant);
        self.hasher.update(&(len as u64).to_le_bytes());
        Ok(self)
    }
    fn serialize_map(mut self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.tag(0x1C);
        Ok(self)
    }
    fn serialize_struct(
        mut self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        self.tag(0x1D);
        self.str_with_len(name);
        self.hasher.update(&(len as u64).to_le_bytes());
        Ok(self)
    }
    fn serialize_struct_variant(
        mut self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.tag(0x1E);
        self.str_with_len(name);
        self.hasher.update(&variant_index.to_le_bytes());
        self.str_with_len(variant);
        self.hasher.update(&(len as u64).to_le_bytes());
        Ok(self)
    }
}

impl serde::ser::SerializeSeq for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.tag(0xFE);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(mut self) -> Result<(), Self::Error> {
        self.tag(0xFF);
        Ok(())
    }
}

impl serde::ser::SerializeTuple for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl serde::ser::SerializeTupleStruct for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl serde::ser::SerializeTupleVariant for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl serde::ser::SerializeMap for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.tag(0xFC);
        key.serialize(HashSerializer { hasher: self.hasher })
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.tag(0xFD);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(mut self) -> Result<(), Self::Error> {
        self.tag(0xFF);
        Ok(())
    }
}

impl serde::ser::SerializeStruct for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.str_with_len(key);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl serde::ser::SerializeStructVariant for HashSerializer<'_> {
    type Ok = ();
    type Error = crate::hson::HsonError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.str_with_len(key);
        value.serialize(HashSerializer { hasher: self.hasher })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Hash every executable field and diagnostic detail, substituting only a
/// library's physical source path with its stable declared identity.
pub(crate) fn linked_fingerprint(
    code: &crate::Bytecode,
    calls: &std::collections::BTreeMap<crate::SymbolId, crate::LinkedFunction>,
    name: Option<&str>,
) -> Result<ProgramFingerprint, crate::hson::HsonError> {
    fingerprint(&(name, LinkedCodeIdentity { code, name }, calls))
}

pub(crate) type LinkedFingerprintJob<'a> = (
    &'a crate::Bytecode,
    &'a std::collections::BTreeMap<crate::SymbolId, crate::LinkedFunction>,
    Option<&'a str>,
);

/// Module identities are independent, and hashing every executable table
/// dominates link time for large projects. Results keep the job order.
pub(crate) fn linked_fingerprints(
    jobs: &[LinkedFingerprintJob<'_>],
) -> Vec<Result<ProgramFingerprint, crate::hson::HsonError>> {
    let run = |&(code, calls, name): &LinkedFingerprintJob<'_>| linked_fingerprint(code, calls, name);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(jobs.len());
        if workers > 1 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let mut results = Vec::new();
            results.resize_with(jobs.len(), || None);
            std::thread::scope(|scope| {
                let handles = (0..workers)
                    .map(|_| {
                        // Serde recursion over type metadata was sized against
                        // the main thread's stack.
                        std::thread::Builder::new()
                            .stack_size(8 * 1024 * 1024)
                            .spawn_scoped(scope, || {
                                let mut done = Vec::new();
                                loop {
                                    let index =
                                        next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    let Some(job) = jobs.get(index) else {
                                        return done;
                                    };
                                    done.push((index, run(job)));
                                }
                            })
                            .expect("spawn fingerprint worker")
                    })
                    .collect::<Vec<_>>();
                for handle in handles {
                    match handle.join() {
                        Ok(done) => {
                            for (index, result) in done {
                                results[index] = Some(result);
                            }
                        }
                        Err(panic) => std::panic::resume_unwind(panic),
                    }
                }
            });
            return results
                .into_iter()
                .map(|result| result.expect("every fingerprint job is claimed once"))
                .collect();
        }
    }
    jobs.iter().map(run).collect()
}

struct LinkedCodeIdentity<'a> {
    code: &'a crate::Bytecode,
    name: Option<&'a str>,
}

impl Serialize for LinkedCodeIdentity<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        // Exhaustive destructuring makes adding bytecode metadata require an
        // explicit fingerprint decision, without cloning any executable tables.
        // Additive compiler schema tables (`global_declarations`, `nominal_types`,
        // `nominal_type_symbols`) are excluded to keep existing v51 checkpoints
        // compatible with unchanged scripts.
        let crate::Bytecode {
            debug, version, source_hash, builtin_manifest_hash, symbols,
            global_types, strings, globals, global_declarations: _, nominal_types: _,
            nominal_type_symbols: _, global_layout, global_slots, locals,
            local_count, shared_locals, register_count, instructions, functions,
            regions, callable_signatures: _, linked_callables: _, prepared_functions: _,
        } = self.code;
        let crate::debug::DebugInfo {
            source, entry, functions: debug_functions, regions: debug_regions,
        } = debug.as_ref();
        let source = source.as_ref().map(|source| {
            let crate::debug::DebugSource { path, text } = source;
            (self.name.unwrap_or(path), text)
        });
        let mut state = serializer.serialize_struct("BytecodeIdentity", 17)?;
        state.serialize_field("debug", &(source, entry, debug_functions, debug_regions))?;
        state.serialize_field("version", version)?;
        state.serialize_field("source_hash", source_hash)?;
        state.serialize_field("builtin_manifest_hash", builtin_manifest_hash)?;
        state.serialize_field("symbols", symbols)?;
        state.serialize_field("global_types", global_types)?;
        state.serialize_field("strings", strings)?;
        state.serialize_field("globals", globals)?;
        state.serialize_field("global_layout", global_layout)?;
        state.serialize_field("global_slots", global_slots)?;
        state.serialize_field("locals", locals)?;
        state.serialize_field("local_count", local_count)?;
        state.serialize_field("shared_locals", shared_locals)?;
        state.serialize_field("register_count", register_count)?;
        state.serialize_field("instructions", instructions)?;
        state.serialize_field("functions", functions)?;
        state.serialize_field("regions", regions)?;
        state.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_identity_ignores_only_physical_source_path() {
        let manifest = crate::BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new());
        let mut code = crate::compile_with_manifest(
            &crate::parse_program("global let answer = 42").unwrap(), 7, &manifest,
        ).unwrap();
        std::sync::Arc::make_mut(&mut code.debug).source = Some(crate::debug::DebugSource {
            path: "old/library.hks".into(), text: "global let answer = 42".into(),
        });
        let calls = std::collections::BTreeMap::new();
        let library = linked_fingerprint(&code, &calls, Some("constants")).unwrap();
        let script = linked_fingerprint(&code, &calls, None).unwrap();
        std::sync::Arc::make_mut(&mut code.debug).source.as_mut().unwrap().path = "new/library.hks".into();
        assert_eq!(library, linked_fingerprint(&code, &calls, Some("constants")).unwrap());
        assert_ne!(script, linked_fingerprint(&code, &calls, None).unwrap());
        assert_ne!(library, linked_fingerprint(&code, &calls, Some("renamed")).unwrap());
        let mut changed = code.clone();
        changed.instructions.push(crate::Instruction::Halt);
        assert_ne!(library, linked_fingerprint(&changed, &calls, Some("constants")).unwrap());
        changed = code.clone();
        std::sync::Arc::make_mut(&mut changed.debug).source.as_mut().unwrap().text.push(' ');
        assert_ne!(library, linked_fingerprint(&changed, &calls, Some("constants")).unwrap());
        changed = code.clone();
        changed.source_hash += 1;
        assert_ne!(library, linked_fingerprint(&changed, &calls, Some("constants")).unwrap());
        changed = code;
        changed.shared_locals.push(false);
        assert_ne!(library, linked_fingerprint(&changed, &calls, Some("constants")).unwrap());
    }

    #[test]
    fn bytecode_version_and_program_fingerprint_preserve_v51_compatibility() {
        assert_eq!(crate::BYTECODE_VERSION, 33);
        let manifest = crate::BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new());
        let code = crate::compile_with_manifest(
            &crate::parse_program("global var answer = 42").unwrap(),
            7,
            &manifest,
        )
        .unwrap();
        assert_eq!(code.version, 33);
        assert!(!code.global_declarations.is_empty());

        let calls = std::collections::BTreeMap::new();
        let linked_before = linked_fingerprint(&code, &calls, None).unwrap();
        let standalone_before = code.fingerprint().unwrap();

        let mut stripped = code.clone();
        stripped.global_declarations.clear();
        stripped.nominal_types.clear();
        stripped.nominal_type_symbols.clear();

        assert_eq!(
            linked_before,
            linked_fingerprint(&stripped, &calls, None).unwrap()
        );
        assert_eq!(standalone_before, stripped.fingerprint().unwrap());

        // Additive metadata also deserializes cleanly when omitted (v51 format).
        let mut hson_val = crate::hson::to_value(&code).unwrap();
        if let crate::hson::HsonValue::Map(map) = &mut hson_val {
            map.shift_remove("global_declarations");
            map.shift_remove("nominal_types");
            map.shift_remove("nominal_type_symbols");
        }
        let legacy: crate::Bytecode = crate::hson::from_value(hson_val).unwrap();
        assert!(legacy.global_declarations.is_empty());
        assert!(legacy.nominal_types.is_empty());
        assert_eq!(
            linked_before,
            linked_fingerprint(&legacy, &calls, None).unwrap()
        );
    }
}
