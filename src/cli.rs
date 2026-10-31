//! `emuneko config ...`: validate, show, explain or create the config file.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::config::{self, Config, doc};
use crate::cores::CONSOLES;

#[derive(clap::Args, Debug)]
pub struct ConfigCmd {
    #[command(subcommand)]
    pub action: Option<Action>,

    /// Config file to use instead of ~/.emuneko/config.toml.
    #[arg(long, value_name = "PATH", global = true)]
    config: Option<PathBuf>,
}

#[derive(clap::Subcommand, Debug)]
pub enum Action {
    /// Check the config file: TOML syntax, sections, keys, commands, buttons,
    /// key names, duplicate keys and graphics values, for every console.
    /// Exits non-zero if anything is wrong.
    Validate,
    /// Print the effective settings: the config file merged over the
    /// defaults, as TOML with each value's source in a comment.
    Show,
    /// Explain every setting: sections, keys, values, defaults, key names and
    /// the override rules.
    Guide,
    /// Write the default config, with comments, to ~/.emuneko/config.toml (or
    /// --config PATH). Never overwrites a file unless --force is given.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
    },
}

pub fn run(cmd: ConfigCmd, action: Action) -> Result<ExitCode> {
    match action {
        Action::Guide => {
            println!("{}", doc::guide(CONSOLES));
            Ok(ExitCode::SUCCESS)
        }
        Action::Validate => validate(cmd.config),
        Action::Show => show(cmd.config),
        Action::Init { force } => init(cmd.config, force),
    }
}

/// The file `explicit` names, or the default path; `None` without `$HOME`.
fn target(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(config::default_path)
}

/// Print `errors` and fail.
fn report(path: &str, errors: &[anyhow::Error]) -> ExitCode {
    let n = errors.len();
    eprintln!(
        "error: {path} has {n} problem{}:",
        if n == 1 { "" } else { "s" }
    );
    for e in errors {
        let text = format!("{e:#}");
        let mut lines = text.lines();
        eprintln!("  - {}", lines.next().unwrap_or(""));
        for l in lines {
            eprintln!("    {l}");
        }
    }
    ExitCode::FAILURE
}

/// Load and fully check the file, or report why not and return the exit
/// code. A `None` path means there's no file (all defaults).
fn load(explicit: Option<PathBuf>) -> Result<(Config, Option<PathBuf>), ExitCode> {
    let shown = target(explicit.clone()).map_or("config".into(), |p| p.display().to_string());
    if let Some(p) = &explicit
        && !p.exists()
    {
        eprintln!("error: {} doesn't exist", p.display());
        return Err(ExitCode::FAILURE);
    }
    let path = match explicit {
        Some(p) => Some(p),
        None => config::default_path().filter(|p| p.exists()),
    };
    let cfg = match &path {
        None => Config::default(),
        // Unreadable, or a TOML/serde error (with its line).
        Some(p) => match std::fs::read_to_string(p).map_err(anyhow::Error::from) {
            Err(e) => return Err(report(&shown, &[e.context("can't read it")])),
            Ok(text) => match Config::parse(&text) {
                Ok(cfg) => cfg,
                Err(e) => return Err(report(&shown, &[e])),
            },
        },
    };
    let problems = cfg.problems(CONSOLES);
    if !problems.is_empty() {
        return Err(report(&shown, &problems));
    }
    Ok((cfg, path))
}

fn validate(explicit: Option<PathBuf>) -> Result<ExitCode> {
    match load(explicit.clone()) {
        Err(code) => Ok(code),
        Ok((_, Some(path))) => {
            println!("OK: {}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Ok((_, None)) => {
            match target(explicit) {
                Some(p) => println!(
                    "No config file at {}: the built-in defaults are in use, which is valid.",
                    p.display()
                ),
                None => println!(
                    "No config file ($HOME isn't set): the built-in defaults are in use, which is valid."
                ),
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn show(explicit: Option<PathBuf>) -> Result<ExitCode> {
    let (cfg, path) = match load(explicit.clone()) {
        Err(code) => return Ok(code),
        Ok(v) => v,
    };
    let missing = target(explicit);
    let source = match &path {
        Some(p) => doc::Source::File(p),
        None => doc::Source::Missing(missing.as_deref()),
    };
    print!("{}", doc::show(&cfg, source, CONSOLES)?);
    Ok(ExitCode::SUCCESS)
}

fn init(explicit: Option<PathBuf>, force: bool) -> Result<ExitCode> {
    let Some(path) = target(explicit) else {
        bail!("$HOME isn't set; pass --config PATH");
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true);
    if force {
        opts.create(true).truncate(true);
    } else {
        // Atomic: fails if the file exists, even if it appeared just now.
        opts.create_new(true);
    }
    let mut file = match opts.open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!(
                "error: {} already exists; not overwriting it (pass --force to replace it \
                 with the defaults)",
                path.display()
            );
            return Ok(ExitCode::FAILURE);
        }
        Err(e) => return Err(e).with_context(|| format!("writing {}", path.display())),
    };
    file.write_all(doc::default_file(CONSOLES).as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    println!("Wrote the default config to {}", path.display());
    Ok(ExitCode::SUCCESS)
}
