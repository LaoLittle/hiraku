fn main() {
    println!("cargo::rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("missing target OS");

    match target_os.as_str() {
        "android" | "linux" => {
            println!("cargo::rustc-link-arg-cdylib=-Wl,-Bsymbolic");
        }
        "windows" => {
            let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
            match target_env.as_str() {
                "msvc" => println!("cargo::rustc-link-arg-bins=/STACK:8388608"),
                "gnu" => println!("cargo::rustc-link-arg-bins=-Wl,--stack,8388608"),
                _ => {}
            }
        }
        _ => {}
    }
}
