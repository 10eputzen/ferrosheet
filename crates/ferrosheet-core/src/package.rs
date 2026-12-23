//! Changing parts of an `.xlsx` package that is already on disk.

use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};
use std::path::Path;

/// Reads the part `name` as text.
pub(crate) fn read_part<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, String> {
    let mut s = String::new();
    zip.by_name(name)
        .map_err(|e| e.to_string())?
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s)
}

/// Copies the package `zip` to `out` with the `changed` parts replaced, or added when they
/// are new.
pub(crate) fn copy<R: Read + Seek, W: Write + Seek>(
    zip: &mut zip::ZipArchive<R>,
    out: W,
    mut changed: BTreeMap<String, Vec<u8>>,
) -> Result<W, String> {
    let mut out = zip::ZipWriter::new(out);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        match changed.remove(&name) {
            Some(content) => {
                drop(entry);
                out.start_file(name, options).map_err(|e| e.to_string())?;
                out.write_all(&content).map_err(|e| e.to_string())?;
            }
            None => out.raw_copy_file(entry).map_err(|e| e.to_string())?,
        }
    }
    for (name, content) in changed {
        out.start_file(name, options).map_err(|e| e.to_string())?;
        out.write_all(&content).map_err(|e| e.to_string())?;
    }
    out.finish().map_err(|e| e.to_string())
}

/// Rewrites the package at `path` with the `changed` parts replaced, or added when they
/// are new. Goes through a temporary file, so a failure leaves the package as it was.
pub(crate) fn rewrite(path: &Path, changed: BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("ferrosheet-parts.xlsx");
    let result = (|| -> Result<(), String> {
        let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut file = copy(&mut zip, std::io::BufWriter::new(file), changed)?;
        file.flush().map_err(|e| e.to_string())
    })();
    // Windows cannot replace a file that is still open.
    drop(zip);
    result
        .and_then(|()| std::fs::rename(&tmp, path).map_err(|e| e.to_string()))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}
