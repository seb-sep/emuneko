//! `emuneko config ...`: validate, show, explain, create or edit the config
//! file.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

use crate::config::{self, Config, doc};
use crate::cores::consoles;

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
    /// Open the config file in $VISUAL, else $EDITOR, else vi (writing the
    /// defaults first if there's no file), then validate it.
    Edit,
}

pub fn run(cmd: ConfigCmd, action: Action) -> Result<ExitCode> {
    match action {
        Action::Guide => {
            println!("{}", doc::guide(consoles()));
            Ok(ExitCode::SUCCESS)
        }
        Action::Validate => validate(cmd.config),
        Action::Show => show(cmd.config),
        Action::Init { force } => init(cmd.config, force),
        Action::Edit => edit(cmd.config),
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
    let problems = cfg.problems(consoles());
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
    print!("{}", doc::show(&cfg, source, consoles())?);
    Ok(ExitCode::SUCCESS)
}

fn init(explicit: Option<PathBuf>, force: bool) -> Result<ExitCode> {
    let Some(path) = target(explicit) else {
        bail!("$HOME isn't set; pass --config PATH");
    };
    if write_default(&path, force)? {
        println!("Wrote the default config to {}", path.display());
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "error: {} already exists; not overwriting it (pass --force to replace it \
             with the defaults)",
            path.display()
        );
        Ok(ExitCode::FAILURE)
    }
}

/// Write the default config to `path`, creating its folder. Without `force`
/// an existing file is left alone and this returns `false`.
fn write_default(path: &Path, force: bool) -> Result<bool> {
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
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("writing {}", path.display())),
    };
    file.write_all(doc::default_file(consoles()).as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

/// The editor command: $VISUAL, then $EDITOR (set and not blank), then `vi`,
/// the same order git uses.
fn editor(visual: Option<String>, editor: Option<String>) -> String {
    [visual, editor]
        .into_iter()
        .flatten()
        .find(|e| !e.trim().is_empty())
        .unwrap_or_else(|| "vi".into())
}

fn edit(explicit: Option<PathBuf>) -> Result<ExitCode> {
    let Some(path) = target(explicit) else {
        bail!("$HOME isn't set; pass --config PATH");
    };
    if write_default(&path, false)? {
        println!("Wrote the default config to {}", path.display());
    }
    let editor = editor(std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok());
    // Through the shell, like git: the variable can hold arguments
    // (`code --wait`) and the path goes in as "$1", never re-split.
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status()
        .with_context(|| format!("running {editor}"))?;
    if !status.success() {
        bail!(
            "{editor} exited with {status}; {} is as it left it",
            path.display()
        );
    }
    validate(Some(path))
}

#[cfg(test)]
mod tests {
    use super::editor;

    #[test]
    fn editor_prefers_visual_then_editor_then_vi() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(editor(s("code --wait"), s("nano")), "code --wait");
        assert_eq!(editor(None, s("nano")), "nano");
        assert_eq!(editor(s(" "), s("nano")), "nano");
        assert_eq!(editor(s(""), None), "vi");
        assert_eq!(editor(None, None), "vi");
    }
}
