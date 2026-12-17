pub mod agent_cli;
pub mod file_dialog;
pub mod headless;
pub mod i18n;
pub mod shortcuts;
pub mod state;
mod state_library;
mod state_voiceover;
pub mod theme;
pub mod ui;
pub mod update_check;

#[cfg(test)]
pub(crate) static LIB_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
