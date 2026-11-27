use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use eframe::egui;
use media_engine::{DecodeBackend, PreviewScale};
use spike_app::app::SpikeApp;
use spike_app::benchmark::run_benchmark;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BackendArg {
    Auto,
    Qsv,
    D3d11va,
    Videotoolbox,
    Vaapi,
    Cuda,
    Sw,
}

impl From<BackendArg> for DecodeBackend {
    fn from(value: BackendArg) -> Self {
        match value {
            BackendArg::Auto => DecodeBackend::Auto,
            BackendArg::Qsv => DecodeBackend::Qsv,
            BackendArg::D3d11va => DecodeBackend::D3d11va,
            BackendArg::Videotoolbox => DecodeBackend::VideoToolbox,
            BackendArg::Vaapi => DecodeBackend::Vaapi,
            BackendArg::Cuda => DecodeBackend::Cuda,
            BackendArg::Sw => DecodeBackend::Software,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ScaleArg {
    Half,
    Full,
}

impl From<ScaleArg> for PreviewScale {
    fn from(value: ScaleArg) -> Self {
        match value {
            ScaleArg::Half => PreviewScale::Half,
            ScaleArg::Full => PreviewScale::Full,
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "spike-app", about = "CollieCut Phase 0 Media & GPU Spike")]
struct Cli {
    /// Run headless 90-frame + 10-seek Phase 0 hard-gate benchmark on CLIP_A and exit with gate status.
    #[arg(long, value_name = "CLIP_A")]
    benchmark: Option<PathBuf>,

    /// Optional Clip A path to pre-load when launching the GUI.
    #[arg(long, value_name = "CLIP_A")]
    clip_a: Option<PathBuf>,

    /// Optional secondary clip for dual-track cross-dissolve testing.
    #[arg(long, value_name = "CLIP_B")]
    clip_b: Option<PathBuf>,

    /// Hardware or software decode backend to request.
    #[arg(long, value_enum, default_value_t = BackendArg::Auto)]
    backend: BackendArg,

    /// Preview render scale (`half` caps long edge at 1920px; `full` uses native size).
    #[arg(long, value_enum, default_value_t = ScaleArg::Half)]
    scale: ScaleArg,
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let backend: DecodeBackend = cli.backend.into();
    let scale: PreviewScale = cli.scale.into();

    if let Some(clip_a) = cli.benchmark {
        match run_benchmark(&clip_a, cli.clip_b.as_deref(), backend, scale) {
            Ok(metrics) => match serde_json::to_string_pretty(&metrics) {
                Ok(json) => {
                    println!("{json}");
                    return if metrics.passed_phase0_gate {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    };
                }
                Err(err) => {
                    eprintln!("failed to serialize benchmark metrics: {err}");
                    return ExitCode::FAILURE;
                }
            },
            Err(err) => {
                eprintln!("benchmark failed: {err:#}");
                return ExitCode::FAILURE;
            }
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 820.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let initial_a = cli.clip_a;
    let initial_b = cli.clip_b;
    let result = eframe::run_native(
        "CollieCut Phase 0 Spike",
        options,
        Box::new(move |cc| {
            let app = SpikeApp::new(cc, initial_a, initial_b, backend, scale)
                .map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(e.to_string()))?;
            Ok(Box::new(app))
        }),
    );

    if let Err(err) = result {
        eprintln!("failed to start GUI: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
