use std::ffi::OsString;

use anyhow::{Result, anyhow, ensure};
use perch::ui::Start;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Run(Start),
    Version,
    Update,
}

#[tokio::main]
async fn main() -> Result<()> {
    match parse_args(std::env::args_os().skip(1))? {
        Action::Run(start) => perch::ui::run(start).await,
        Action::Version => {
            println!("perch {}", perch::update::VERSION);
            Ok(())
        }
        Action::Update => perch::update::run(),
    }
}

fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<Action> {
    let Some(first) = args.next() else {
        return Ok(Action::Run(Start::New));
    };
    if first == "--version" || first == "-V" {
        ensure!(
            args.next().is_none(),
            "사용법: perch [--resume] [방이름] | perch --version | perch update"
        );
        return Ok(Action::Version);
    }
    if first == "update" || first == "--update" {
        ensure!(
            args.next().is_none(),
            "사용법: perch [--resume] [방이름] | perch --version | perch update"
        );
        return Ok(Action::Update);
    }
    let name = if first == "--resume" {
        let Some(name) = args.next() else {
            return Ok(Action::Run(Start::List));
        };
        name
    } else {
        first
    };
    ensure!(
        args.next().is_none(),
        "사용법: perch [--resume] [방이름] | perch --version | perch update"
    );
    let name = name.into_string().map_err(|_| anyhow!("잘못된 방 이름"))?;
    Ok(Action::Run(Start::Named(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_args() {
        let parse = |args: &[&str]| super::parse_args(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), Action::Run(Start::New));
        assert_eq!(parse(&["--resume"]).unwrap(), Action::Run(Start::List));
        assert_eq!(
            parse(&["방"]).unwrap(),
            Action::Run(Start::Named("방".into()))
        );
        assert_eq!(
            parse(&["--resume", "방"]).unwrap(),
            Action::Run(Start::Named("방".into()))
        );
        assert_eq!(parse(&["--version"]).unwrap(), Action::Version);
        assert_eq!(parse(&["-V"]).unwrap(), Action::Version);
        assert_eq!(parse(&["update"]).unwrap(), Action::Update);
        assert_eq!(parse(&["--update"]).unwrap(), Action::Update);
        assert!(parse(&["방", "다른 방"]).is_err());
        assert!(parse(&["--resume", "방", "다른 방"]).is_err());
        assert!(parse(&["--version", "extra"]).is_err());
        assert!(parse(&["update", "extra"]).is_err());
    }
}
