use hiraku_tools::{
    ToolError,
    pack::{self, CacheMode, Options},
};
use std::path::PathBuf;

const HELP: &str = "hiraku-tools pack SOURCE OUTPUT [--uastc|--no-uastc] [--cache-dir DIR|--no-cache] [--volume-size BYTES] [--chunk-size BYTES] [--compression zstd|none] [--compression-level N] [--passphrase PASS|--key HEX]\nUASTC support is enabled by default (pass --uastc to encode referenced textures). UASTC cache lives under target/hiraku_build/uastc (override with --cache-dir or HIRAKU_BUILD_DIR). Volume size 0 produces a single file. Source files are never modified.";

fn main() {
    if let Err(error) = run() {
        eprintln!("HDP packaging failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), ToolError> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().unwrap_or_default();
    if command == "--help" || command == "-h" {
        println!("{HELP}");
        return Ok(());
    }
    if command != "pack" {
        return Err(HELP.into());
    }
    let source = PathBuf::from(args.next().ok_or(HELP)?);
    let output = PathBuf::from(args.next().ok_or(HELP)?);
    let mut options = Options::default();
    let mut cache_mode = CacheMode::Auto;
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or("option must be UTF-8")?;
        if flag == "--uastc" {
            options.uastc = true;
            continue;
        }
        if flag == "--no-uastc" {
            options.uastc = false;
            continue;
        }
        if flag == "--no-cache" {
            cache_mode = CacheMode::Disabled;
            continue;
        }
        if !matches!(
            flag,
            "--cache-dir"
                | "--volume-size"
                | "--chunk-size"
                | "--compression"
                | "--compression-level"
                | "--passphrase"
                | "--key"
        ) {
            return Err(format!("unknown option: {flag}\n{HELP}").into());
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        if flag == "--cache-dir" {
            cache_mode = CacheMode::Dir(PathBuf::from(value));
            continue;
        }
        let value = value.to_str().ok_or("option value must be UTF-8")?;
        match flag {
            "--volume-size" => {
                let n = value.parse::<usize>()?;
                options.archive.max_volume_size = (n != 0).then_some(n);
            }
            "--chunk-size" => options.archive.chunk_size = value.parse()?,
            "--compression-level" => options.archive.compression.level = value.parse()?,
            "--compression" => {
                options.archive.compression.method = match value {
                    "zstd" => hiraku_hdp::CompressionMethod::ZSTD,
                    "none" => hiraku_hdp::CompressionMethod::STORED,
                    _ => return Err("compression must be zstd or none".into()),
                }
            }
            "--passphrase" => {
                if options.archive.encryption.is_some() {
                    return Err("specify only one of --passphrase or --key".into());
                }
                options.archive.encryption = Some(hiraku_hdp::EncryptionOptions::chacha20_poly1305(
                    hiraku_hdp::HdpKey::passphrase(value),
                ));
            }
            "--key" => {
                if options.archive.encryption.is_some() {
                    return Err("specify only one of --passphrase or --key".into());
                }
                let key = hiraku_hdp::HdpKey::from_hex(value)?;
                options.archive.encryption =
                    Some(hiraku_hdp::EncryptionOptions::chacha20_poly1305(key));
            }
            _ => unreachable!("validated option"),
        }
    }
    pack::directory_with_cache(&source, &output, options, cache_mode)?;
    Ok(())
}
