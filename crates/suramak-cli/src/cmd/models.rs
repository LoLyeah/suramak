//! `models list | download <id> [--encoder] | remove <id>`
//!
//! `download --encoder` fetches the official Core ML encoder package
//! (`ggml-<model>-encoder.mlmodelc.zip`), sha256-verifies it and extracts it next to the
//! model file as `<model-stem>-encoder.mlmodelc` — the exact directory whisper.cpp looks
//! for. See `docs/ENGINES.md`.
//!
//! M10A: the id `parakeet` is the Parakeet TDT v3 int8 fast-engine model — a
//! *directory* of pinned ONNX artifacts (encoder/decoder/joiner + tokens), each
//! downloaded with resume + sha256 verification into
//! `<models-dir>/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/` and layout-checked.
//! `download parakeet` / `remove parakeet` work like the whisper ids.

use std::path::Path;

use anyhow::{Context, Result};
use clap::Subcommand;
use suramak_core::models;
use suramak_core::{download, paths};

use crate::cmd::{human_size, model_ids};

#[derive(Subcommand)]
pub enum ModelsCmd {
    /// List known models and show which ones are installed (and their encoder packages)
    List,
    /// Download a model from HuggingFace and verify its pinned sha256
    Download {
        /// Model id: whisper (tiny..turbo), parakeet, or local SLM (qwen2.5-1.5b-q4, qwen3-1.7b-q4, qwen2.5-3b-q4)
        id: String,
        /// Also download + extract the official Core ML encoder package (ANE tier)
        #[arg(long)]
        encoder: bool,
    },
    /// Delete an installed model file (and its Core ML encoder package when unshared)
    Remove {
        /// Model id: whisper (tiny..turbo), parakeet, or local SLM
        id: String,
    },
}

pub fn run(cmd: ModelsCmd) -> Result<()> {
    match cmd {
        ModelsCmd::List => list(),
        ModelsCmd::Download { id, encoder } => download_model(&id, encoder),
        ModelsCmd::Remove { id } => remove(&id),
    }
}

fn list() -> Result<()> {
    let dir = paths::models_dir()?;
    println!("models dir: {}", dir.display());
    println!(
        "{:<12} {:>10}  {:<10} {:<12} ROLE",
        "ID", "SIZE", "INSTALLED", "ENCODER"
    );
    for model in models::MODELS {
        let installed = dir.join(model.hf_file).exists();
        let encoder = match model.encoder {
            Some(package) => {
                let ready =
                    models::encoder_dir_ready(&dir.join(models::encoder_dir_name(model.hf_file)));
                if ready {
                    "yes".to_string()
                } else if dir.join(package.zip_file).exists() {
                    "partial".to_string()
                } else {
                    "-".to_string()
                }
            }
            None => "n/a".to_string(),
        };
        println!(
            "{:<12} {:>10}  {:<10} {:<12} {}",
            model.id,
            human_size(model.size_bytes),
            if installed { "yes" } else { "-" },
            encoder,
            model.role
        );
    }
    println!(
        "encoder packages: `models download <id> --encoder` (shared by the three turbo decoders)"
    );

    // M10A: the Parakeet fast engine (a directory of pinned files, not one file).
    let parakeet = &models::PARAKEET;
    let parakeet_dir = models::parakeet_dir(&dir);
    let parakeet_size: u64 = parakeet.files.iter().map(|f| f.size_bytes).sum();
    let parakeet_state = if models::parakeet_installed(&dir) {
        "yes"
    } else if parakeet_dir.exists() {
        "partial"
    } else {
        "-"
    };
    println!(
        "{:<12} {:>10}  {:<10} {:<12} {}",
        parakeet.id,
        human_size(parakeet_size),
        parakeet_state,
        "n/a",
        parakeet.role
    );
    println!(
        "  parakeet: {} pinned files into {} (languages: {})",
        parakeet.files.len(),
        parakeet.dir_name,
        parakeet.languages.join(", ")
    );

    // M17.2: Pinned optional local SLM GGUFs.
    let slm_dir = paths::slm_models_dir()?;
    println!();
    println!("Local Polish models (optional, Apache-2.0):");
    println!("  slm dir: {}", slm_dir.display());
    println!(
        "  {:<18} {:>10} {:>10} {:<10} {:<10} ROLE",
        "ID", "SIZE", "MIN RAM", "LICENSE", "INSTALLED"
    );
    for slm in models::SLM_MODELS {
        let state = match models::slm_file_state(&slm_dir, slm) {
            models::ModelFileState::Verified => "yes",
            models::ModelFileState::Partial => "partial",
            models::ModelFileState::WrongSize => "corrupt",
            models::ModelFileState::Absent => "-",
        };
        println!(
            "  {:<18} {:>10} {:>10} {:<10} {:<10} {}",
            slm.id,
            human_size(slm.size_bytes),
            human_size(slm.min_ram_bytes),
            slm.license,
            state,
            slm.role
        );
    }
    // M30.4: Optional pinned local SLM runtime sidecar (MIT, llama.cpp).
    println!();
    println!("Local Polish runtime (optional, MIT, isolated subprocess):");
    if let Ok(rt_dir) = paths::slm_runtime_dir() {
        println!("  runtime dir: {}", rt_dir.display());
    }
    if let Some(pkg) = suramak_core::local_slm::current_host_runtime_package() {
        let installed = suramak_core::local_slm::discover_runtime_binary();
        let state = match &installed {
            Some(_) => "yes",
            None => "-",
        };
        println!(
            "  {:<18} {:>10} {:>10} {:<10} {:<10} {}",
            suramak_core::local_slm::SLM_RUNTIME_ID,
            human_size(pkg.size_bytes),
            "-",
            pkg.license,
            state,
            pkg.display_name
        );
        if let Some(path) = installed {
            println!("  active binary: {}", path.display());
        }
    }
    Ok(())
}

fn download_model(id: &str, with_encoder: bool) -> Result<()> {
    if let Some(pkg) = suramak_core::local_slm::runtime_package_by_id(id) {
        if with_encoder {
            println!("{id}: `--encoder` applies to whisper models only (ignored)");
        }
        return download_slm_runtime(pkg);
    }
    if models::find_parakeet(id).is_some() {
        if with_encoder {
            println!("{id}: `--encoder` applies to whisper models only (ignored)");
        }
        return download_parakeet();
    }
    if let Some(slm) = models::slm_by_id(id) {
        if with_encoder {
            println!("{id}: `--encoder` applies to whisper models only (ignored)");
        }
        return download_slm(slm);
    }
    let info = find_model(id)?;
    paths::ensure_dirs()?;
    let models_dir = paths::models_dir()?;
    let dest = models_dir.join(info.hf_file);

    if dest.exists() {
        download::verify_sha256(&dest, info.sha256).with_context(|| {
            format!(
                "existing file {} failed sha256 verification — delete it and retry",
                dest.display()
            )
        })?;
        println!(
            "{id} already installed (sha256 {}… verified): {}",
            &info.sha256[..12],
            dest.display()
        );
    } else {
        let url = models::model_url(info);
        println!("downloading {id} ({})", human_size(info.size_bytes));
        println!("  from {url}");
        println!("  to   {}", dest.display());
        download::download(&url, &dest, info.sha256)?;
        // Re-verify the final file (post-rename) so the success claim below is airtight.
        download::verify_sha256(&dest, info.sha256)?;
        println!(
            "{id} downloaded, sha256 verified ({}): {}",
            human_size(info.size_bytes),
            dest.display()
        );
    }

    if with_encoder {
        download_encoder(info, &models_dir)?;
    }
    Ok(())
}

/// Downloads the Parakeet model directory (M10A): every pinned file with resume +
/// sha256 verification, then the layout check. Idempotent.
fn download_parakeet() -> Result<()> {
    let info = &models::PARAKEET;
    paths::ensure_dirs()?;
    let models_dir = paths::models_dir()?;
    let dest = models::parakeet_dir(&models_dir);
    let total: u64 = info.files.iter().map(|f| f.size_bytes).sum();

    if models::parakeet_installed(&models_dir) {
        // Verify the installed bytes against the pins before claiming success.
        for file in info.files {
            download::verify_sha256(&dest.join(file.name), file.sha256).with_context(|| {
                format!(
                    "installed file {} failed sha256 verification — remove the directory and retry",
                    dest.join(file.name).display()
                )
            })?;
        }
        println!(
            "parakeet already installed ({} files, sha256 verified): {}",
            info.files.len(),
            dest.display()
        );
        return Ok(());
    }

    println!(
        "downloading parakeet ({} files, {})",
        info.files.len(),
        human_size(total)
    );
    println!("  to   {}", dest.display());
    let pins: Vec<(&str, u64, &str)> = info
        .files
        .iter()
        .map(|f| (f.name, f.size_bytes, f.sha256))
        .collect();
    download::download_files(
        &dest,
        &pins,
        |name| models::parakeet_file_url(info, name),
        models::PARAKEET_REQUIRED_FILES,
    )?;
    // Re-check the layout so the success claim below is airtight.
    if !models::parakeet_installed(&models_dir) {
        anyhow::bail!(
            "downloaded into {} but the Parakeet layout is incomplete",
            dest.display()
        );
    }
    println!(
        "parakeet downloaded, {} files sha256 verified ({}), installed at {}",
        info.files.len(),
        human_size(total),
        dest.display()
    );
    println!(
        "  covers {} languages ({}) — Indonesian stays on whisper",
        info.languages.len(),
        info.languages.join(", ")
    );
    Ok(())
}

/// Downloads and verifies the pinned optional local SLM runtime sidecar (M30.4).
fn download_slm_runtime(pkg: &'static suramak_core::local_slm::SlmRuntimePackage) -> Result<()> {
    paths::ensure_dirs()?;
    let runtime_dir = paths::slm_runtime_dir()?;
    println!(
        "downloading {} ({}, {}, {})",
        pkg.id,
        human_size(pkg.size_bytes),
        pkg.version,
        pkg.license
    );
    println!("  from {}", pkg.url);
    println!("  to   {}", runtime_dir.display());
    let bin = suramak_core::local_slm::install_slm_runtime_with_progress(
        pkg,
        &runtime_dir,
        &mut |_, _| true,
    )?;
    println!(
        "{} installed, sha256 {}… verified: {}",
        pkg.id,
        &pkg.sha256[..12],
        bin.display()
    );
    Ok(())
}

/// Removes the managed local SLM runtime directory (M30.4).
fn remove_slm_runtime() -> Result<()> {
    let runtime_dir = paths::slm_runtime_dir()?;
    if suramak_core::local_slm::remove_slm_runtime(&runtime_dir)? {
        println!("removed {}", runtime_dir.display());
    } else {
        println!(
            "{} is not installed ({})",
            suramak_core::local_slm::SLM_RUNTIME_ID,
            runtime_dir.display()
        );
    }
    Ok(())
}

/// Downloads a pinned optional local SLM GGUF into `slm_models_dir()` (M17.2).
fn download_slm(slm: &'static models::SlmModelInfo) -> Result<()> {
    paths::ensure_dirs()?;
    let slm_dir = paths::slm_models_dir()?;
    let dest = models::slm_path(&slm_dir, slm);
    if models::slm_file_state(&slm_dir, slm) == models::ModelFileState::Verified
        && download::verify_sha256(&dest, slm.sha256).is_ok()
    {
        println!(
            "{} already installed (sha256 {}… verified): {}",
            slm.id,
            &slm.sha256[..12],
            dest.display()
        );
        return Ok(());
    }

    let mirror = std::env::var("SURAMAK_HF_MIRROR").is_ok();
    let url = models::slm_url(slm, mirror);
    println!(
        "downloading {} ({}, {})",
        slm.id,
        human_size(slm.size_bytes),
        slm.license
    );
    println!("  from {url}");
    println!("  to   {}", dest.display());
    let path = models::download_slm_with_progress(slm, &slm_dir, mirror, &mut |_, _| true)?;
    println!(
        "{} downloaded, sha256 verified ({}): {}",
        slm.id,
        human_size(slm.size_bytes),
        path.display()
    );
    Ok(())
}

/// Downloads + extracts the Core ML encoder package for `info` (idempotent).
fn download_encoder(info: &'static models::ModelInfo, models_dir: &Path) -> Result<()> {
    let package = info.encoder.ok_or_else(|| {
        anyhow::anyhow!(
            "model '{}' has no official Core ML encoder package upstream",
            info.id
        )
    })?;
    // whisper.cpp's lookup key: derived from the model file name, not the manifest id.
    let dir_name = models::encoder_dir_name(info.hf_file);
    let dest = models_dir.join(&dir_name);
    if models::encoder_dir_ready(&dest) {
        println!(
            "encoder already installed (sha256 {}… verified): {}",
            &package.sha256[..12],
            dest.display()
        );
        return Ok(());
    }

    let url = models::encoder_url(&package);
    println!(
        "downloading encoder package {} ({})",
        package.zip_file,
        human_size(package.size_bytes)
    );
    println!("  from {url}");
    println!("  to   {}", dest.display());
    let extracted = download::download_zip(
        &url,
        models_dir,
        package.zip_file,
        &dir_name,
        package.sha256,
        models::ENCODER_REQUIRED_FILES,
    )?;
    // Re-check the extracted layout so the success claim below is airtight.
    if !models::encoder_dir_ready(&extracted) {
        anyhow::bail!(
            "extracted {} but the encoder package is incomplete",
            extracted.display()
        );
    }
    println!(
        "encoder downloaded, sha256 verified ({}), extracted to {}",
        human_size(package.size_bytes),
        extracted.display()
    );
    println!("  whisper.cpp will pair it with the model file automatically on macOS");
    Ok(())
}

fn remove(id: &str) -> Result<()> {
    if suramak_core::local_slm::runtime_package_by_id(id).is_some() {
        return remove_slm_runtime();
    }
    if models::find_parakeet(id).is_some() {
        return remove_parakeet();
    }
    if let Some(slm) = models::slm_by_id(id) {
        return remove_slm(slm);
    }
    let info = find_model(id)?;
    let models_dir = paths::models_dir()?;
    let dest = models_dir.join(info.hf_file);

    let mut removed_any = false;
    for path in [dest.clone(), download::part_path(&dest)] {
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
            println!("removed {}", path.display());
            removed_any = true;
        }
    }
    if !removed_any {
        println!("{id} is not installed ({})", dest.display());
    }

    remove_encoder_if_unshared(info, &models_dir)?;
    Ok(())
}

/// Removes the model's encoder directory unless another *installed* model pairs with it.
///
/// All three turbo decoders share `ggml-large-v3-turbo-encoder.mlmodelc`, so the package
/// only goes when the last decoder that needs it goes.
fn remove_encoder_if_unshared(info: &'static models::ModelInfo, models_dir: &Path) -> Result<()> {
    let dir_name = models::encoder_dir_name(info.hf_file);
    let dir = models_dir.join(&dir_name);
    if !dir.exists() {
        return Ok(());
    }
    let shared_by: Vec<&str> = models::MODELS
        .iter()
        .filter(|other| other.id != info.id)
        .filter(|other| models::encoder_dir_name(other.hf_file) == dir_name)
        .filter(|other| models_dir.join(other.hf_file).exists())
        .map(|other| other.id)
        .collect();
    if !shared_by.is_empty() {
        println!(
            "kept {} (still used by: {})",
            dir.display(),
            shared_by.join(", ")
        );
        return Ok(());
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("cannot remove {}", dir.display()))?;
    println!("removed {}", dir.display());
    Ok(())
}

/// Removes the Parakeet model directory (M10A).
fn remove_parakeet() -> Result<()> {
    let models_dir = paths::models_dir()?;
    let dir = models::parakeet_dir(&models_dir);
    if !dir.exists() {
        println!("parakeet is not installed ({})", dir.display());
        return Ok(());
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("cannot remove {}", dir.display()))?;
    println!("removed {}", dir.display());
    Ok(())
}

/// Removes an installed optional local SLM GGUF and any `.part` file (M17.2).
fn remove_slm(slm: &'static models::SlmModelInfo) -> Result<()> {
    let slm_dir = paths::slm_models_dir()?;
    let dest = models::slm_path(&slm_dir, slm);
    let removed = models::remove_slm_files(&slm_dir, slm)?;
    if removed == 0 {
        println!("{} is not installed ({})", slm.id, dest.display());
    } else {
        println!("removed {} ({} file(s))", dest.display(), removed);
    }
    Ok(())
}

fn find_model(id: &str) -> Result<&'static models::ModelInfo> {
    let slm_ids = models::SLM_MODELS
        .iter()
        .map(|m| m.id)
        .collect::<Vec<_>>()
        .join(", ");
    models::find_model(id).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown model '{id}' (whisper: {}; local SLM: {slm_ids}; runtime: {})",
            model_ids(),
            suramak_core::local_slm::SLM_RUNTIME_ID
        )
    })
}
