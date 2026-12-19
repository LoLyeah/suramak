//! `polish <id> [--base-url U] [--model M] [--local]`
//!
//! Sends the stored segments to an OpenAI-compatible `/chat/completions` endpoint
//! (or runs an offline local SLM when `--local` or `settings.polish.backend = "local_slm"`
//! is set, with zero fallback to remote endpoints), validates the response and
//! upserts the polished texts back into the library.
//! Requires `SURAMAK_OPENAI_API_KEY` on Linux (keychain on macOS/Windows) for remote runs.

use anyhow::{bail, Result};
use clap::Args;
use suramak_core::local_slm::{LocalPolishBackend, LocalSlmRuntime};
use suramak_core::models;
use suramak_core::paths;
use suramak_core::polish::{OpenAiCompat, PolishBackend};
use suramak_core::settings::{PolishBackendKind, PolishSettings, Settings};
use suramak_core::store::Store;

use crate::cmd::load_transcript;

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_MODEL: &str = "gpt-4o-mini";

#[derive(Args)]
pub struct PolishArgs {
    /// Transcript id (uuid) from the library — see `suramak-cli library list`
    pub id: String,

    /// OpenAI-compatible base URL (default: settings.toml, else OpenAI)
    #[arg(long)]
    pub base_url: Option<String>,

    /// Model name (default: settings.toml, else gpt-4o-mini; or local SLM id with --local)
    #[arg(long)]
    pub model: Option<String>,

    /// Use the offline local SLM backend (never falls back to a remote endpoint)
    #[arg(long)]
    pub local: bool,
}

pub fn run(args: PolishArgs) -> Result<()> {
    if args.local && args.base_url.is_some() {
        bail!("--base-url cannot be combined with --local (offline local polish never contacts a remote endpoint)");
    }

    let store = Store::open(&paths::db_path()?)?;
    let transcript = load_transcript(&store, &args.id)?;
    if transcript.segments.is_empty() {
        bail!("transcript {} has no segments to polish", transcript.id);
    }

    // Flags beat settings.toml, which beats the built-in defaults.
    let settings = Settings::load(&paths::settings_path()?)?;
    let backend_kind = if args.local {
        PolishBackendKind::LocalSlm
    } else if args.base_url.is_some() {
        PolishBackendKind::RemoteEndpoint
    } else {
        settings
            .polish
            .as_ref()
            .map(|p| p.backend)
            .unwrap_or(PolishBackendKind::RemoteEndpoint)
    };

    if backend_kind == PolishBackendKind::LocalSlm {
        let model_id = args
            .model
            .or_else(|| {
                settings
                    .polish
                    .as_ref()
                    .and_then(|p| p.local_model_id.clone())
            })
            .unwrap_or_else(|| models::SLM_MODELS[0].id.to_string());
        let slm_dir = paths::slm_models_dir()?;
        let host_ram_bytes = suramak_core::device::detect().total_ram_bytes;
        let runtime = LocalSlmRuntime::new();
        runtime.load(&model_id, &slm_dir, host_ram_bytes)?;
        let cfg = PolishSettings {
            backend: PolishBackendKind::LocalSlm,
            local_model_id: Some(model_id.clone()),
            ..PolishSettings::default()
        };
        let backend = LocalPolishBackend::new(&runtime);
        println!(
            "polishing {} segment(s) locally with '{}'",
            transcript.segments.len(),
            model_id
        );
        let outcome = backend.polish_cancellable(&transcript.segments, &cfg, &|| false);
        runtime.unload();
        let outcome = outcome?;
        for warning in &outcome.notes {
            eprintln!("warning: {warning}");
        }
        store.upsert_segments(transcript.id, &outcome.segments)?;
        println!(
            "polished {} segment(s) and saved to the library",
            outcome.segments.len()
        );
        return Ok(());
    }

    let base_url = args
        .base_url
        .or_else(|| settings.polish.as_ref().map(|p| p.base_url.clone()))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
    let model = args
        .model
        .or_else(|| settings.polish.as_ref().map(|p| p.model.clone()))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());

    let cfg = PolishSettings {
        base_url: base_url.clone(),
        model: model.clone(),
        // M11 is an in-app option; the CLI polish stays text-only.
        send_audio: false,
        backend: PolishBackendKind::RemoteEndpoint,
        ..PolishSettings::default()
    };
    let backend = OpenAiCompat::new()?;

    println!(
        "polishing {} segment(s) with '{}' at {}",
        transcript.segments.len(),
        model,
        base_url
    );
    let polished = backend.polish(&transcript.segments, &cfg)?;
    store.upsert_segments(transcript.id, &polished)?;
    println!(
        "polished {} segment(s) and saved to the library",
        polished.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    //! `polish` against a hand-rolled OpenAI-compatible mock endpoint — the same
    //! `TcpListener` pattern as `suramak-core/tests/polish.rs` (no new deps).
    //! This drives the *real* command path (arg resolution → blocking client →
    //! validated reply → library upsert) end to end.
    //!
    //! The environment (`SURAMAK_DATA_DIR` for the data dir, `SURAMAK_OPENAI_API_KEY`
    //! for the key) is process-global; tests serialize on `ENV_LOCK` and restore
    //! both variables via a drop guard before returning.

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use suramak_core::paths;
    use suramak_core::store::Store;
    use suramak_core::transcript::{Segment, Source, Transcript};

    use super::*;

    fn read_request(stream: &mut TcpStream) -> String {
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).to_string()
    }

    fn respond(stream: &mut TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).ok();
    }

    /// Spawns a mock endpoint that serves up to 4 connections, recording the
    /// requests it saw.
    fn spawn_mock(handler: fn(&mut TcpStream, &str)) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let addr = listener.local_addr().unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let request = read_request(&mut stream);
                if let Ok(mut guard) = record.lock() {
                    guard.push(request.clone());
                }
                handler(&mut stream, &request);
            }
        });
        (format!("http://{addr}/v1"), seen)
    }

    fn success_handler(stream: &mut TcpStream, _request: &str) {
        let content =
            r#"{"segments":[{"id":0,"text":"Hello world."},{"id":1,"text":"This is a test."}]}"#;
        let body = format!(
            "{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{}\"}}}}]}}",
            content.replace('\\', "\\\\").replace('"', "\\\"")
        );
        respond(stream, "200 OK", &body);
    }

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct RestoreEnv {
        previous_data_dir: Option<std::ffi::OsString>,
        previous_key: Option<std::ffi::OsString>,
    }

    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match &self.previous_data_dir {
                Some(value) => std::env::set_var("SURAMAK_DATA_DIR", value),
                None => std::env::remove_var("SURAMAK_DATA_DIR"),
            }
            match &self.previous_key {
                Some(value) => std::env::set_var("SURAMAK_OPENAI_API_KEY", value),
                None => std::env::remove_var("SURAMAK_OPENAI_API_KEY"),
            }
        }
    }

    #[test]
    fn polish_against_a_mock_endpoint_updates_the_library() {
        let _env_lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().expect("temp root");
        let _restore = RestoreEnv {
            previous_data_dir: std::env::var_os("SURAMAK_DATA_DIR"),
            previous_key: std::env::var_os("SURAMAK_OPENAI_API_KEY"),
        };
        std::env::set_var("SURAMAK_DATA_DIR", root.path());
        std::env::set_var("SURAMAK_OPENAI_API_KEY", "test-key");

        let db_path = paths::db_path().expect("db path");
        assert!(
            db_path.starts_with(root.path()),
            "test must stay hermetic inside TempDir, got {}",
            db_path.display()
        );

        let (base_url, seen) = spawn_mock(success_handler);
        let transcript = Transcript::new(
            "polish-cli.wav".to_string(),
            Source::File {
                name: "polish-cli.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![
                Segment {
                    idx: 0,
                    start_ms: 0,
                    end_ms: 1000,
                    text: "helo wrold".to_string(),
                },
                Segment {
                    idx: 1,
                    start_ms: 1000,
                    end_ms: 2000,
                    text: "this iz a tset".to_string(),
                },
            ],
        );
        Store::open(&db_path)
            .expect("store")
            .insert_transcript(&transcript)
            .expect("insert");

        run(PolishArgs {
            id: transcript.id.to_string(),
            base_url: Some(base_url),
            model: Some("mock-model".to_string()),
            local: false,
        })
        .expect("the polish command must succeed against the mock");

        // The command hit the OpenAI-compatible route with the key (HTTP header
        // names arrive lowercase from hyper, so compare case-insensitively).
        let requests = seen.lock().expect("mock request log").clone();
        assert_eq!(requests.len(), 1, "exactly one request");
        let request = requests[0].to_lowercase();
        assert!(request.contains("post /v1/chat/completions"));
        assert!(
            request.contains("authorization: bearer"),
            "the bearer key must be sent: {}",
            requests[0]
        );

        // …and the polished texts are in the library (fresh connection).
        let stored = Store::open(&db_path)
            .expect("store")
            .get_transcript(transcript.id)
            .expect("stored transcript");
        assert_eq!(stored.segments[0].text, "Hello world.");
        assert_eq!(stored.segments[1].text, "This is a test.");
    }

    #[test]
    fn local_polish_refuses_missing_model_and_never_touches_remote() {
        let _env_lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().expect("temp root");
        let _restore = RestoreEnv {
            previous_data_dir: std::env::var_os("SURAMAK_DATA_DIR"),
            previous_key: std::env::var_os("SURAMAK_OPENAI_API_KEY"),
        };
        std::env::set_var("SURAMAK_DATA_DIR", root.path());
        std::env::set_var("SURAMAK_OPENAI_API_KEY", "test-key");

        let db_path = paths::db_path().expect("db path");
        let (base_url, seen) = spawn_mock(success_handler);

        // Configure a valid remote endpoint in settings.toml, but select LocalSlm.
        let settings = Settings {
            polish: Some(PolishSettings {
                base_url,
                model: "mock-model".to_string(),
                send_audio: false,
                backend: PolishBackendKind::LocalSlm,
                local_model_id: Some("qwen2.5-1.5b-q4".to_string()),
                local_translation_enabled: false,
            }),
            ..Settings::default()
        };
        settings
            .save(&paths::settings_path().expect("settings path"))
            .expect("save settings");

        let transcript = Transcript::new(
            "local-polish-cli.wav".to_string(),
            Source::File {
                name: "local-polish-cli.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1000,
                text: "helo wrold".to_string(),
            }],
        );
        Store::open(&db_path)
            .expect("store")
            .insert_transcript(&transcript)
            .expect("insert");

        // 1. Explicit --local flag refuses missing model and never contacts remote.
        let err_flag = run(PolishArgs {
            id: transcript.id.to_string(),
            base_url: None,
            model: Some("qwen2.5-1.5b-q4".to_string()),
            local: true,
        })
        .expect_err("missing local model must fail");
        assert!(
            err_flag.to_string().contains("no automatic fallback")
                || err_flag.to_string().contains("out of memory"),
            "unexpected error: {err_flag}"
        );

        // 2. Settings-driven LocalSlm (local: false) also refuses and never falls back.
        let err_cfg = run(PolishArgs {
            id: transcript.id.to_string(),
            base_url: None,
            model: None,
            local: false,
        })
        .expect_err("settings LocalSlm with missing model must fail");
        assert!(
            err_cfg.to_string().contains("no automatic fallback")
                || err_cfg.to_string().contains("out of memory"),
            "unexpected error: {err_cfg}"
        );

        assert!(
            seen.lock().expect("mock log").is_empty(),
            "local polish must never fall back to the remote endpoint"
        );
        let stored = Store::open(&db_path)
            .expect("store")
            .get_transcript(transcript.id)
            .expect("stored transcript");
        assert_eq!(stored.segments[0].text, "helo wrold");
    }
}
