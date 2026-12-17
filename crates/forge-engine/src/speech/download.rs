//! Downloading a catalogue model: streamed to `<file>.part`, hashed as it goes, renamed only when
//! the size and SHA-256 match. Blocking; callers run it on a blocking thread.

use super::catalog::ModelInfo;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Where the bytes come from; a fake in tests, `ureq` in production.
pub trait Fetch: Send + Sync {
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>, String>;
}

pub struct UreqFetch;

impl Fetch for UreqFetch {
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(std::time::Duration::from_secs(20)))
            .timeout_recv_body(Some(std::time::Duration::from_secs(60)))
            .build()
            .into();
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| format!("download failed: {e}"))?;
        Ok(Box::new(resp.into_body().into_reader()))
    }
}

pub fn part_path(models_dir: &Path, model: &ModelInfo) -> PathBuf {
    models_dir.join(format!("{}.part", model.file))
}

pub fn model_path(models_dir: &Path, model: &ModelInfo) -> PathBuf {
    models_dir.join(model.file)
}

/// SHA-256 of a file as lowercase hex.
pub fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download `model` into `models_dir`. `progress` gets the bytes so far. The size is capped at the
/// catalogue size; on any failure the `.part` file is deleted and no model file is left.
pub fn download(
    fetch: &dyn Fetch,
    model: &ModelInfo,
    models_dir: &Path,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    std::fs::create_dir_all(models_dir)
        .map_err(|e| format!("could not create the models folder: {e}"))?;
    let part = part_path(models_dir, model);
    let result = stream(fetch, model, &part, progress);
    match result {
        Ok(()) => std::fs::rename(&part, model_path(models_dir, model)).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("could not store the model: {e}")
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn stream(
    fetch: &dyn Fetch,
    model: &ModelInfo,
    part: &Path,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    let mut src = fetch.open(&model.url())?;
    let mut out =
        std::fs::File::create(part).map_err(|e| format!("could not write the model: {e}"))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|e| format!("download failed: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > model.size {
            return Err("the download is larger than the model should be".into());
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("could not write the model: {e}"))?;
        progress(total);
    }
    out.flush()
        .map_err(|e| format!("could not write the model: {e}"))?;
    drop(out);
    if total != model.size {
        return Err("the download is incomplete".into());
    }
    if hex(&hasher.finalize()) != model.sha256 {
        return Err("the downloaded model does not match its checksum".into());
    }
    Ok(())
}
