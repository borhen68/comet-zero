use std::path::PathBuf;

use url::Url;

use crate::address;

pub const USAGE: &str = "\
Usage: comet-zero [OPTIONS] [ADDRESS]...

  ADDRESS          A web address or a path to a local file

  --private        Open a private window: nothing is written to disk
  --profile DIR    Keep history, cookies and settings in DIR
  --timings        Print how long each part of startup took
  --version        Print the version
  --help           Print this help";

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub addresses: Vec<Url>,
    pub private: bool,
    pub profile: Option<PathBuf>,
    pub timings: bool,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Run(Options),
    Print(String),
}

pub fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut options = Options::default();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--help" | "-h" => return Ok(Command::Print(USAGE.to_owned())),
            "--version" | "-V" => {
                let version = env!("CARGO_PKG_VERSION");
                return Ok(Command::Print(format!("comet-zero {version}")));
            }
            "--private" => options.private = true,
            "--timings" => options.timings = true,
            "--profile" => {
                let directory = arguments.next().ok_or("--profile needs a directory")?;
                options.profile = Some(directory.into());
            }
            unknown if unknown.starts_with('-') => {
                return Err(format!("unknown option {unknown}"));
            }
            text => options.addresses.push(address::from_argument(text)?),
        }
    }
    Ok(Command::Run(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Result<Command, String> {
        parse(arguments.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn reads_options_and_addresses_in_any_order() {
        let expected = Options {
            addresses: vec![
                Url::parse("https://a.example/").unwrap(),
                Url::parse("https://b.example/").unwrap(),
            ],
            private: true,
            profile: Some("/tmp/p".into()),
            timings: true,
        };
        assert_eq!(
            run(&[
                "a.example",
                "--private",
                "--profile",
                "/tmp/p",
                "--timings",
                "b.example"
            ]),
            Ok(Command::Run(expected))
        );
    }

    #[test]
    fn explains_mistakes() {
        assert!(run(&["--nope"]).unwrap_err().contains("--nope"));
        assert!(run(&["--profile"]).is_err());
        assert!(run(&["not an address"]).is_err());
        assert!(matches!(run(&["--help"]), Ok(Command::Print(_))));
    }

    #[test]
    fn opens_files() {
        let Ok(Command::Run(options)) = run(&["Cargo.toml"]) else {
            panic!("a file is a valid address");
        };
        assert_eq!(options.addresses[0].scheme(), "file");
    }
}
