cfg_select! {
    target_arch = "wasm32" => {
        mod wasm;
        pub use wasm::PlatformStorage;
        mod indexed_db;
        pub use indexed_db::AsyncPlatformStorage;
        mod buffered_web;
        pub use buffered_web::{
            BufferedStorage, initialize_runtime, live_runtime_status, runtime_status,
            wait_for_durability,
        };
        pub(crate) use buffered_web::WriteTicket;
    },
    _ => {
        mod native;
        pub use native::PlatformStorage;
        mod async_native;
        pub use async_native::AsyncPlatformStorage;
        mod native_queue;
        pub(crate) use native_queue::WriteTicket;
        mod buffered_native;
        pub use buffered_native::{
            BufferedStorage, initialize_runtime, live_runtime_status, runtime_status,
            wait_for_durability,
        };
    }
}
