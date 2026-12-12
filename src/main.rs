//! Fluent Editor binary: CLI handling plus the eframe/egui front-end.
//!
//! Usage:
//!   fluent-editor [project-dir]
//!   fluent-editor --project <dir>
//!   fluent-editor --help
//!
//! With no argument the app starts on the welcome screen with an
//! “Open project” button.

mod ui;

use std::path::PathBuf;

use eframe::egui;

use fluent_editor::VERSION;

use ui::FluentEditorApp;

const USAGE: &str = "\
Fluent Editor — a local-first editor for Mozilla Fluent (.ftl) catalogs

USAGE:
    fluent-editor [OPTIONS] [PROJECT_DIR]

ARGS:
    <PROJECT_DIR>        Project folder to open at startup

OPTIONS:
    --project <DIR>      Project folder to open at startup
    -h, --help           Show this help and exit
    -V, --version        Print the version and exit
";

enum Cli {
    Run(Option<PathBuf>),
    Exit(i32),
}

fn parse_args() -> Cli {
    let mut project: Option<PathBuf> = None;
    // args_os, not args: std::env::args() panics on non-Unicode argv,
    // which are valid Unix paths.
    let mut args = std::env::args_os().skip(1);
    while let Some(arg_os) = args.next() {
        let Some(arg) = arg_os.to_str() else {
            if project.is_some() {
                eprintln!("error: project directory given more than once\n\n{USAGE}");
                return Cli::Exit(2);
            }
            project = Some(PathBuf::from(arg_os));
            continue;
        };
        if arg == "-h" || arg == "--help" {
            print!("{USAGE}");
            return Cli::Exit(0);
        }
        if arg == "-V" || arg == "--version" {
            println!("fluent-editor {VERSION}");
            return Cli::Exit(0);
        }
        if arg == "--project" {
            let Some(value) = args.next() else {
                eprintln!("error: --project requires a directory argument\n\n{USAGE}");
                return Cli::Exit(2);
            };
            if project.is_some() {
                eprintln!("error: project directory given more than once\n\n{USAGE}");
                return Cli::Exit(2);
            }
            project = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--project=") {
            if project.is_some() {
                eprintln!("error: project directory given more than once\n\n{USAGE}");
                return Cli::Exit(2);
            }
            project = Some(PathBuf::from(value));
        } else if arg.starts_with('-') {
            eprintln!("error: unknown option {arg}\n\n{USAGE}");
            return Cli::Exit(2);
        } else {
            if project.is_some() {
                eprintln!("error: project directory given more than once\n\n{USAGE}");
                return Cli::Exit(2);
            }
            project = Some(PathBuf::from(arg_os));
        }
    }
    Cli::Run(project)
}

fn main() -> eframe::Result {
    let initial_project = match parse_args() {
        Cli::Run(project) => project,
        Cli::Exit(code) => std::process::exit(code),
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Fluent Editor")
        // Matches the Linux .desktop file name (packaging/linux/) so
        // Wayland shows the bundled icon; eframe storage is unused.
        .with_app_id("fluent-editor")
        .with_inner_size([1320.0, 840.0])
        .with_min_inner_size([900.0, 600.0]);
    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icons/fluent-editor-256.png"))
    {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Fluent Editor",
        native_options,
        Box::new(move |cc| Ok(Box::new(FluentEditorApp::new(cc, initial_project)))),
    )
}
