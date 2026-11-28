use std::path::PathBuf;
use std::process::ExitCode;

use app_egui::i18n::{TextKey, tr};
use app_egui::state::EditorState;
use app_egui::theme;
use clap::Parser;
use eframe::egui;
use tracing::warn;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "colliecut", about = "CollieCut Minimalist Video Editor")]
struct Cli {
    /// Optional path to a `.ccut.json` project file to open on startup.
    #[arg(long, value_name = "PATH")]
    project: Option<PathBuf>,
}

struct CollieCutApp {
    state: EditorState,
}

impl CollieCutApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_project: Option<PathBuf>) -> Self {
        theme::configure_fonts_and_style(&cc.egui_ctx);
        let mut state = EditorState::new();
        if let Some(path) = initial_project
            && let Err(err) = state.open_project(&path)
        {
            warn!(path = %path.display(), error = %err, "failed to open startup project");
        }
        Self { state }
    }
}

impl eframe::App for CollieCutApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(40.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.heading(tr(self.state.lang, TextKey::AppTitle));
                    ui.separator();
                    ui.label(&self.state.active_project().name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(self.state.lang.toggle_label()).clicked() {
                            self.state.lang = self.state.lang.toggle();
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(tr(self.state.lang, TextKey::EmptyPreviewHint));
            });
        });
    }
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1024.0, 680.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let initial_project = cli.project;
    let result = eframe::run_native(
        "CollieCut",
        options,
        Box::new(move |cc| Ok(Box::new(CollieCutApp::new(cc, initial_project)))),
    );

    if let Err(err) = result {
        eprintln!("failed to start CollieCut: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
