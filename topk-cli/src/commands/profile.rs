use std::io::{stdin, IsTerminal, Write};
use std::process::ExitCode;

use anyhow::{ensure, Result};
use clap::Subcommand;
use colored::Colorize;
use serde::Serialize;
use serde_json::json;
use tracing::info;

use crate::config::{Config, ProfileName, DEFAULT_PROFILE};
use crate::host::Host;
use crate::output::{json_line, print_list, Output, Tabular};
use crate::prompt::Prompt;

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show the profile in use
    Current,
    /// Select the profile to use
    Select {
        /// Profile to select; asks when not given
        #[arg(value_name = "PROFILE")]
        name: Option<ProfileName>,
    },
    /// Go back to the default profile
    Clear,
    /// List profiles
    List,
}

#[derive(Serialize)]
struct Row {
    name: ProfileName,
    #[serde(flatten)]
    host: Host,
    selected: bool,
}

impl Tabular for Row {
    fn columns(&self) -> Vec<(&'static str, String)> {
        let mut name = self.name.to_string();
        if self.selected {
            name.push('*');
        }
        vec![("Name", name), ("Host", self.host.host.clone())]
    }
}

fn rows(config: &Config) -> Vec<Row> {
    config
        .profiles()
        .map(|(name, profile)| Row {
            selected: name == config.active_profile(),
            name: name.clone(),
            host: profile.host.clone(),
        })
        .collect()
}

pub fn run(config: Config, args: &Args, output: Output, out: &mut impl Write) -> Result<ExitCode> {
    info!(?args, "profile");
    let active = config.active_profile();
    match &args.command {
        Command::Current => match output {
            Output::Json => json_line(out, &json!({"profile": active}))?,
            Output::Text => writeln!(out, "Profile: {active}")?,
        },
        Command::Clear => {
            config.clear_profile()?;
            match output {
                Output::Json => json_line(out, &json!({"profile": DEFAULT_PROFILE}))?,
                Output::Text => writeln!(out, "Profile selection cleared")?,
            }
        }
        Command::Select { name } => {
            let profile = match name {
                Some(name) => name.clone(),
                None => {
                    ensure!(
                        stdin().is_terminal(),
                        "no profile given; run `topk profile select <PROFILE>`"
                    );
                    let rows = rows(&config);
                    let names = rows.iter().map(|row| &row.name).collect::<Vec<_>>();
                    let selected = Prompt::select(
                        "Select profile",
                        &names,
                        rows.iter().position(|row| row.selected),
                    )?;
                    names[selected].clone()
                }
            };
            match profile == DEFAULT_PROFILE {
                true => config.clear_profile()?,
                false => config.select_profile(profile.clone())?,
            }
            match output {
                Output::Json => json_line(out, &json!({"profile": profile}))?,
                Output::Text => writeln!(out, "{} Switched to profile {profile}.", "✓".green())?,
            }
        }
        Command::List => print_list(out, output, rows(&config))?,
    }
    Ok(ExitCode::SUCCESS)
}
