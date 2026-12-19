//! Model manifest (ggml decoder files + optional Core ML encoder packages).
//!
//! M13d adds [`PhoneGuidance`]: additive, per-model phone rules. Desktop code
//! ignores the field; the Android landing screen and the download refusal path
//! derive their answers from it (see [`crate::device`]), so a pin and its phone
//! guidance cannot drift apart.

use std::path::{Path, PathBuf};

/// An official Core ML encoder package (`ggml-<model>-encoder.mlmodelc.zip`).
///
/// Encoder packages are fp16 and external to the ggml decoder, so a quantized decoder
/// (e.g. `turbo-q5-0`) pairs with the same package as its unquantized sibling.
#[derive(Debug, Clone, Copy)]
pub struct EncoderPackage {
    /// HuggingFace file name of the encoder zip.
    pub zip_file: &'static str,
    /// Size of the zip in bytes (pinned alongside the sha256).
    pub size_bytes: u64,
    /// sha256 of the zip.
    pub sha256: &'static str,
}

/// Phone guidance for one model (M13d). Additive: every desktop consumer
/// ignores it, and the Android side reads it through [`crate::device`].
#[derive(Debug, Clone, Copy)]
pub struct PhoneGuidance {
    /// Minimum total device RAM, in bytes, for this model on a phone.
    /// `0` means it runs even below the supported floor (quick tests only);
    /// `u64::MAX` means it is never offered on a phone.
    pub min_ram_bytes: u64,
    /// The model becomes the phone default once the device has at least this
    /// much RAM. `0` = never a default.
    pub default_from_ram_bytes: u64,
    /// Honest one-line phone guidance. Also the refusal reason for models
    /// that carry no RAM requirement (e.g. "not offered on phones").
    pub note: &'static str,
}

/// A model available for download from HuggingFace.
#[derive(Debug, Clone, Copy)]
pub struct ModelInfo {
    pub id: &'static str,
    pub hf_file: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub role: &'static str,
    /// Official Core ML encoder package; `None` when upstream ships no encoder for
    /// this model (every model in this manifest has one).
    pub encoder: Option<EncoderPackage>,
    /// Phone rules (M13d) — additive; desktop ignores them.
    pub phone: PhoneGuidance,
}

/// The model a desktop install runs until the user chooses another (M19B).
///
/// `Settings::default()` and the Android migration both name this constant, so
/// the phone can recognise "the untouched desktop default" without copying the
/// string (and without drifting if it ever changes).
pub const DESKTOP_DEFAULT_MODEL_ID: &str = "turbo-q5-0";

/// HuggingFace base URL for the whisper.cpp model repository.
pub const HF_BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";

/// Mirror base URL selected via `SURAMAK_HF_MIRROR` env var.
pub const HF_MIRROR_BASE_URL: &str = "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/";

/// The Core ML encoder package for `large-v3-turbo` (shared by all three turbo decoders:
/// the encoder is external to the ggml file, so `turbo`, `turbo-q5-0` and `turbo-q8-0`
/// all pair with it).
const LARGE_V3_TURBO_ENCODER: EncoderPackage = EncoderPackage {
    zip_file: "ggml-large-v3-turbo-encoder.mlmodelc.zip",
    size_bytes: 1_173_393_014,
    sha256: "84bedfe895bd7b5de6e8e89a0803dfc5addf8c0c5bc4c937451716bf7cf7988a",
};

/// All supported models. ggml values pasted verbatim from docs/MODEL-PINS.md; encoder
/// values pinned from the real HF artifacts by `scripts/pin-model-hashes.sh`.
pub static MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "tiny",
        hf_file: "ggml-tiny.bin",
        size_bytes: 77_691_713,
        sha256: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
        role: "CI + tests",
        encoder: Some(EncoderPackage {
            zip_file: "ggml-tiny-encoder.mlmodelc.zip",
            size_bytes: 15_037_446,
            sha256: "c88cbd2648e1f5415092bcf5256add463a0f19943e6938f46e8d4ffdebd47739",
        }),
        phone: PhoneGuidance {
            min_ram_bytes: 0,
            default_from_ram_bytes: 0,
            note: "quick tests only — Indonesian accuracy is poor",
        },
    },
    ModelInfo {
        id: "base",
        hf_file: "ggml-base.bin",
        size_bytes: 147_951_465,
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        role: "optional/legacy",
        encoder: Some(EncoderPackage {
            zip_file: "ggml-base-encoder.mlmodelc.zip",
            size_bytes: 37_922_638,
            sha256: "7e6ab77041942572f239b5b602f8aaa1c3ed29d73e3d8f20abea03a773541089",
        }),
        phone: PhoneGuidance {
            min_ram_bytes: crate::device::FLOOR_RAM_BYTES,
            default_from_ram_bytes: crate::device::FLOOR_RAM_BYTES,
            note: "the smaller pinned model; the phone default on 4–6 GB devices",
        },
    },
    ModelInfo {
        id: "small",
        hf_file: "ggml-small.bin",
        size_bytes: 487_601_967,
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        role: "fast",
        encoder: Some(EncoderPackage {
            zip_file: "ggml-small-encoder.mlmodelc.zip",
            size_bytes: 163_083_239,
            sha256: "de43fb9fed471e95c19e60ae67575c2bf09e8fb607016da171b06ddad313988b",
        }),
        phone: PhoneGuidance {
            min_ram_bytes: crate::device::MID_RAM_BYTES,
            default_from_ram_bytes: crate::device::HIGH_RAM_BYTES,
            note: "better accuracy; the phone default at 8 GB and up",
        },
    },
    ModelInfo {
        id: "turbo-q5-0",
        hf_file: "ggml-large-v3-turbo-q5_0.bin",
        size_bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        role: "desktop default",
        encoder: Some(LARGE_V3_TURBO_ENCODER),
        phone: PhoneGuidance {
            min_ram_bytes: crate::device::HIGH_RAM_BYTES,
            default_from_ram_bytes: 0,
            note: "slow, high quality — for 8 GB phones",
        },
    },
    ModelInfo {
        id: "turbo-q8-0",
        hf_file: "ggml-large-v3-turbo-q8_0.bin",
        size_bytes: 874_188_075,
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
        role: "high quality",
        encoder: Some(LARGE_V3_TURBO_ENCODER),
        phone: PhoneGuidance {
            min_ram_bytes: u64::MAX,
            default_from_ram_bytes: 0,
            note: "not offered on phones (874 MB, no mobile benefit over turbo-q5-0)",
        },
    },
    ModelInfo {
        id: "turbo",
        hf_file: "ggml-large-v3-turbo.bin",
        size_bytes: 1_624_555_275,
        sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
        role: "accuracy",
        encoder: Some(LARGE_V3_TURBO_ENCODER),
        phone: PhoneGuidance {
            min_ram_bytes: u64::MAX,
            default_from_ram_bytes: 0,
            note: "not offered on phones (1.6 GB; use turbo-q5-0 on an 8 GB phone)",
        },
    },
];

/// Files a whisper.cpp `.mlmodelc` encoder directory must contain (checked after
/// extraction so a truncated download can never masquerade as an installed encoder).
pub const ENCODER_REQUIRED_FILES: &[&str] = &[
    "coremldata.bin",
    "metadata.json",
    "model.mil",
    "weights/weight.bin",
];

// ---------------------------------------------------------------------------
// M10A: the Parakeet fast engine (sherpa-onnx / NeMo TDT 0.6B v3 int8)
// ---------------------------------------------------------------------------

/// One pinned file of a Parakeet model directory.
///
/// Parakeet models are a *directory* of ONNX artifacts (encoder/decoder/joiner +
/// tokens), not a single ggml file, so each file carries its own size + sha256 pin.
#[derive(Debug, Clone, Copy)]
pub struct ParakeetFile {
    /// File name inside the model directory (and in the upstream repository).
    pub name: &'static str,
    /// Size in bytes (pinned alongside the sha256).
    pub size_bytes: u64,
    /// sha256 of the file.
    pub sha256: &'static str,
}

/// A Parakeet (sherpa-onnx offline transducer) model: a directory of pinned
/// artifacts under the models dir.
#[derive(Debug, Clone, Copy)]
pub struct ParakeetModelInfo {
    /// Manifest id used by `models download|remove` and the settings toggle.
    pub id: &'static str,
    /// Directory name under the models dir (the upstream release layout name).
    pub dir_name: &'static str,
    /// HuggingFace repository + revision base URL (`…/resolve/main/`).
    pub hf_base_url: &'static str,
    /// Mirror base URL selected via `SURAMAK_HF_MIRROR` (same paths).
    pub mirror_base_url: &'static str,
    /// The pinned files (all of them are required for an install).
    pub files: &'static [ParakeetFile],
    /// Primary language subtags the model covers (upstream: 25 European languages).
    /// **Indonesian is deliberately absent** — the routing invariant lives in
    /// `suramak-asr::engine` and is tested there.
    pub languages: &'static [&'static str],
    pub role: &'static str,
}

/// HuggingFace base URL for the sherpa-onnx Parakeet TDT v3 int8 export (the
/// `csukuangfj` mirror of the k2-fsa release artifacts, which ships the *same*
/// files individually — pinned per file below).
pub const PARAKEET_HF_BASE_URL: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/";

/// Mirror base URL selected via `SURAMAK_HF_MIRROR` (same paths).
pub const PARAKEET_HF_MIRROR_BASE_URL: &str =
    "https://hf-mirror.com/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/";

/// The one Parakeet model (M10A). Sizes + sha256 taken from the real downloaded
/// artifacts (see `docs/MODEL-PINS.md` and `scripts/pin-model-hashes.sh`).
pub const PARAKEET: ParakeetModelInfo = ParakeetModelInfo {
    id: "parakeet",
    dir_name: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
    hf_base_url: PARAKEET_HF_BASE_URL,
    mirror_base_url: PARAKEET_HF_MIRROR_BASE_URL,
    files: &[
        ParakeetFile {
            name: "encoder.int8.onnx",
            size_bytes: 652_184_281,
            sha256: "acfc2b4456377e15d04f0243af540b7fe7c992f8d898d751cf134c3a55fd2247",
        },
        ParakeetFile {
            name: "decoder.int8.onnx",
            size_bytes: 11_845_275,
            sha256: "179e50c43d1a9de79c8a24149a2f9bac6eb5981823f2a2ed88d655b24248db4e",
        },
        ParakeetFile {
            name: "joiner.int8.onnx",
            size_bytes: 6_355_277,
            sha256: "3164c13fc2821009440d20fcb5fdc78bff28b4db2f8d0f0b329101719c0948b3",
        },
        ParakeetFile {
            name: "tokens.txt",
            size_bytes: 93_939,
            sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
        },
    ],
    languages: &[
        "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt",
        "mt", "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
    ],
    role: "fast engine (experimental)",
};

/// Every file an installed Parakeet directory must contain (layout check).
pub const PARAKEET_REQUIRED_FILES: &[&str] = &[
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];

/// The Parakeet model's total download size (the sum of its pinned files,
/// ~670 MB) — what the Settings readiness row and the install card show.
pub fn parakeet_total_bytes() -> u64 {
    PARAKEET.files.iter().map(|file| file.size_bytes).sum()
}

/// Looks up the Parakeet model by manifest id (`parakeet`).
pub fn find_parakeet(id: &str) -> Option<&'static ParakeetModelInfo> {
    if id == PARAKEET.id {
        Some(&PARAKEET)
    } else {
        None
    }
}

/// The Parakeet model directory under `models_dir`.
pub fn parakeet_dir(models_dir: &Path) -> PathBuf {
    models_dir.join(PARAKEET.dir_name)
}

/// Whether the Parakeet model directory is installed with every required file.
pub fn parakeet_installed(models_dir: &Path) -> bool {
    crate::download::dir_ready(&parakeet_dir(models_dir), PARAKEET_REQUIRED_FILES)
}

/// Download URL for one Parakeet file, respecting `SURAMAK_HF_MIRROR`.
pub fn parakeet_file_url(info: &ParakeetModelInfo, name: &str) -> String {
    let base = if std::env::var("SURAMAK_HF_MIRROR").is_ok() {
        info.mirror_base_url
    } else {
        info.hf_base_url
    };
    format!("{base}{name}")
}

/// Whether the Parakeet model covers `code` (a primary language subtag like `en`
/// or a regional code like `pt-BR`).
///
/// Normalizes to the primary subtag, lowercased. **Indonesian (`id`) is always
/// `false`** — the hard guard behind "Indonesian never routes to Parakeet"
/// (docs/ENGINES.md); the list itself must also never contain `id`.
pub fn parakeet_covers(code: &str) -> bool {
    let primary = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if primary == "id" {
        return false;
    }
    PARAKEET.languages.contains(&primary.as_str())
}

// ---------------------------------------------------------------------------
// M10B: Apple SpeechTranscriber (macOS 26+) — coverage only, no model files
// ---------------------------------------------------------------------------

/// Primary language subtags Apple's SpeechTranscriber covers (10 languages / 30
/// locales as of macOS 26.6: English, Spanish, French, German, Italian,
/// Portuguese, Japanese, Korean, Chinese, Cantonese).
///
/// This is a **static mirror of the OS's own list** and nothing else: the assets
/// are **OS-managed** (the system ships and auto-updates the locale models via
/// `AssetInventory`), so there are deliberately **no `MODELS`/manifest entries,
/// no pins and no downloads** for this engine — `docs/ENGINES.md` records why.
/// The runtime check through the `speech` crate is authoritative for
/// availability; this list pins what routing may consider and carries the
/// Indonesian hard guard. **Indonesian is deliberately absent** — and must stay
/// absent.
pub const SPEECH_TRANSCRIBER_LANGUAGES: &[&str] =
    &["en", "es", "fr", "de", "it", "pt", "ja", "ko", "zh", "yue"];

/// Whether Apple's SpeechTranscriber covers `code` (a primary language subtag
/// like `en` or a regional code like `pt-BR`).
///
/// Normalizes to the primary subtag, lowercased. **Indonesian (`id`) is always
/// `false`** — the hard guard behind "Indonesian never routes to
/// SpeechTranscriber" (docs/ENGINES.md); the list itself must also never
/// contain `id`.
pub fn speech_transcriber_covers(code: &str) -> bool {
    let primary = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if primary == "id" {
        return false;
    }
    SPEECH_TRANSCRIBER_LANGUAGES.contains(&primary.as_str())
}

/// Looks up a model by id.
pub fn find_model(id: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|m| m.id == id)
}

// ---------------------------------------------------------------------------
// M19B: the on-disk truth behind a model row
// ---------------------------------------------------------------------------

/// What is actually on disk for one pinned model (M19B).
///
/// This is deliberately **not** `path.exists()`: a model counts only when the
/// file is present at exactly the pinned byte count and no `.part` is left
/// beside it. The sha256 was already verified by M13D when the file landed
/// ([`crate::download::install_file`]); re-hashing hundreds of megabytes on
/// every Settings frame is not something a phone should do, and the size plus
/// `.part` pair is what catches the states that really occur — an interrupted
/// transfer (a `.part` and no file) and a truncated/corrupt file (the wrong
/// size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFileState {
    /// Neither the model file nor a partial download exists.
    Absent,
    /// A `.part` is on disk: an interrupted (or in-flight) transfer. Not usable.
    Partial,
    /// A file exists, but not at the pinned size — truncated or corrupt.
    WrongSize,
    /// Present at exactly the pinned size, with no `.part` beside it.
    Verified,
}

impl ModelFileState {
    /// Whether the file can be handed to the engine.
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }

    /// The Settings row's state word.
    pub fn label(self) -> &'static str {
        match self {
            Self::Absent => "Not downloaded",
            Self::Partial => "Downloading",
            Self::WrongSize => "Stale — re-download",
            Self::Verified => "Installed",
        }
    }
}

/// Reads the disk truth for `model` under `models_dir`.
///
/// A complete file with a leftover `.part` is **not** trusted until the part is
/// swept ([`sweep_completed_parts`]): the work order's rule is "no stale
/// `.part`", and a stale part means the last attempt never reached its atomic
/// rename, so the complete file is not provably the one that was verified.
pub fn model_file_state(models_dir: &Path, model: &ModelInfo) -> ModelFileState {
    let dest = models_dir.join(model.hf_file);
    let part = crate::download::part_path(&dest);
    let part_present = std::fs::metadata(&part).is_ok_and(|meta| meta.is_file());
    match std::fs::metadata(&dest) {
        Ok(meta) if meta.is_file() => {
            if meta.len() == model.size_bytes && !part_present {
                ModelFileState::Verified
            } else if meta.len() == model.size_bytes {
                // A finished file with a leftover part: the part is debris, but
                // the row stays unverified until the sweep removes it.
                ModelFileState::Partial
            } else {
                ModelFileState::WrongSize
            }
        }
        _ if part_present => ModelFileState::Partial,
        _ => ModelFileState::Absent,
    }
}

/// Every manifest model's disk state under `models_dir`, in manifest order.
pub fn model_file_states(models_dir: &Path) -> Vec<(&'static str, ModelFileState)> {
    MODELS
        .iter()
        .map(|model| (model.id, model_file_state(models_dir, model)))
        .collect()
}

/// Removes `.part` files that sit beside a complete, pinned-size model file.
///
/// M13D renames a `.part` to the model file after its checksum verifies, so a
/// part next to a complete file is debris from an older attempt that cannot be
/// resumed (the server would 416 it). Sweeping it is what lets the strict
/// "no stale `.part`" rule report `Verified` for a good file instead of
/// `Downloading`. Returns how many parts were removed.
pub fn sweep_completed_parts(models_dir: &Path) -> usize {
    let mut removed = 0;
    for model in MODELS {
        let dest = models_dir.join(model.hf_file);
        let complete = std::fs::metadata(&dest)
            .is_ok_and(|meta| meta.is_file() && meta.len() == model.size_bytes);
        if !complete {
            continue;
        }
        let part = crate::download::part_path(&dest);
        if std::fs::remove_file(&part).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Deletes a model file and any `.part` (the Re-download action's first step).
///
/// Returns whether anything was removed. The next download then starts from
/// byte 0 instead of resuming bytes that belong to the bad copy.
pub fn remove_model_files(models_dir: &Path, model: &ModelInfo) -> bool {
    let dest = models_dir.join(model.hf_file);
    let part = crate::download::part_path(&dest);
    let removed_file = std::fs::remove_file(&dest).is_ok();
    let removed_part = std::fs::remove_file(&part).is_ok();
    removed_file || removed_part
}

/// Base URL for model/encoder downloads, respecting `SURAMAK_HF_MIRROR`.
fn hf_base() -> &'static str {
    if std::env::var("SURAMAK_HF_MIRROR").is_ok() {
        HF_MIRROR_BASE_URL
    } else {
        HF_BASE_URL
    }
}

/// Returns the download URL for a model, respecting `SURAMAK_HF_MIRROR`.
pub fn model_url(info: &ModelInfo) -> String {
    format!("{}{}", hf_base(), info.hf_file)
}

/// Returns the download URL for an encoder package, respecting `SURAMAK_HF_MIRROR`.
pub fn encoder_url(package: &EncoderPackage) -> String {
    format!("{}{}", hf_base(), package.zip_file)
}

/// Whisper.cpp's Core ML encoder directory name for a model file name.
///
/// Mirrors `whisper_get_coreml_path_encoder()` in whisper.cpp (src/whisper.cpp):
/// drop the extension, drop a trailing `-qX_X` quantization suffix, then append
/// `-encoder.mlmodelc`. That is the exact directory whisper.cpp looks for next to the
/// model file, e.g. `ggml-large-v3-turbo-q5_0.bin` → `ggml-large-v3-turbo-encoder.mlmodelc`
/// (which is why all three turbo decoders share one encoder package).
pub fn encoder_dir_name(model_file_name: &str) -> String {
    let stem = match model_file_name.rfind('.') {
        Some(pos) => &model_file_name[..pos],
        None => model_file_name,
    };
    // Match whisper.cpp's `-qx_x` suffix detection (5 bytes: '-', 'q', digit, '_', digit).
    let stem = match stem.rfind('-') {
        Some(pos) => {
            let sub = &stem[pos..];
            if sub.len() == 5 && sub.get(1..2) == Some("q") && sub.get(3..4) == Some("_") {
                &stem[..pos]
            } else {
                stem
            }
        }
        None => stem,
    };
    format!("{stem}-encoder.mlmodelc")
}

/// The Core ML encoder directory whisper.cpp will look for next to `model_path`.
pub fn encoder_dir_for(model_path: &Path) -> PathBuf {
    let name = model_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let parent = model_path.parent().unwrap_or(Path::new("."));
    parent.join(encoder_dir_name(name))
}

/// Whether the Core ML encoder directory for `model_path` is installed.
pub fn encoder_installed(model_path: &Path) -> bool {
    encoder_dir_for(model_path).is_dir()
}

/// Whether `dir` contains every file an extracted encoder package must have.
pub fn encoder_dir_ready(dir: &Path) -> bool {
    crate::download::dir_ready(dir, ENCODER_REQUIRED_FILES)
}

// ---------------------------------------------------------------------------
// M17.2: Pinned optional local SLM models (Apache-2.0 GGUFs)
// ---------------------------------------------------------------------------

/// A pinned optional local SLM GGUF model for offline polish and structured
/// meeting notes (M17.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlmModelInfo {
    pub id: &'static str,
    pub display_name: &'static str,
    pub hf_repo: &'static str,
    pub hf_file: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub license: &'static str,
    pub min_ram_bytes: u64,
    pub context_tokens: u32,
    pub translation_gate_passed: bool,
    pub role: &'static str,
}

/// Pinned Apache-2.0 GGUF candidates verified in `docs/reports/M17a-slm-feasibility.md`.
///
/// `translation_gate_passed` stays `false` until a model passes the M17.3 EN↔ID
/// bilingual evaluation gate; unpassed models are refused for local translation
/// with zero fallback to remote endpoints.
pub const SLM_MODELS: &[SlmModelInfo] = &[
    SlmModelInfo {
        id: "qwen2.5-1.5b-q4",
        display_name: "Qwen 2.5 1.5B Instruct (Q4_K_M)",
        hf_repo: "Qwen/Qwen2.5-1.5B-Instruct-GGUF",
        hf_file: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
        size_bytes: 1_117_320_736,
        sha256: "6a1a2eb6d15622bf3c96857206351ba97e1af16c30d7a74ee38970e434e9407e",
        license: "Apache-2.0",
        min_ram_bytes: 2_500_000_000,
        context_tokens: 4096,
        translation_gate_passed: false,
        role: "compact local notes & draft refinement",
    },
    SlmModelInfo {
        id: "qwen3-1.7b-q4",
        display_name: "Qwen 3 1.7B (Q4_K_M)",
        hf_repo: "unsloth/Qwen3-1.7B-GGUF",
        hf_file: "Qwen3-1.7B-Q4_K_M.gguf",
        size_bytes: 1_107_409_472,
        sha256: "b139949c5bd74937ad8ed8c8cf3d9ffb1e99c866c823204dc42c0d91fa181897",
        license: "Apache-2.0",
        min_ram_bytes: 2_500_000_000,
        context_tokens: 4096,
        translation_gate_passed: false,
        role: "compact multilingual local notes",
    },
    SlmModelInfo {
        id: "qwen2.5-3b-q4",
        display_name: "Qwen 2.5 3B Instruct (Q4_K_M)",
        hf_repo: "Qwen/Qwen2.5-3B-Instruct-GGUF",
        hf_file: "qwen2.5-3b-instruct-q4_k_m.gguf",
        size_bytes: 2_104_932_768,
        sha256: "626b4a6678b86442240e33df819e00132d3ba7dddfe1cdc4fbb18e0a9615c62d",
        license: "Apache-2.0",
        min_ram_bytes: 3_800_000_000,
        context_tokens: 4096,
        translation_gate_passed: false,
        role: "higher-quality local notes & refinement",
    },
];

/// Looks up a pinned local SLM by manifest id.
pub fn slm_by_id(id: &str) -> Option<&'static SlmModelInfo> {
    SLM_MODELS.iter().find(|m| m.id == id)
}

/// Returns the pinned download URL for a local SLM (`huggingface.co` or `hf-mirror.com`).
pub fn slm_url(m: &SlmModelInfo, mirror: bool) -> String {
    let host = if mirror {
        "https://hf-mirror.com"
    } else {
        "https://huggingface.co"
    };
    format!("{host}/{}/resolve/main/{}", m.hf_repo, m.hf_file)
}

/// Returns the on-disk path for `m` inside `dir` (typically [`crate::paths::slm_models_dir`]).
pub fn slm_path(dir: &Path, m: &SlmModelInfo) -> PathBuf {
    dir.join(m.hf_file)
}

/// Reads the disk state of a pinned local SLM under `dir`.
pub fn slm_file_state(dir: &Path, m: &SlmModelInfo) -> ModelFileState {
    let dest = slm_path(dir, m);
    let part = crate::download::part_path(&dest);
    let part_present = std::fs::metadata(&part).is_ok_and(|meta| meta.is_file());
    match std::fs::metadata(&dest) {
        Ok(meta) if meta.is_file() => {
            if meta.len() == m.size_bytes && !part_present {
                ModelFileState::Verified
            } else if meta.len() == m.size_bytes {
                ModelFileState::Partial
            } else {
                ModelFileState::WrongSize
            }
        }
        _ if part_present => ModelFileState::Partial,
        _ => ModelFileState::Absent,
    }
}

/// Removes an installed SLM file and any `.part` debris under `dir`.
/// Returns the number of files deleted (`0`, `1`, or `2`).
pub fn remove_slm_files(dir: &Path, m: &SlmModelInfo) -> Result<usize, crate::SuramakError> {
    let dest = slm_path(dir, m);
    let part = crate::download::part_path(&dest);
    let mut removed = 0usize;
    for path in [dest, part] {
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(removed)
}

/// Downloads a pinned local SLM with free-space preflight, resume, progress/cancel
/// callback, and post-download SHA-256 verification.
pub fn download_slm_with_progress(
    m: &SlmModelInfo,
    dir: &Path,
    mirror: bool,
    on_progress: &mut dyn FnMut(u64, Option<u64>) -> bool,
) -> Result<PathBuf, crate::SuramakError> {
    std::fs::create_dir_all(dir)?;
    let dest = slm_path(dir, m);

    match slm_file_state(dir, m) {
        ModelFileState::Verified => {
            if crate::download::verify_sha256(&dest, m.sha256).is_ok() {
                if !on_progress(m.size_bytes, Some(m.size_bytes)) {
                    return Err(crate::SuramakError::Cancelled);
                }
                return Ok(dest);
            }
            // Exact size on disk but bad checksum: discard corrupt copy and re-fetch.
            let _ = std::fs::remove_file(&dest);
        }
        ModelFileState::WrongSize => {
            // Truncated or mismatched file: remove so download starts cleanly.
            let _ = std::fs::remove_file(&dest);
        }
        ModelFileState::Partial | ModelFileState::Absent => {}
    }

    let part_len = std::fs::metadata(crate::download::part_path(&dest))
        .map(|meta| meta.len())
        .unwrap_or(0);
    let needed = m.size_bytes.saturating_sub(part_len);
    crate::download::check_space(dir, needed)?;

    let url = slm_url(m, mirror);
    crate::download::download_with_progress_checked(&url, &dest, m.sha256, |written| {
        on_progress(written, Some(m.size_bytes))
    })?;
    crate::download::verify_sha256(&dest, m.sha256)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_dir_name_matches_whisper_cpp_lookup() {
        assert_eq!(
            encoder_dir_name("ggml-tiny.bin"),
            "ggml-tiny-encoder.mlmodelc"
        );
        assert_eq!(
            encoder_dir_name("ggml-large-v3-turbo-q5_0.bin"),
            "ggml-large-v3-turbo-encoder.mlmodelc"
        );
        assert_eq!(
            encoder_dir_name("ggml-large-v3-turbo-q8_0.bin"),
            "ggml-large-v3-turbo-encoder.mlmodelc"
        );
        // Unquantized and extension-less names keep their stem.
        assert_eq!(
            encoder_dir_name("ggml-large-v3-turbo.bin"),
            "ggml-large-v3-turbo-encoder.mlmodelc"
        );
        assert_eq!(encoder_dir_name("custom"), "custom-encoder.mlmodelc");
        // A `-qX_X`-looking tail that is not exactly 5 bytes is not stripped.
        assert_eq!(
            encoder_dir_name("ggml-foo-q5_0x.bin"),
            "ggml-foo-q5_0x-encoder.mlmodelc"
        );
    }

    #[test]
    fn encoder_dir_for_is_next_to_the_model_file() {
        assert_eq!(
            encoder_dir_for(Path::new("/models/ggml-tiny.bin")),
            PathBuf::from("/models/ggml-tiny-encoder.mlmodelc")
        );
        assert_eq!(
            encoder_dir_for(Path::new("ggml-large-v3-turbo-q5_0.bin")),
            PathBuf::from("ggml-large-v3-turbo-encoder.mlmodelc")
        );
    }

    #[test]
    fn every_manifest_model_pins_a_full_encoder_package() {
        for m in MODELS {
            let enc = m
                .encoder
                .unwrap_or_else(|| panic!("model {} has no encoder entry", m.id));
            assert!(
                enc.zip_file.ends_with("-encoder.mlmodelc.zip"),
                "unexpected encoder file name {}",
                enc.zip_file
            );
            assert!(enc.size_bytes > 0);
            assert_eq!(
                enc.sha256.len(),
                64,
                "sha256 must be hex-64: {}",
                enc.sha256
            );
            assert!(
                enc.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "sha256 must be hex: {}",
                enc.sha256
            );
        }
    }

    #[test]
    fn turbo_variants_share_one_encoder_package() {
        let q5 = find_model("turbo-q5-0").unwrap().encoder.unwrap();
        let q8 = find_model("turbo-q8-0").unwrap().encoder.unwrap();
        let full = find_model("turbo").unwrap().encoder.unwrap();
        assert_eq!(q5.zip_file, q8.zip_file);
        assert_eq!(q5.zip_file, full.zip_file);
        // …and all three resolve to the directory whisper.cpp expects.
        for id in ["turbo-q5-0", "turbo-q8-0", "turbo"] {
            let info = find_model(id).unwrap();
            assert_eq!(
                encoder_dir_name(info.hf_file),
                "ggml-large-v3-turbo-encoder.mlmodelc"
            );
        }
    }

    #[test]
    fn encoder_url_uses_the_hf_base() {
        let enc = find_model("tiny").unwrap().encoder.unwrap();
        assert_eq!(
            encoder_url(&enc),
            format!("{HF_BASE_URL}ggml-tiny-encoder.mlmodelc.zip")
        );
    }

    // ---- M10A: the Parakeet manifest ---------------------------------------

    #[test]
    fn parakeet_pins_are_well_formed_and_cover_the_layout() {
        assert_eq!(PARAKEET.id, "parakeet");
        assert_eq!(
            PARAKEET.dir_name,
            "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8"
        );
        assert!(PARAKEET.role.contains("fast"), "role: {}", PARAKEET.role);
        // Every required file is a pinned file (the layout check cannot drift
        // from the download set).
        let pinned: Vec<&str> = PARAKEET.files.iter().map(|f| f.name).collect();
        for required in PARAKEET_REQUIRED_FILES {
            assert!(
                pinned.contains(required),
                "{required} is required but not pinned"
            );
        }
        assert_eq!(PARAKEET.files.len(), PARAKEET_REQUIRED_FILES.len());
        // The size the Settings readiness row and the install card show is the
        // sum of the pins — never a hand-copied number.
        let summed: u64 = PARAKEET.files.iter().map(|file| file.size_bytes).sum();
        assert_eq!(parakeet_total_bytes(), summed);
        assert!(
            (660_000_000..=690_000_000).contains(&parakeet_total_bytes()),
            "the published ~670 MB must match the pins: {}",
            parakeet_total_bytes()
        );
        for file in PARAKEET.files {
            assert!(file.size_bytes > 0, "{}: size", file.name);
            assert_eq!(file.sha256.len(), 64, "{}: sha256", file.name);
            assert!(
                file.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "{}: sha256 must be hex",
                file.name
            );
        }
    }

    #[test]
    fn parakeet_urls_use_the_hf_base_and_carry_every_pinned_file() {
        for file in PARAKEET.files {
            assert_eq!(
                parakeet_file_url(&PARAKEET, file.name),
                format!("{PARAKEET_HF_BASE_URL}{}", file.name)
            );
        }
        assert_eq!(
            parakeet_file_url(&PARAKEET, "encoder.int8.onnx"),
            "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/\
             resolve/main/encoder.int8.onnx"
        );
    }

    #[test]
    fn parakeet_coverage_has_25_languages_and_never_indonesian() {
        // Upstream: 25 European languages (no Indonesian — the M10A invariant).
        assert_eq!(PARAKEET.languages.len(), 25);
        assert!(
            !PARAKEET.languages.contains(&"id"),
            "the Parakeet coverage list must never contain `id`"
        );
        for covered in ["en", "de", "fr", "es", "pt", "uk", "bg"] {
            assert!(parakeet_covers(covered), "{covered} must be covered");
        }
        // The hard guard: `id` is false no matter what the list says.
        assert!(!parakeet_covers("id"));
        assert!(!parakeet_covers("ID"));
        assert!(!parakeet_covers("id-ID"));
        // Regional codes resolve to their primary subtag.
        assert!(parakeet_covers("pt-BR"));
        assert!(parakeet_covers("en-US"));
        assert!(parakeet_covers(" EN "));
        // Uncovered languages (and empty input) are false.
        for uncovered in ["", "ja", "ko", "zh", "ar", "jv", "xx"] {
            assert!(
                !parakeet_covers(uncovered),
                "{uncovered:?} must not be covered"
            );
        }
    }

    #[test]
    fn parakeet_install_detection_requires_every_file() {
        let dir = std::env::temp_dir().join(format!("suramak-parakeet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert!(!parakeet_installed(&dir), "nothing installed yet");
        let model_dir = parakeet_dir(&dir);
        std::fs::create_dir_all(&model_dir).unwrap();
        for (i, file) in PARAKEET.files.iter().enumerate() {
            std::fs::write(model_dir.join(file.name), b"x").unwrap();
            let complete = i + 1 == PARAKEET.files.len();
            assert_eq!(
                parakeet_installed(&dir),
                complete,
                "with {} of {} files the install must be {}",
                i + 1,
                PARAKEET.files.len(),
                if complete { "detected" } else { "incomplete" }
            );
        }
        // A directory named like the model file is not an install (dir_ready
        // checks files, so a stray directory cannot masquerade).
        std::fs::remove_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(model_dir.join("tokens.txt")).unwrap();
        for file in PARAKEET.files.iter().filter(|f| f.name != "tokens.txt") {
            std::fs::write(model_dir.join(file.name), b"x").unwrap();
        }
        assert!(!parakeet_installed(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_parakeet_accepts_only_the_manifest_id() {
        assert_eq!(find_parakeet("parakeet").unwrap().id, "parakeet");
        for unknown in ["tiny", "parakeet-tdt-0.6b-v3", ""] {
            assert!(find_parakeet(unknown).is_none(), "{unknown:?}");
        }
    }

    // ---- M19B: the disk truth behind a model row ----------------------------

    fn temp_models(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("suramak-model-state-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A sparse file of exactly `len` bytes: the size is real, the blocks are
    /// not (a 574 MB model must not be written to prove a size check).
    fn sparse(path: &Path, len: u64) {
        let file = std::fs::File::create(path).unwrap();
        file.set_len(len).unwrap();
    }

    #[test]
    fn a_model_counts_only_at_the_pinned_size_and_without_a_part() {
        let dir = temp_models("size");
        let model = find_model("tiny").unwrap();

        assert_eq!(
            model_file_state(&dir, model),
            ModelFileState::Absent,
            "an empty models dir has nothing"
        );

        // Truncated (or otherwise wrong-sized) file: not installed.
        std::fs::write(dir.join(model.hf_file), b"not a model").unwrap();
        assert_eq!(model_file_state(&dir, model), ModelFileState::WrongSize);

        // A `.part` alone is an interrupted transfer, never an install.
        std::fs::remove_file(dir.join(model.hf_file)).unwrap();
        std::fs::write(crate::download::part_path(&dir.join(model.hf_file)), b"x").unwrap();
        assert_eq!(model_file_state(&dir, model), ModelFileState::Partial);

        // Exact size, part still there: strict verification says no …
        sparse(&dir.join(model.hf_file), model.size_bytes);
        assert_eq!(
            model_file_state(&dir, model),
            ModelFileState::Partial,
            "a stale .part keeps the row unverified"
        );

        // … and the sweep removes the debris, after which the row is honest.
        assert_eq!(sweep_completed_parts(&dir), 1);
        assert_eq!(model_file_state(&dir, model), ModelFileState::Verified);
        assert!(model_file_state(&dir, model).is_verified());
        assert_eq!(ModelFileState::Verified.label(), "Installed");
        assert_eq!(ModelFileState::Absent.label(), "Not downloaded");

        // Re-download's first step unlinks the file and any part.
        std::fs::write(crate::download::part_path(&dir.join(model.hf_file)), b"x").unwrap();
        assert!(remove_model_files(&dir, model));
        assert_eq!(model_file_state(&dir, model), ModelFileState::Absent);
        assert!(
            !remove_model_files(&dir, model),
            "second removal is a no-op"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_scan_covers_every_manifest_model_in_order() {
        let dir = temp_models("scan");
        let states = model_file_states(&dir);
        let ids: Vec<&str> = states.iter().map(|(id, _)| *id).collect();
        let manifest: Vec<&str> = MODELS.iter().map(|model| model.id).collect();
        assert_eq!(ids, manifest);
        assert!(states
            .iter()
            .all(|(_, state)| *state == ModelFileState::Absent));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_desktop_default_constant_names_the_default_settings_model() {
        assert_eq!(DESKTOP_DEFAULT_MODEL_ID, "turbo-q5-0");
        assert_eq!(
            crate::settings::Settings::default().asr.model_id,
            DESKTOP_DEFAULT_MODEL_ID
        );
        assert_eq!(
            find_model(DESKTOP_DEFAULT_MODEL_ID).unwrap().role,
            "desktop default"
        );
        for model in MODELS {
            assert!(
                !model.role.contains("macOS"),
                "{}: no platform-confusing catalog copy on the phone",
                model.id
            );
        }
    }

    // ---- M10B: Apple SpeechTranscriber coverage ------------------------------
    #[test]
    fn speech_transcriber_coverage_has_10_languages_and_never_indonesian() {
        // macOS 26.6: 10 languages (no Indonesian — the M10B invariant).
        assert_eq!(SPEECH_TRANSCRIBER_LANGUAGES.len(), 10);
        assert!(
            !SPEECH_TRANSCRIBER_LANGUAGES.contains(&"id"),
            "the SpeechTranscriber coverage list must never contain `id`"
        );
        for covered in ["en", "es", "fr", "de", "it", "pt", "ja", "ko", "zh", "yue"] {
            assert!(
                speech_transcriber_covers(covered),
                "{covered} must be covered"
            );
        }
        // The hard guard: `id` is false no matter what the list says.
        assert!(!speech_transcriber_covers("id"));
        assert!(!speech_transcriber_covers("ID"));
        assert!(!speech_transcriber_covers("id-ID"));
        // Regional codes resolve to their primary subtag.
        assert!(speech_transcriber_covers("pt-BR"));
        assert!(speech_transcriber_covers("en-US"));
        assert!(speech_transcriber_covers("zh-Hans"));
        assert!(speech_transcriber_covers(" EN "));
        // Uncovered languages (and empty input) are false — incl. Parakeet-only
        // languages (the two fast engines cover different sets).
        for uncovered in ["", "ar", "jv", "xx", "uk", "pl", "sv"] {
            assert!(
                !speech_transcriber_covers(uncovered),
                "{uncovered:?} must not be covered"
            );
        }
    }

    // ---- M17.2: Pinned local SLM catalog ------------------------------------

    #[test]
    fn slm_catalog_pins_three_apache2_models_with_valid_hashes_and_gates_off() {
        assert_eq!(SLM_MODELS.len(), 3);
        let ids: Vec<&str> = SLM_MODELS.iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            vec!["qwen2.5-1.5b-q4", "qwen3-1.7b-q4", "qwen2.5-3b-q4"]
        );

        for m in SLM_MODELS {
            assert_eq!(slm_by_id(m.id), Some(m));
            assert_eq!(m.license, "Apache-2.0");
            assert_eq!(m.sha256.len(), 64, "{}: sha256 length", m.id);
            assert!(
                m.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "{}: sha256 hex",
                m.id
            );
            assert!(m.size_bytes > 1_000_000_000, "{}: size", m.id);
            assert!(m.min_ram_bytes >= 2_500_000_000, "{}: min_ram", m.id);
            assert_eq!(m.context_tokens, 4096);
            assert!(
                !m.translation_gate_passed,
                "{}: local translation gate must start OFF until evaluated",
                m.id
            );
            assert!(slm_url(m, false).starts_with("https://huggingface.co/"));
            assert!(slm_url(m, true).starts_with("https://hf-mirror.com/"));
            assert!(slm_url(m, false).ends_with(m.hf_file));
        }
        assert!(slm_by_id("unknown-slm").is_none());
    }

    #[test]
    fn slm_file_state_and_remove_cover_absent_partial_wrong_size_and_verified() {
        let dir = temp_models("slm");
        let m = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        let dest = slm_path(&dir, m);
        let part = crate::download::part_path(&dest);

        assert_eq!(slm_file_state(&dir, m), ModelFileState::Absent);

        std::fs::write(&dest, b"corrupt").unwrap();
        assert_eq!(slm_file_state(&dir, m), ModelFileState::WrongSize);

        std::fs::remove_file(&dest).unwrap();
        std::fs::write(&part, b"partial").unwrap();
        assert_eq!(slm_file_state(&dir, m), ModelFileState::Partial);

        sparse(&dest, m.size_bytes);
        assert_eq!(
            slm_file_state(&dir, m),
            ModelFileState::Partial,
            "leftover .part keeps file unverified"
        );

        std::fs::remove_file(&part).unwrap();
        assert_eq!(slm_file_state(&dir, m), ModelFileState::Verified);

        std::fs::write(&part, b"debris").unwrap();
        assert_eq!(remove_slm_files(&dir, m).unwrap(), 2);
        assert_eq!(slm_file_state(&dir, m), ModelFileState::Absent);
        assert_eq!(remove_slm_files(&dir, m).unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
