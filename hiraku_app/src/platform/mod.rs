#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod wasm;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::*;
#[cfg(target_arch = "wasm32")]
pub(crate) use wasm::*;
pub(crate) mod redraw;
mod deadline;
pub(crate) mod exit;
pub(crate) mod ios_bridge;
#[cfg(target_os = "ios")]
pub mod ios;
