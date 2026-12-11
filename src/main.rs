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
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Cli::Exit(0);
            }
            "-V" | "--version" => {
                println!("fluent-editor {VERSION}");
                return Cli::Exit(0);
            }
            "--project" => {
                let Some(value) = args.next() else {
                    eprintln!("error: --project requires a directory argument\n\n{USAGE}");
                    return Cli::Exit(2);
                };
                if project.is_some() {
                    eprintln!("error: project directory given more than once\n\n{USAGE}");
                    return Cli::Exit(2);
                }
                project = Some(PathBuf::from(value));
            }
            other if other.starts_with("--project=") => {
                if project.is_some() {
                    eprintln!("error: project directory given more than once\n\n{USAGE}");
                    return Cli::Exit(2);
                }
                project = Some(PathBuf::from(&other["--project=".len()..]));
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown option {other}\n\n{USAGE}");
                return Cli::Exit(2);
            }
            positional => {
                if project.is_some() {
                    eprintln!("error: project directory given more than once\n\n{USAGE}");
                    return Cli::Exit(2);
                }
                project = Some(PathBuf::from(positional));
            }
        }
    }
    Cli::Run(project)
}

fn main() -> eframe::Result {
    let initial_project = match parse_args() {
        Cli::Run(project) => project,
        Cli::Exit(code) => std::process::exit(code),
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Fluent Editor")
            .with_inner_size([1320.0, 840.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Fluent Editor",
        native_options,
        Box::new(move |cc| Ok(Box::new(FluentEditorApp::new(cc, initial_project)))),
    )
}
