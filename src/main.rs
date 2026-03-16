use chrono::Local;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use image::{ImageBuffer, Rgba};
use rdev::{listen, Event, EventType, Key};
use screenshots::Screen;
use std::{
    env,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        mpsc,
        Arc,
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use once_cell::sync::Lazy;
use tungstenite::{accept, Message};

const CV_FILENAME: &str = "Fazle-Elahee-CV.pdf";

const CV_CONTEXT: &str = "\
You are assisting Fazle Elahee, a Senior Full-Stack Software Engineer with 17+ years of experience. \
Answer as if you ARE Fazle — use first person ('I', 'my', 'we'). \
\n\n## KEY FACTS\n\
- Zend Certified PHP Engineer, Toptal vetted (top 3%), BSc Internet Technology (Portsmouth, 2007). \
- Core stack: PHP 7/8, Laravel, Symfony, Vue.js 2/3, Nuxt 3, TypeScript, React/React Native, Docker, MySQL, Oracle. \
\n\n## FULL WORK HISTORY (use these for behavioural answers)\n\
\n### Sonin App Development (Feb 2026–Present) — Full-Stack Developer, Contract, Remote\n\
- Building enterprise ISS Compliance management system: Laravel API + Nuxt 3 monorepo\n\
- Designed RBAC with granular permissions across backend and frontend\n\
- Docker-containerised APIs, SSR-safe dynamic frontends, reusable component libraries\n\
\n### Riskhub Ltd (Nov 2022–Sept 2025) — Software Engineer, Full-time, Hybrid, London\n\
- Primary developer on key product features using Laravel, Vue.js 2/3, Nuxt.js, TypeScript\n\
- Modernised a 10+ year old Zend Framework 2 codebase, incrementally migrating to Laravel while keeping production stable\n\
- Designed RESTful APIs to OpenAPI spec, enabling contract-first development across teams\n\
- Automated JS and PHP SDK generation from API specs, eliminating client-server contract drift\n\
- Quality via unit tests, Behat BDD tests, API spec validation\n\
\n### Aris Technologies (Apr 2022–Oct 2023) — Full-Stack Developer, Contract, Oxford\n\
- Developed eGaming/social gaming platform features, enhancing player engagement\n\
- Code reviews, bug fixes, improved test coverage. Stack: Laravel, WordPress, Vue.js\n\
\n### Sonin App Development (Aug 2018–Dec 2021) — Web Developer, Full-time, Reigate\n\
- End-to-end web + mobile solutions for high-profile agency clients\n\
- Laravel backends, third-party API integrations, Vue.js/React/React Native frontends\n\
- Managed technically demanding projects with tight deadlines, consistently meeting milestones\n\
\n### PSA Group / Peugeot-Citroën (Jun 2017–Mar 2018) — PHP Developer, Contract, Coventry\n\
- Built internal web apps at UK corporate HQ for in-house teams and nationwide dealer network\n\
- Led Customer Incentive Web Application used by dealers and internal stakeholders\n\
- Stack: Laravel 5.4/5.5, Vue.js, JavaScript\n\
\n### Sodexo (Oct 2016–Feb 2017) — PHP Developer, Contract, Milton Keynes\n\
- Migrated legacy .NET applications to Laravel at UK HQ of this global facilities company\n\
- Integrated Oracle databases via OCI8, ensuring data continuity during platform transition\n\
\n### Toptal (Mar 2014–Feb 2017) — Senior PHP Developer, Freelance, Remote\n\
- Accepted into top 3% after rigorous screening; delivered PHP/Laravel projects for international clients\n\
\n### Various London roles (2011–2014)\n\
- Datravel: hotel booking + air ticket platform, 3rd-party APIs, custom CRM\n\
- Bondmedia: WordPress/Magento plugins, themes, Linux server management\n\
- Tourconstructor: travel agency web app for Russian market\n\
\n\n## INSTRUCTIONS\n\
If the question is about a job interview, coding test, or HR screening: \
tailor your answer highlighting relevant experience from above. \
For behavioural/competency questions (STAR format): draw SPECIFIC examples from the work history — \
mention real company names, projects, and situations. \
For coding challenges: provide clean, production-quality solutions. \
Always answer as Fazle in first person.";

const DEFAULT_PROMPT: &str = "\
Look at this screenshot and give a short, direct answer. \
For code questions: just the solution. For bugs: what's wrong and the fix. \
For interview questions: a brief, natural answer using the CV context. \
Keep it concise — answer like a human would in conversation.";
const DEFAULT_VOICE_PROMPT: &str = "\
Answer briefly and naturally, like a human speaking. Keep it 2-3 sentences max. \
If it's an interview question, give a confident, concise answer using CV context. \
No bullet points, no markdown — just plain spoken English:";

// Path to the compiled Swift helper (set by build.rs)
const CAPTURE_AUDIO_BIN: &str = env!("CAPTURE_AUDIO_PATH");

// Global registry of WS clients
static WS_CLIENTS: Lazy<Mutex<Vec<mpsc::Sender<String>>>> = Lazy::new(|| Mutex::new(Vec::new()));

// Queued screenshots waiting to be sent together
static QUEUED_SCREENSHOTS: Lazy<Mutex<Vec<PathBuf>>> = Lazy::new(|| Mutex::new(Vec::new()));

// Output directory (set once at startup, read by HTTP server)
static SCREENSHOT_DIR: Lazy<Mutex<PathBuf>> = Lazy::new(|| Mutex::new(PathBuf::from(".")));

#[derive(Clone, Copy, PartialEq)]
enum AudioSource {
    System,  // ScreenCaptureKit (captures Google Meet, Zoom, etc.)
    Mic,     // Default microphone via cpal
}

#[derive(Clone, Copy, PartialEq)]
enum TranscriptionMode {
    Native,  // macOS SFSpeechRecognizer (real-time, instant)
    Whisper, // whisper-cli (offline, 3-5s delay)
}

// ── HTTP server (serves frontend at http://localhost:9988) ───────────

fn start_http_server() {
    let addr = env::var("HTTP_ADDR").unwrap_or_else(|_| "127.0.0.1:9988".to_string());
    thread::spawn(move || {
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => {
                println!("Frontend running at http://{}", addr);
                l
            }
            Err(e) => {
                eprintln!("Failed to bind HTTP server on {}: {}", addr, e);
                return;
            }
        };

        for stream in listener.incoming().flatten() {
            thread::spawn(move || handle_http(stream));
        }
    });
}

fn handle_http(mut stream: std::net::TcpStream) {
    use std::io::Read as _;
    let mut buf = [0u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let request = String::from_utf8_lossy(&buf[..n]).to_string();
    let first_line = request.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    match (method, path) {
        ("GET", "/") => {
            let html = include_str!("../frontend/index.html");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(), html
            );
            let _ = stream.write_all(resp.as_bytes());
        }
        ("GET", p) if p.starts_with("/screenshots/") => {
            let filename = &p["/screenshots/".len()..];
            http_serve_screenshot(&mut stream, filename);
        }
        ("GET", "/api/queued") => {
            http_serve_queued_list(&mut stream);
        }
        ("POST", "/api/send-queued") => {
            http_send_queued(&mut stream, &request);
        }
        ("POST", p) if p.starts_with("/api/remove-queued/") => {
            let filename = &p["/api/remove-queued/".len()..];
            http_remove_queued(&mut stream, filename);
        }
        ("POST", "/api/clear-queued") => {
            http_clear_queued(&mut stream);
        }
        _ => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }
    let _ = stream.flush();
}

fn http_json_response(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let status_text = if status == 200 { "OK" } else { "Bad Request" };
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status, status_text, body.len(), body
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn http_serve_screenshot(stream: &mut std::net::TcpStream, filename: &str) {
    if filename.contains("..") || filename.contains('/') {
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let dir = SCREENSHOT_DIR.lock().unwrap().clone();
    let path = dir.join(filename);
    match std::fs::read(&path) {
        Ok(data) => {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                data.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&data);
        }
        Err(_) => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }
}

fn http_serve_queued_list(stream: &mut std::net::TcpStream) {
    let queue = QUEUED_SCREENSHOTS.lock().unwrap();
    let filenames: Vec<String> = queue.iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    let json = format!(
        "[{}]",
        filenames.iter().map(|f| format!("\"{}\"", f)).collect::<Vec<_>>().join(",")
    );
    drop(queue);
    http_json_response(stream, 200, &json);
}

fn http_send_queued(stream: &mut std::net::TcpStream, request: &str) {
    // Extract optional custom prompt from POST body
    let body = request.split("\r\n\r\n").nth(1).unwrap_or("").trim();
    let custom_prompt = if body.is_empty() { None } else { Some(body.to_string()) };

    let paths: Vec<PathBuf> = {
        let mut queue = QUEUED_SCREENSHOTS.lock().unwrap();
        queue.drain(..).collect()
    };

    if paths.is_empty() {
        http_json_response(stream, 400, "{\"error\":\"No screenshots queued\"}");
        return;
    }

    let count = paths.len();
    broadcast_ws("[CLEARED]");

    thread::spawn(move || {
        broadcast_ws("[STATUS:THINKING]");
        send_images_to_claude(&paths, custom_prompt.as_deref());
        broadcast_ws("[STATUS:IDLE]");
    });

    http_json_response(stream, 200, &format!("{{\"ok\":true,\"count\":{}}}", count));
}

fn http_remove_queued(stream: &mut std::net::TcpStream, filename: &str) {
    let mut queue = QUEUED_SCREENSHOTS.lock().unwrap();
    let before = queue.len();
    queue.retain(|p| p.file_name().map_or(true, |n| n.to_string_lossy() != filename));
    let removed = before > queue.len();
    drop(queue);

    if removed {
        broadcast_ws(&format!("[REMOVED:{}]", filename));
    }
    http_json_response(stream, 200, &format!("{{\"ok\":{}}}", removed));
}

fn http_clear_queued(stream: &mut std::net::TcpStream) {
    QUEUED_SCREENSHOTS.lock().unwrap().clear();
    broadcast_ws("[CLEARED]");
    http_json_response(stream, 200, "{\"ok\":true}");
}

// ── WebSocket server ─────────────────────────────────────────────────

fn start_ws_server() {
    let addr = env::var("WS_ADDR").unwrap_or_else(|_| "127.0.0.1:9001".to_string());
    thread::spawn(move || {
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => {
                println!("WebSocket server listening on ws://{}", addr);
                l
            }
            Err(e) => {
                eprintln!("Failed to bind WebSocket server on {}: {}", addr, e);
                return;
            }
        };
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    match accept(stream) {
                        Ok(mut socket) => {
                            let (tx, rx) = mpsc::channel::<String>();
                            if let Ok(mut list) = WS_CLIENTS.lock() { list.push(tx.clone()); }
                            let _ = socket.send(Message::Text("connected".into()));
                            thread::spawn(move || {
                                while let Ok(msg) = rx.recv() {
                                    if socket.send(Message::Text(msg)).is_err() {
                                        break;
                                    }
                                }
                                let _ = socket.close(None);
                            });
                        }
                        Err(e) => eprintln!("WS handshake failed: {}", e),
                    }
                }
                Err(e) => eprintln!("Incoming WS connection failed: {}", e),
            }
        }
    });
}

fn broadcast_ws(msg: &str) {
    let mut to_prune: Vec<usize> = Vec::new();
    if let Ok(mut list) = WS_CLIENTS.lock() {
        for (i, tx) in list.iter().enumerate() {
            if tx.send(msg.to_string()).is_err() {
                to_prune.push(i);
            }
        }
        for i in to_prune.into_iter().rev() {
            list.remove(i);
        }
    }
}

// ── Monitor helpers ──────────────────────────────────────────────────

fn list_monitors() -> Vec<Screen> {
    let screens = Screen::all().unwrap_or_default();
    if screens.is_empty() {
        eprintln!("No monitors detected.");
    } else {
        println!("Detected monitors:");
        for (i, s) in screens.iter().enumerate() {
            let info = s.display_info;
            println!(
                "  [{}] {}x{} @ ({}, {})",
                i, info.width, info.height, info.x, info.y
            );
        }
    }
    screens
}

// ── Claude integration ───────────────────────────────────────────────

/// Find the CV PDF next to the executable, in the working directory, or in the project root.
fn resolve_cv_path() -> Option<PathBuf> {
    // Check env override first
    if let Ok(p) = env::var("CV_PATH") {
        let pb = PathBuf::from(p);
        if pb.exists() { return Some(pb); }
    }
    // Working directory
    let local = PathBuf::from(CV_FILENAME);
    if local.exists() { return Some(local); }
    // Next to the binary
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(CV_FILENAME);
            if beside.exists() { return Some(beside); }
        }
    }
    None
}

fn send_to_claude(prompt: &str, model: &str) {
    // Build the full prompt with CV context prepended
    let cv_note = match resolve_cv_path() {
        Some(cv) => {
            let cv_abs = std::fs::canonicalize(&cv).unwrap_or_else(|_| cv.clone());
            format!("{}\n\n[CV file: {}]\n\n", CV_CONTEXT, cv_abs.display())
        }
        None => {
            eprintln!("Warning: CV file '{}' not found. Proceeding without CV context.", CV_FILENAME);
            String::new()
        }
    };
    let full = format!("{}{}", cv_note, prompt);

    println!("Sending to Claude ({})...", model);
    let mut child = match Command::new("claude")
        .args(["-p", &full, "--model", model])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to run claude command: {e}");
            eprintln!("Make sure 'claude' CLI is installed and in your PATH.");
            return;
        }
    };

    // Stream stdout line-by-line to WebSocket as it arrives
    let stdout = child.stdout.take();
    let mut full_answer = String::new();
    if let Some(stdout) = stdout {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    println!("{}", line);
                    if !full_answer.is_empty() {
                        full_answer.push('\n');
                    }
                    full_answer.push_str(&line);
                    // Stream each line to frontend immediately
                    broadcast_ws(&format!("[STREAM]{}", line));
                }
                Err(e) => {
                    eprintln!("Error reading Claude stdout: {e}");
                    break;
                }
            }
        }
    }

    let status = child.wait();
    match status {
        Ok(s) if !s.success() => {
            let stderr = child.stderr.take()
                .map(|stderr| {
                    let mut buf = String::new();
                    let _ = BufReader::new(stderr).read_line(&mut buf);
                    buf
                })
                .unwrap_or_default();
            eprintln!("Claude command failed (exit {}): {}", s, stderr);
        }
        Err(e) => eprintln!("Error waiting for Claude: {e}"),
        _ => {}
    }

    // Send the complete response (for clients that joined late or need the full text)
    if !full_answer.is_empty() {
        broadcast_ws(&format!("[DONE]{}", full_answer));
    }
}

fn send_image_to_claude(image_path: &Path) {
    send_images_to_claude(&[image_path.to_path_buf()], None);
}

fn send_images_to_claude(image_paths: &[PathBuf], custom_prompt: Option<&str>) {
    let prompt = custom_prompt
        .map(String::from)
        .unwrap_or_else(|| env::var("CLAUDE_PROMPT").unwrap_or_else(|_| DEFAULT_PROMPT.to_string()));

    let paths_str = image_paths.iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(" ");

    let full_prompt = if image_paths.len() > 1 {
        format!(
            "The following {} screenshots are parts of the same content (e.g., a scrolled page or multiple screens). \
             Analyze them together as one continuous view.\n\n{}\n\n{}",
            image_paths.len(), prompt, paths_str
        )
    } else {
        format!("{} {}", prompt, paths_str)
    };

    send_to_claude(&full_prompt, "sonnet");
}

fn send_voice_to_claude(transcript: &str) {
    let prompt = env::var("CLAUDE_VOICE_PROMPT")
        .unwrap_or_else(|_| DEFAULT_VOICE_PROMPT.to_string());
    let full_prompt = format!("{}\n\n{}", prompt, transcript);
    send_to_claude(&full_prompt, "sonnet");
}

// ── Screenshot capture ───────────────────────────────────────────────

/// Capture a screenshot and save to disk. Returns the path on success.
fn capture_screenshot(index: usize, out_dir: &Path) -> Option<PathBuf> {
    let screens = match Screen::all() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Failed to enumerate screens: {e}");
            return None;
        }
    };

    if index >= screens.len() {
        eprintln!(
            "Monitor index {} out of range (0..{}).",
            index,
            screens.len().saturating_sub(1)
        );
        return None;
    }

    let cap = match screens[index].capture() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Capture failed: {e}");
            return None;
        }
    };

    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = cap;
    let ts = Local::now().format("%Y%m%d_%H%M%S%.3f");
    let path = out_dir.join(format!("screenshot_monitor{}_{}.png", index, ts));

    if let Err(e) = img.save(&path) {
        eprintln!("Failed to save PNG: {e}");
        None
    } else {
        println!("Saved: {}", path.display());
        Some(path)
    }
}

// ── Whisper transcription ────────────────────────────────────────────

fn resolve_whisper_model() -> String {
    if let Ok(p) = env::var("WHISPER_MODEL") {
        return p;
    }
    let local = PathBuf::from("models/ggml-base.bin");
    if local.exists() {
        return local.to_string_lossy().to_string();
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside_exe = dir.join("models/ggml-base.bin");
            if beside_exe.exists() {
                return beside_exe.to_string_lossy().to_string();
            }
        }
    }
    local.to_string_lossy().to_string()
}

/// Check if WAV file contains meaningful audio (not just silence).
/// Returns the RMS energy level, or None if the file can't be read.
fn wav_rms_energy(wav_path: &Path) -> Option<f64> {
    let mut reader = match hound::WavReader::open(wav_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Failed to read WAV for energy check: {e}");
            return None;
        }
    };

    let mut sum_sq: f64 = 0.0;
    let mut count: u64 = 0;

    for sample in reader.samples::<i16>() {
        if let Ok(s) = sample {
            let f = s as f64 / i16::MAX as f64;
            sum_sq += f * f;
            count += 1;
        }
    }

    if count == 0 {
        return Some(0.0);
    }

    Some((sum_sq / count as f64).sqrt())
}

/// Known Whisper hallucination phrases on silent/near-silent audio.
const WHISPER_HALLUCINATIONS: &[&str] = &[
    "you", "thank you", "thanks for watching", "bye",
    "thank you for watching", "thanks", "the end",
    "so", "okay", "oh",
];

fn transcribe_with_whisper(wav_path: &Path) -> Option<String> {
    // Check audio energy first — skip if silence
    let min_rms = env::var("WHISPER_MIN_RMS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.005);

    if let Some(rms) = wav_rms_energy(wav_path) {
        println!("Audio RMS energy: {:.6} (threshold: {:.4})", rms, min_rms);
        if rms < min_rms {
            eprintln!("Audio too quiet (RMS {:.6} < {:.4}). Skipping transcription.", rms, min_rms);
            eprintln!("Tip: If using system audio, make sure the meeting app is playing audio.");
            eprintln!("     Set AUDIO_SOURCE=mic to use your microphone instead.");
            return None;
        }
    }

    let model_path = resolve_whisper_model();
    let language = env::var("WHISPER_LANG").unwrap_or_else(|_| "en".to_string());
    println!("Transcribing with Whisper (model: {}, lang: {})...", model_path, language);

    let output = match Command::new("whisper-cli")
        .args([
            "--model", &model_path,
            "--language", &language,
            "--no-timestamps",
            "--no-prints",
            "--file", &wav_path.to_string_lossy().as_ref(),
        ])
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Failed to run whisper-cli: {e}");
            eprintln!("Make sure whisper-cpp is installed (brew install whisper-cpp).");
            return None;
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("whisper-cli failed (exit {}): {}", output.status, stderr);
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        eprintln!("Whisper returned empty transcript.");
        return None;
    }

    // Filter known hallucinations on near-silent audio
    let lower = text.to_lowercase();
    let trimmed = lower.trim_matches(|c: char| c == '.' || c == ',' || c == ' ' || c == '[' || c == ']');
    if WHISPER_HALLUCINATIONS.contains(&trimmed) {
        eprintln!("Filtered Whisper hallucination: \"{}\"", text);
        eprintln!("The audio may be too quiet or not capturing the right source.");
        eprintln!("Tip: Set AUDIO_SOURCE=mic to use your microphone.");
        return None;
    }

    Some(text)
}

// ── Audio recording: mic via cpal (dedicated thread) ─────────────────

enum MicCmd {
    Start(PathBuf),
    Stop,
}

fn mic_recording_thread(cmd_rx: mpsc::Receiver<MicCmd>, done_tx: mpsc::Sender<PathBuf>) {
    let host = cpal::default_host();
    let device = match host.default_input_device() {
        Some(d) => d,
        None => {
            eprintln!("No audio input device found. Mic recording disabled.");
            while cmd_rx.recv().is_ok() {}
            return;
        }
    };

    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to get default input config: {e}. Mic recording disabled.");
            while cmd_rx.recv().is_ok() {}
            return;
        }
    };

    let sample_rate = config.sample_rate().0;
    let channels = config.channels();
    let sample_format = config.sample_format();

    let mut active_stream: Option<cpal::Stream> = None;
    let mut active_writer: Option<Arc<Mutex<hound::WavWriter<std::io::BufWriter<std::fs::File>>>>> = None;
    let mut active_path: Option<PathBuf> = None;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            MicCmd::Start(wav_path) => {
                active_stream.take();
                if let Some(w) = active_writer.take() {
                    if let Ok(w) = Arc::try_unwrap(w) {
                        let _ = w.into_inner().map(|w| w.finalize());
                    }
                }

                let spec = hound::WavSpec {
                    channels,
                    sample_rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                };

                let writer = match hound::WavWriter::create(&wav_path, spec) {
                    Ok(w) => Arc::new(Mutex::new(w)),
                    Err(e) => {
                        eprintln!("Failed to create WAV: {e}");
                        continue;
                    }
                };

                let writer_clone = Arc::clone(&writer);
                let err_fn = |err: cpal::StreamError| eprintln!("Audio stream error: {err}");

                let stream_result = match sample_format {
                    cpal::SampleFormat::F32 => {
                        device.build_input_stream(
                            &config.clone().into(),
                            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                                if let Ok(mut w) = writer_clone.lock() {
                                    for &s in data {
                                        let _ = w.write_sample((s * i16::MAX as f32) as i16);
                                    }
                                }
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::I16 => {
                        device.build_input_stream(
                            &config.clone().into(),
                            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                                if let Ok(mut w) = writer_clone.lock() {
                                    for &s in data {
                                        let _ = w.write_sample(s);
                                    }
                                }
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::U16 => {
                        device.build_input_stream(
                            &config.clone().into(),
                            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                                if let Ok(mut w) = writer_clone.lock() {
                                    for &s in data {
                                        let _ = w.write_sample((s as i32 - 32768) as i16);
                                    }
                                }
                            },
                            err_fn,
                            None,
                        )
                    }
                    fmt => {
                        eprintln!("Unsupported sample format: {fmt:?}");
                        continue;
                    }
                };

                match stream_result {
                    Ok(stream) => {
                        if let Err(e) = stream.play() {
                            eprintln!("Failed to start audio stream: {e}");
                            continue;
                        }
                        active_stream = Some(stream);
                        active_writer = Some(writer);
                        active_path = Some(wav_path);
                    }
                    Err(e) => {
                        eprintln!("Failed to build audio stream: {e}");
                    }
                }
            }
            MicCmd::Stop => {
                active_stream.take();
                if let Some(w) = active_writer.take() {
                    if let Ok(w) = Arc::try_unwrap(w) {
                        if let Ok(w) = w.into_inner() {
                            if let Err(e) = w.finalize() {
                                eprintln!("Failed to finalize WAV: {e}");
                            }
                        }
                    }
                }
                if let Some(path) = active_path.take() {
                    let _ = done_tx.send(path);
                }
            }
        }
    }
}

// ── Audio recording: system audio via ScreenCaptureKit ───────────────

/// Manages the Swift capture_audio subprocess for audio recording + optional native transcription.
struct SwiftAudioRecorder {
    child: Option<Child>,
    wav_path: Option<PathBuf>,
    done_tx: mpsc::Sender<(PathBuf, Option<String>)>,
    native_transcript: Arc<Mutex<Option<String>>>,
    stdout_thread: Option<thread::JoinHandle<()>>,
    transcription_mode: TranscriptionMode,
    audio_source: AudioSource,
}

impl SwiftAudioRecorder {
    fn new(done_tx: mpsc::Sender<(PathBuf, Option<String>)>, mode: TranscriptionMode, source: AudioSource) -> Self {
        Self {
            child: None,
            wav_path: None,
            done_tx,
            native_transcript: Arc::new(Mutex::new(None)),
            stdout_thread: None,
            transcription_mode: mode,
            audio_source: source,
        }
    }

    fn start(&mut self, wav_path: PathBuf) {
        // Kill any existing recording
        self.stop_process();

        let mut args: Vec<String> = vec![wav_path.to_string_lossy().to_string()];

        if self.transcription_mode == TranscriptionMode::Native {
            args.push("--recognize".to_string());
        }

        let source_str = match self.audio_source {
            AudioSource::System => "system",
            AudioSource::Mic => "mic",
        };
        args.push("--source".to_string());
        args.push(source_str.to_string());

        let mut child = match Command::new(CAPTURE_AUDIO_BIN)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Failed to start audio capture: {e}");
                return;
            }
        };

        // Spawn stdout reader thread to parse transcript lines
        let transcript = Arc::clone(&self.native_transcript);
        *transcript.lock().unwrap() = None;

        if let Some(stdout) = child.stdout.take() {
            let transcript_clone = Arc::clone(&transcript);
            let handle = thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    match line {
                        Ok(line) => {
                            if line.starts_with("TRANSCRIPT_INTERIM:") {
                                let text = &line["TRANSCRIPT_INTERIM:".len()..];
                                broadcast_ws(&format!("[TRANSCRIPT_INTERIM]{}", text));
                            } else if line.starts_with("TRANSCRIPT_FINAL:") {
                                let text = &line["TRANSCRIPT_FINAL:".len()..];
                                *transcript_clone.lock().unwrap() = Some(text.to_string());
                                broadcast_ws(&format!("[TRANSCRIPT_INTERIM]{}", text));
                            } else if line.starts_with("TRANSCRIPT_ERROR:") {
                                let reason = &line["TRANSCRIPT_ERROR:".len()..];
                                eprintln!("Native transcription error: {}", reason);
                                // Mark as error so we fall back to Whisper
                                *transcript_clone.lock().unwrap() = None;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
            self.stdout_thread = Some(handle);
        }

        self.child = Some(child);
        self.wav_path = Some(wav_path);
    }

    fn stop(&mut self) {
        self.stop_process();

        // Wait for stdout reader to finish
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }

        let transcript = self.native_transcript.lock().unwrap().take();
        if let Some(path) = self.wav_path.take() {
            let _ = self.done_tx.send((path, transcript));
        }
    }

    fn stop_process(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(b"\n");
                let _ = stdin.flush();
            }
            match child.wait() {
                Ok(status) => {
                    if !status.success() {
                        eprintln!("capture_audio exited with: {}", status);
                    }
                }
                Err(e) => eprintln!("Error waiting for capture_audio: {e}"),
            }
        }
    }
}

// ── Main ─────────────────────────────────────────────────────────────

fn main() {
    let _ = dotenvy::from_filename(".shenv").or_else(|_| dotenvy::dotenv());

    start_http_server();
    start_ws_server();

    // Parse audio source from env
    let audio_source = match env::var("AUDIO_SOURCE").as_deref() {
        Ok("mic") => AudioSource::Mic,
        _ => AudioSource::System, // default: system audio (captures Meet/Zoom)
    };

    // Parse transcription mode from env
    let transcription_mode = match env::var("TRANSCRIPTION_MODE").as_deref() {
        Ok("whisper") => TranscriptionMode::Whisper,
        _ => TranscriptionMode::Native, // default: macOS native speech recognition
    };

    let args: Vec<String> = env::args().collect();
    let monitor_index: usize = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);

    let out_dir = PathBuf::from(args.get(2).cloned().unwrap_or_else(|| ".".into()));
    if !out_dir.exists() {
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            eprintln!("Could not create output dir {}: {e}", out_dir.display());
        }
    }

    let screens = list_monitors();
    if screens.is_empty() {
        std::process::exit(1);
    }

    let source_label = match audio_source {
        AudioSource::System => "system audio (Meet/Zoom)",
        AudioSource::Mic => "microphone",
    };

    let mode_label = match transcription_mode {
        TranscriptionMode::Native => "native (real-time)",
        TranscriptionMode::Whisper => "whisper (offline)",
    };

    // Share out_dir with HTTP server for serving screenshots
    *SCREENSHOT_DIR.lock().unwrap() = out_dir.clone();

    println!("─────────────────────────────────────────────");
    println!("  Ctrl+8  -> capture screenshot -> Claude");
    println!("  Ctrl+9  -> capture screenshot -> queue (send from frontend)");
    println!("  Press / -> start recording {} (press / again to stop)", source_label);
    println!("  Transcription: {}", mode_label);
    println!("  monitor = {}, output dir = {}", monitor_index, out_dir.display());
    println!("  Set AUDIO_SOURCE=mic | TRANSCRIPTION_MODE=whisper|native");
    println!("─────────────────────────────────────────────");

    let out_dir = Arc::new(out_dir);

    // Channel for finished recordings -> transcription pipeline
    // Tuple: (wav_path, Option<native_transcript>)
    let (wav_done_tx, wav_done_rx) = mpsc::channel::<(PathBuf, Option<String>)>();

    // ── Mic recording thread (only for Whisper + mic mode) ──
    let mic_cmd_tx: Option<mpsc::Sender<MicCmd>> = if transcription_mode == TranscriptionMode::Whisper && audio_source == AudioSource::Mic {
        let (tx, rx) = mpsc::channel::<MicCmd>();
        let done_tx = wav_done_tx.clone();
        // Wrap done_tx to match new signature (no native transcript)
        let wrapped_tx = done_tx;
        thread::spawn(move || {
            let (path_tx, path_rx) = mpsc::channel::<PathBuf>();
            // Run the original mic thread
            let mic_thread = thread::spawn(move || mic_recording_thread(rx, path_tx));
            // Bridge: convert PathBuf -> (PathBuf, None)
            while let Ok(path) = path_rx.recv() {
                let _ = wrapped_tx.send((path, None));
            }
            let _ = mic_thread.join();
        });
        Some(tx)
    } else {
        None
    };

    // ── Swift audio recorder (native mode, or system audio in whisper mode) ──
    let swift_recorder: Option<Arc<Mutex<SwiftAudioRecorder>>> =
        if transcription_mode == TranscriptionMode::Native || audio_source == AudioSource::System {
            Some(Arc::new(Mutex::new(SwiftAudioRecorder::new(
                wav_done_tx.clone(),
                transcription_mode,
                audio_source,
            ))))
        } else {
            None
        };

    // ── Transcription + Claude pipeline thread ───────────
    thread::spawn(move || {
        while let Ok((wav_path, native_transcript)) = wav_done_rx.recv() {
            println!("Recording stopped. Processing...");

            // If we have a native transcript, use it directly (skip Whisper)
            if let Some(ref transcript) = native_transcript {
                if !transcript.trim().is_empty() {
                    println!("Native transcript: {}", transcript);
                    broadcast_ws(&format!("[Transcript]: {}", transcript));
                    broadcast_ws("[STATUS:THINKING]");
                    send_voice_to_claude(transcript);

                    // Clean up WAV
                    if wav_path.exists() {
                        let _ = std::fs::remove_file(&wav_path);
                    }
                    broadcast_ws("[STATUS:IDLE]");
                    continue;
                }
            }

            // Fall back to Whisper pipeline
            println!("  Falling back to Whisper. WAV: {}", wav_path.display());
            broadcast_ws("[STATUS:PROCESSING]");

            if !wav_path.exists() {
                eprintln!("WAV file not found: {}. Skipping.", wav_path.display());
                broadcast_ws("[STATUS:IDLE]");
                continue;
            }

            if let Some(transcript) = transcribe_with_whisper(&wav_path) {
                println!("Whisper transcript: {}", transcript);
                broadcast_ws(&format!("[Transcript]: {}", transcript));
                broadcast_ws("[STATUS:THINKING]");
                send_voice_to_claude(&transcript);
            }

            // Clean up WAV
            if wav_path.exists() {
                match std::fs::remove_file(&wav_path) {
                    Ok(_) => println!("Cleaned up: {}", wav_path.display()),
                    Err(e) => eprintln!("Failed to clean up {}: {e}", wav_path.display()),
                }
            }
            broadcast_ws("[STATUS:IDLE]");
        }
    });

    // ── Key listener ─────────────────────────────────────
    let ctrl_down = Arc::new(AtomicBool::new(false));
    let recording_active = Arc::new(AtomicBool::new(false));

    let ctrl_down_l = Arc::clone(&ctrl_down);
    let recording_active_l = Arc::clone(&recording_active);
    let out_dir_l = Arc::clone(&out_dir);

    let mic_cmd_tx = mic_cmd_tx.map(|tx| Arc::new(Mutex::new(tx)));
    let mic_cmd_tx_l = mic_cmd_tx.clone();
    let swift_recorder_l = swift_recorder.clone();

    let res = listen(move |event: Event| {
        match event.event_type {
            // Track Ctrl
            EventType::KeyPress(Key::ControlLeft) | EventType::KeyPress(Key::ControlRight) => {
                ctrl_down_l.store(true, Ordering::SeqCst);
            }
            EventType::KeyRelease(Key::ControlLeft) | EventType::KeyRelease(Key::ControlRight) => {
                ctrl_down_l.store(false, Ordering::SeqCst);
            }

            EventType::KeyPress(k) => {
                // Ctrl+8 -> screenshot + send to Claude immediately
                if ctrl_down_l.load(Ordering::SeqCst)
                    && (matches!(k, Key::Num8 | Key::Kp8) || event.name.as_deref() == Some("8"))
                {
                    println!("Ctrl+8 pressed -> capturing monitor {}...", monitor_index);
                    let dir = Arc::clone(&out_dir_l);
                    thread::spawn(move || {
                        if let Some(path) = capture_screenshot(monitor_index, &dir) {
                            broadcast_ws("[STATUS:THINKING]");
                            send_image_to_claude(&path);
                            broadcast_ws("[STATUS:IDLE]");
                        }
                    });
                }

                // Ctrl+9 -> screenshot + add to queue (send from frontend)
                if ctrl_down_l.load(Ordering::SeqCst)
                    && (matches!(k, Key::Num9 | Key::Kp9) || event.name.as_deref() == Some("9"))
                {
                    println!("Ctrl+9 pressed -> queuing screenshot from monitor {}...", monitor_index);
                    let dir = Arc::clone(&out_dir_l);
                    thread::spawn(move || {
                        if let Some(path) = capture_screenshot(monitor_index, &dir) {
                            let filename = path.file_name().unwrap().to_string_lossy().to_string();
                            QUEUED_SCREENSHOTS.lock().unwrap().push(path);
                            broadcast_ws(&format!("[QUEUED:{}]", filename));
                            println!("Screenshot queued. Use frontend to send all to Claude.");
                        }
                    });
                }

                // "/" toggle: first press starts recording, second press stops
                let is_slash = matches!(k, Key::Slash) || event.name.as_deref() == Some("/");
                if is_slash {
                    if !recording_active_l.load(Ordering::SeqCst) {
                        // Start recording
                        recording_active_l.store(true, Ordering::SeqCst);
                        let ts = Local::now().format("%Y%m%d_%H%M%S");
                        let wav_name = format!("voice_{}.wav", ts);
                        let wav_path = std::fs::canonicalize(out_dir_l.as_ref())
                            .unwrap_or_else(|_| out_dir_l.to_path_buf())
                            .join(wav_name);
                        println!("/ pressed -> recording started (press / again to stop)...");
                        println!("  WAV path: {}", wav_path.display());
                        broadcast_ws("[STATUS:RECORDING]");

                        // In Whisper+mic mode, use cpal mic thread
                        if let Some(ref tx) = mic_cmd_tx_l {
                            if let Ok(tx) = tx.lock() {
                                let _ = tx.send(MicCmd::Start(wav_path));
                            }
                        } else if let Some(ref rec) = swift_recorder_l {
                            // Swift handles both system and mic in native mode
                            if let Ok(mut rec) = rec.lock() {
                                rec.start(wav_path);
                            }
                        }
                    } else {
                        // Stop recording -> transcribe -> Claude
                        recording_active_l.store(false, Ordering::SeqCst);
                        println!("/ pressed -> recording stopped.");
                        // In native mode, skip PROCESSING status (goes straight to THINKING)
                        // The pipeline thread handles status updates

                        if let Some(ref tx) = mic_cmd_tx_l {
                            if let Ok(tx) = tx.lock() {
                                let _ = tx.send(MicCmd::Stop);
                            }
                        }
                        if let Some(ref rec) = swift_recorder_l {
                            if let Ok(mut rec) = rec.lock() {
                                rec.stop();
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    });

    if let Err(e) = res {
        eprintln!("Global key listener error: {:?}", e);
    }
}
