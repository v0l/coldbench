#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use coldbench::{logging, store};
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // Anything that is not the window: a command, a flag, or something not understood. The window
    // is only opened for the flags below.
    if let Some(code) = coldbench::cli::wants(&args) {
        std::process::exit(code);
    }
    // --dir keeps wallets somewhere else, for testing or a second set.
    let dir = take(&args, "--dir")
        .map(PathBuf::from)
        .or_else(store::data_dir)
        .unwrap_or_else(|| PathBuf::from(".coldbench"));
    let log = logging::init(&dir, None);
    let started_in = dir.clone();
    let tab = take(&args, "--tab").and_then(|t| coldbench::app::Tab::named(&t));
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([900.0, 560.0])
        .with_title("coldbench")
        .with_app_id("coldbench")
        .with_drag_and_drop(true);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "coldbench",
        options,
        Box::new(move |cc| {
            let args = std::env::args().collect::<Vec<_>>();
            egui_bench::install(&cc.egui_ctx);
            let mut app = coldbench::app::App::new(&cc.egui_ctx, dir);
            if let Some(t) = tab {
                app.tab = t;
            }
            // A PSBT named on the command line opens for review, which is how the suite hands
            // one over.
            if let Some(f) = args.iter().skip(1).find(|a| a.to_lowercase().ends_with(".psbt")) {
                match std::fs::read(f) {
                    Ok(b) => app.load_psbt(&b),
                    Err(e) => app.say(false, format!("{f}: {e}")),
                }
            }
            // Fills the send page with a privacy payment and builds it, for looking at the review
            // page without fee estimates or a device.
            if args.iter().any(|a| a == "--stonewall-demo") {
                app.demo_stonewall();
            }
            // Opens one transaction's details, for screenshots.
            if let Some(t) = take(&args, "--tx").and_then(|t| t.parse().ok()) {
                app.tab = coldbench::app::Tab::Transactions;
                app.selected_tx = Some(t);
            }
            app.tx_links = args.iter().any(|a| a == "--links");
            if args.iter().any(|a| a == "--prompt") {
                app.preview_prompt();
            }
            if args.iter().any(|a| a == "--add") {
                app.new_wallet = Some(Default::default());
            }
            logging::startup(&started_in, log.as_deref(), app.accounts.len(), app.locked.len());
            Ok(Box::new(app))
        }),
    )
}

/// The value of `--name`, if it is there.
fn take(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}