//! CPU-only companion worker. The host bundles `hiraku-storage-worker` and the
//! SDK's `storage-worker.js` next to its page; no renderer or game starts here.
//! Snapshot inspection returns only identity metadata or a decode diagnostic.
mod client;
mod protocol;
pub(crate) use client::ReadLane;

use bevy::{asset::RenderAssetUsages, image::Image};
use js_sys::{Array, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};

use crate::storage::{EncodedSlotSave, PreparedExecution};
use protocol::{Job, PortableImage, Reply, Request, Response, VERSION};

pub(crate) async fn encode_preview(image: Image) -> Result<Vec<u8>, String> {
    match client::run(Job::Preview(PortableImage::from_image(image)?)).await? {
        Reply::Preview(png) => Ok(png),
        _ => Err("storage worker returned a non-thumbnail response".into()),
    }
}

pub(crate) async fn decode_thumbnail(png: Vec<u8>) -> Result<Image, String> {
    match client::run(Job::Decode(png)).await? {
        Reply::Image(image) => {
            let mut image = image.into_image()?;
            image.asset_usage = RenderAssetUsages::RENDER_WORLD;
            Ok(image)
        }
        _ => Err("storage worker returned a non-image response".into()),
    }
}

pub(crate) async fn inspect_index(bytes: Vec<u8>) -> Result<Result<crate::storage::SlotIndex, crate::storage::CachedIndexError>, String> {
    match client::run(Job::InspectIndex(bytes)).await? {
        Reply::Index(index) => Ok(index),
        _ => Err("storage worker returned a non-index response".into()),
    }
}

pub(crate) async fn inspect_snapshot(bytes: Vec<u8>, expected: &crate::storage::SaveSlotMetadata) -> Result<Option<String>, String> {
    match client::run(Job::ValidateSnapshot(bytes)).await? {
        Reply::SnapshotInspection(Ok((version, resume_script))) => Ok(expected.check_identity(version, &resume_script)
            .err().map(|error| error.to_string())),
        Reply::SnapshotInspection(Err(problem)) => Ok(Some(problem)),
        _ => Err("storage worker returned a non-validation response".into()),
    }
}

pub(crate) fn shutdown() { client::shutdown(); }

pub(crate) async fn encode_save(
    mut data: crate::state::SaveGameData,
    image: Option<Image>,
) -> Result<(EncodedSlotSave, Option<String>), String> {
    let (image, early_error) = match image.map(PortableImage::from_image).transpose() {
        Ok(image) => (image, None),
        Err(error) => (None, Some(error)),
    };
    let version = data.version;
    let resume_script = std::mem::take(&mut data.resume_script);
    let thumbnail = std::mem::take(&mut data.thumbnail_png);
    // Preserve the existing shared heap/history/replay tables before crossing
    // isolated WASM heaps, rather than serializing repeated history trees.
    let execution = PreparedExecution::from_save(data).map_err(|error| error.to_string())?;
    match client::run(Job::Save { version, resume_script, execution, thumbnail, image }).await? {
        Reply::Save { encoded, thumbnail_error } => Ok((encoded, early_error.or(thumbnail_error))),
        _ => Err("storage worker returned a non-save response".into()),
    }
}

fn process(job: Job) -> Result<Reply, String> {
    match job {
        Job::Preview(image) => crate::scene::save_preview::encode_thumbnail(image.into_image()?).map(Reply::Preview),
        Job::Decode(png) => crate::scene::save_preview::decode_thumbnail(&png)
            .and_then(PortableImage::from_image).map(Reply::Image),
        Job::InspectIndex(bytes) => Ok(Reply::Index(crate::storage::decode_index_record(&bytes))),
        Job::ValidateSnapshot(bytes) => Ok(Reply::SnapshotInspection(
            crate::storage::decode_save_data(&bytes).map(|data| (data.version, data.resume_script))
                .map_err(|error| error.to_string()),
        )),
        Job::Save { version, resume_script, execution, mut thumbnail, image } => {
            let mut thumbnail_error = None;
            if let Some(image) = image {
                match image.into_image().and_then(crate::scene::save_preview::encode_thumbnail) {
                    Ok(png) => thumbnail = png,
                    Err(error) => thumbnail_error = Some(error),
                }
            }
            let envelope = crate::proto::SaveGameData {
                version,
                resume_script,
                execution_payload: execution.encode().map_err(|error| error.to_string())?,
            };
            let snapshot = crate::storage::encode_save_record(&envelope)
                .map_err(|error| error.to_string())?;
            Ok(Reply::Save {
                encoded: EncodedSlotSave { version, resume_script: envelope.resume_script, snapshot, thumbnail },
                thumbnail_error,
            })
        }
    }
}

fn field(value: &JsValue, name: &str) -> Result<JsValue, JsValue> {
    Reflect::get(value, &name.into())
}

fn buffer(value: JsValue, transfer: &Array) -> Result<(), JsValue> {
    let bytes = value.dyn_into::<Uint8Array>()?;
    if bytes.byte_length() != 0 { transfer.push(&bytes.buffer()); }
    Ok(())
}

fn response_transfer(response: &Response, wire: &JsValue) -> Result<Array, JsValue> {
    let transfer = Array::new();
    if let Ok(reply) = &response.result {
        if matches!(reply, Reply::SnapshotInspection(_) | Reply::Index(_)) { return Ok(transfer); }
        let payload = field(&field(&field(wire, "result")?, "Ok")?, "payload")?;
        match reply {
            Reply::SnapshotInspection(_) | Reply::Index(_) => {}
            Reply::Preview(_) => buffer(payload, &transfer)?,
            Reply::Image(_) => buffer(field(&payload, "bytes")?, &transfer)?,
            Reply::Save { .. } => {
                let encoded = field(&payload, "encoded")?;
                buffer(field(&encoded, "snapshot")?, &transfer)?;
                buffer(field(&encoded, "thumbnail")?, &transfer)?;
            }
        }
    }
    Ok(transfer)
}

/// Initialize only a DedicatedWorkerGlobalScope, never a Window/Bevy app.
pub fn run() -> Result<(), JsValue> {
    let scope = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>()
        .map_err(|_| JsValue::from_str("storage worker requires a DedicatedWorkerGlobalScope"))?;
    let callback_scope = scope.clone();
    let callback = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let request: Request = match serde_wasm_bindgen::from_value(event.data()) {
            Ok(request) => request,
            Err(error) => wasm_bindgen::throw_str(&format!("invalid storage worker request: {error}")),
        };
        let result = if request.protocol == VERSION {
            process(request.job)
        } else {
            Err("incompatible storage worker protocol".into())
        };
        let response = Response { protocol: VERSION, id: request.id, result };
        let wire = serde_wasm_bindgen::to_value(&response).unwrap_or_else(|error| {
            wasm_bindgen::throw_str(&format!("failed to serialize storage worker response: {error}"))
        });
        let transfer = response_transfer(&response, &wire).unwrap_or_else(|error| wasm_bindgen::throw_val(error));
        callback_scope.post_message_with_transfer(&wire, &transfer).unwrap_or_else(|error| wasm_bindgen::throw_val(error));
    });
    scope.set_onmessage(Some(callback.as_ref().unchecked_ref()));
    callback.forget(); // One handler, owned by this worker's lifetime.
    let ready = js_sys::Object::new();
    Reflect::set(&ready, &"ready".into(), &JsValue::from_f64(f64::from(VERSION)))?;
    scope.post_message(&ready)?;
    Ok(())
}

