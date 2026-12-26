//! Binary entry point of the desktop client.
//!
//! Usage: `cargo run -p client -- --account-url http://<host>:8080`
//! (or set `WOAH_ACCOUNT_URL`). Game-server URLs use the same host with each region's port.

use clap::Parser;

/// Command-line options.
#[derive(Parser)]
#[command(about = "World of Amazing Heroes desktop client")]
struct Args {
    /// Base URL of the account service.
    #[arg(
        long,
        env = "WOAH_ACCOUNT_URL",
        default_value = "http://localhost:8080"
    )]
    account_url: String,
}

/// Opens the client window.
///
/// **Inputs:** [`Args`]. **Output:** returns when the window is closed.
fn main() -> eframe::Result {
    let args = Args::parse();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("World of Amazing Heroes Launcher")
            .with_icon(client::logo::icon())
            // Wayland takes the icon from the launcher with this name (scripts/install_launcher.sh).
            .with_app_id("woah")
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "World of Amazing Heroes",
        options,
        Box::new(move |cc| Ok(Box::new(client::app::WoahApp::new(cc, &args.account_url)))),
    )
}
