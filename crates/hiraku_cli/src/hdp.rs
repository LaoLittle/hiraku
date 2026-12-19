use clap::{Args, Subcommand, ValueEnum};
use hiraku_hdp::{CompressionMethod, EncryptionOptions, HdpKey, PackOptions};
use hiraku_tools::{
    ToolError, hdp,
    pack::{self, CacheMode, Options},
};
use std::{num::NonZeroUsize, path::PathBuf};

#[derive(Subcommand)]
pub enum Hdp {
    /// Build an HDP archive outside the source directory.
    Pack(Pack),
    /// Print tab-separated file sizes, chunk layout and volumes.
    List(Input),
    /// Decode and checksum every archived file.
    Verify(Input),
}

#[derive(Args)]
struct Key {
    /// Derive the encryption key from a passphrase.
    #[arg(long, conflicts_with = "key", value_name = "PASS")]
    passphrase: Option<String>,
    /// 64 hexadecimal digits.
    #[arg(long, value_name = "HEX")]
    key: Option<String>,
}

impl Key {
    fn resolve(self) -> Result<Option<HdpKey>, ToolError> {
        hdp::key_from_args(self.passphrase, self.key)
    }
}

#[derive(Args)]
pub struct Input {
    package: PathBuf,
    #[command(flatten)]
    key: Key,
}

#[derive(Clone, Copy, ValueEnum)]
enum Compression {
    Zstd,
    None,
}

#[derive(Args)]
pub struct Pack {
    source: PathBuf,
    output: PathBuf,
    /// Encode referenced textures as UASTC KTX2.
    #[arg(long)]
    uastc: bool,
    /// Precompile .hks scripts into bytecode and omit source files from the archive.
    #[arg(long)]
    bytecode: bool,
    /// Store encoded textures in this directory outside the source.
    #[arg(
        long,
        requires = "uastc",
        conflicts_with = "no_cache",
        value_name = "DIR"
    )]
    cache_dir: Option<PathBuf>,
    /// Encode textures without reading or writing the cache.
    #[arg(long, requires = "uastc")]
    no_cache: bool,
    /// Maximum physical volume size. Omit for one file.
    #[arg(long, value_name = "BYTES")]
    volume_size: Option<NonZeroUsize>,
    #[arg(long, value_name = "BYTES", default_value_t = PackOptions::default().chunk_size)]
    chunk_size: usize,
    /// Archive compression method (defaults to zstd).
    #[arg(long, value_enum)]
    compression: Option<Compression>,
    #[arg(long, value_name = "N", allow_negative_numbers = true, default_value_t = PackOptions::default().compression.level)]
    compression_level: i32,
    #[command(flatten)]
    key: Key,
}

impl Pack {
    fn run(self) -> Result<(), ToolError> {
        if self.uastc && !cfg!(feature = "uastc") {
            return Err("--uastc requires building hiraku-cli with the uastc feature".into());
        }
        let cache = if self.no_cache {
            CacheMode::Disabled
        } else {
            self.cache_dir.map_or(CacheMode::Auto, CacheMode::Dir)
        };
        let mut archive = PackOptions {
            max_volume_size: self.volume_size.map(NonZeroUsize::get),
            chunk_size: self.chunk_size,
            encryption: self
                .key
                .resolve()?
                .map(EncryptionOptions::chacha20_poly1305),
            ..Default::default()
        };
        archive.compression.level = self.compression_level;
        if let Some(method) = self.compression {
            archive.compression.method = match method {
                Compression::Zstd => CompressionMethod::ZSTD,
                Compression::None => CompressionMethod::STORED,
            };
        }
        let bytecode_bundle = if self.bytecode {
            let bytes = hiraku_engine::compile_project_bytecode_bundle(&self.source)?;
            Some((hiraku_engine::BYTECODE_BUNDLE_PATH.to_string(), bytes))
        } else {
            None
        };
        let options = Options {
            archive,
            uastc: self.uastc,
            bytecode_bundle,
            ..Options::default()
        };
        #[cfg(feature = "uastc")]
        let package = if !options.uastc {
            pack::directory_with_cache(&self.source, &self.output, options, cache)?
        } else {
            // Rendered on the controlling terminal; `HIRAKU_BUILD_PROGRESS=stderr|off` overrides.
            let progress = pack::TerminalProgress::new();
            let result = pack::directory_with_progress(
                &self.source,
                &self.output,
                options,
                cache,
                |event| progress.update(event),
            );
            progress.finish(result.as_ref().err().map(ToString::to_string));
            result?
        };
        #[cfg(not(feature = "uastc"))]
        let package = pack::directory_with_cache(&self.source, &self.output, options, cache)?;
        let decoded = package
            .index
            .files
            .values()
            .map(|file| file.decoded_size)
            .sum::<u64>();
        let mut tags = Vec::new();
        if self.bytecode {
            tags.push("bytecode");
        }
        if package.index.encrypted {
            tags.push("encrypted");
        }
        let suffix = if tags.is_empty() {
            String::new()
        } else {
            format!(" ({})", tags.join(", "))
        };
        println!(
            "packed {} files into {} volume(s){suffix}: {decoded} -> {} bytes",
            package.index.files.len(),
            package.volume_count(),
            package.stored_size()
        );
        Ok(())
    }
}

impl Hdp {
    pub fn run(self) -> Result<(), ToolError> {
        match self {
            Self::Pack(args) => args.run()?,
            Self::List(input) => {
                for entry in hdp::list(&input.package, input.key.resolve()?.as_ref())? {
                    let volumes = entry
                        .volumes
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    let kind = match entry.solid {
                        Some((chunk, offset)) => format!("solid#{chunk}@{offset}"),
                        None => format!("{} chunk(s)", entry.chunk_count),
                    };
                    println!(
                        "{}\t{}\t{}\t{kind}\tvolume(s) {volumes}",
                        entry.path, entry.decoded_size, entry.stored_size
                    );
                }
            }
            Self::Verify(input) => {
                let report = hdp::verify(&input.package, input.key.resolve()?.as_ref())?;
                println!(
                    "verified {} files across {} volume(s){}",
                    report.files,
                    report.volumes,
                    if report.encrypted { " (encrypted)" } else { "" }
                );
            }
        }
        Ok(())
    }
}
