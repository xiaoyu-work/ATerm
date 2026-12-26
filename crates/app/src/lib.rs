//! ATerm: a terminal with an agent behind `@`.

mod app;
mod grid;
mod keys;
mod look;
mod settings;
mod shapes;
mod view;

use std::{error::Error, ffi::OsString, path::PathBuf};

use aterm_term::{Paths, Target};
pub(crate) use aterm_term::tr;

/// The product ATerm runs as. Its name picks where settings live, and its id
/// ties windows to a desktop entry.
#[derive(Clone, Copy, Debug)]
pub struct Host {
    pub name: &'static str,
    pub id: &'static str,
}

impl Default for Host {
    fn default() -> Self {
        Self { name: "aterm", id: "com.aterm.ATerm" }
    }
}

const HELP: &str = "\
Usage: aterm [options] [directory]

  -w, --working-directory <dir>  Start in this directory
  -e, --command <program> ...    Run a program instead of the shell
  -h, --help                     Show this help
  -V, --version                  Show the version";

pub fn run(host: Host) -> Result<(), Box<dyn Error>> {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error")).try_init();
    let paths = Paths::new(host.name);
    let mut args = std::env::args_os().skip(1).peekable();
    let mut cwd: Option<PathBuf> = None;
    let mut target = Target::default();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        match &*text {
            "-h" | "--help" => return Ok(println!("{HELP}")),
            "-V" | "--version" => return Ok(println!("ATerm {}", env!("CARGO_PKG_VERSION"))),
            "--agent" => {
                let id = args.next().ok_or("--agent needs the id of a question")?;
                return aterm_agent::run(&paths, &id.to_string_lossy());
            }
            "-w" | "--working-directory" => cwd = Some(args.next().ok_or("--working-directory needs a directory")?.into()),
            "-e" | "--command" | "--" => {
                let words: Vec<String> = args.map(|word: OsString| word.to_string_lossy().into_owned()).collect();
                target = command(words);
                break;
            }
            // Accepted for the launchers that pass them.
            "--gui" | "--no-daemon" => {}
            _ => {
                if let Some(dir) = text.strip_prefix("--working-directory=") {
                    cwd = Some(dir.into());
                } else if text.starts_with('-') {
                    eprintln!("aterm: ignoring unknown option {text}");
                } else if std::path::Path::new(&arg).is_dir() {
                    cwd = Some(arg.into());
                } else {
                    let mut words = vec![text.into_owned()];
                    words.extend(args.map(|word| word.to_string_lossy().into_owned()));
                    target = command(words);
                    break;
                }
            }
        }
    }
    // Launchers start programs in the root directory; nobody means that one.
    let here = std::env::current_dir().ok().filter(|dir| dir.parent().is_some());
    let cwd = match (here, cwd) {
        (Some(here), Some(dir)) => Some(here.join(dir)),
        (here, dir) => dir.or(here),
    };
    app::run(host, paths, target, cwd)?;
    Ok(())
}

fn command(mut words: Vec<String>) -> Target {
    if words.is_empty() {
        return Target::default();
    }
    Target::Local { command: words.remove(0), args: words, cwd: None }
}
