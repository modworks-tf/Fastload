//! Developer tool for Fastload's VPK code. Not part of the app.
//!
//! ```text
//! cargo run --release --example vpk -- list    <file.vpk>
//! cargo run --release --example vpk -- verify  <file.vpk>
//! cargo run --release --example vpk -- extract <file.vpk> <out dir> [path prefix]
//! cargo run --release --example vpk -- pack    <src dir> <out.vpk>
//! cargo run --release --example vpk -- pack    <src dir> <out_dir.vpk> [archive MB]
//! ```

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use fastload::vpk::{DEFAULT_ARCHIVE_SIZE, VpkReader, VpkWriter};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let started = Instant::now();

    match args.as_slice() {
        ["list", vpk] => {
            let reader = VpkReader::open(vpk)?;
            for (path, entry) in reader.entries() {
                println!(
                    "{path}\t{} bytes\tcrc={:#010x}\tarchive={}",
                    entry.size(),
                    entry.crc,
                    entry.archive_index
                );
            }
            eprintln!("{} files, VPK version {}", reader.len(), reader.version());
        }
        ["verify", vpk] => {
            let reader = VpkReader::open(vpk)?;
            reader.verify_md5()?;
            let mut bad = 0;
            for path in reader.paths() {
                if let Err(e) = reader.read(path) {
                    eprintln!("{e:#}");
                    bad += 1;
                }
            }
            if bad > 0 {
                bail!("{bad} of {} files are corrupt", reader.len());
            }
            eprintln!("all {} files OK", reader.len());
        }
        ["extract", vpk, out, rest @ ..] => {
            let prefix = rest.first().copied().unwrap_or("");
            let reader = VpkReader::open(vpk)?;
            let mut count = 0;
            for path in reader.paths().filter(|p| p.starts_with(prefix)) {
                let dest = Path::new(out).join(path);
                std::fs::create_dir_all(dest.parent().unwrap())?;
                std::fs::write(&dest, reader.read(path)?)
                    .with_context(|| format!("can't write {}", dest.display()))?;
                count += 1;
            }
            eprintln!("extracted {count} files");
        }
        ["pack", src, out, rest @ ..] => {
            let mut writer = VpkWriter::new();
            let count = writer.add_dir(src)?;
            if out.ends_with("_dir.vpk") {
                let mb: u64 = rest.first().map(|s| s.parse()).transpose()?.unwrap_or(0);
                let size = if mb == 0 {
                    DEFAULT_ARCHIVE_SIZE
                } else {
                    mb * 1024 * 1024
                };
                let archives = writer.write_split(out, size)?;
                eprintln!(
                    "packed {count} files into {out} + {} archives",
                    archives.len()
                );
            } else {
                writer.write_single(out)?;
                eprintln!("packed {count} files into {out}");
            }
        }
        _ => bail!("usage: see the comment at the top of examples/vpk.rs"),
    }

    eprintln!("took {:.2?}", started.elapsed());
    Ok(())
}
