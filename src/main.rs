use std::ffi::OsString;

use anyhow::{Result, anyhow, ensure};
use perch::ui::Start;

#[tokio::main]
async fn main() -> Result<()> {
    perch::ui::run(start_args(std::env::args_os().skip(1))?).await
}

fn start_args(mut args: impl Iterator<Item = OsString>) -> Result<Start> {
    let Some(first) = args.next() else {
        return Ok(Start::New);
    };
    let name = if first == "--resume" {
        let Some(name) = args.next() else {
            return Ok(Start::List);
        };
        name
    } else {
        first
    };
    ensure!(args.next().is_none(), "사용법: perch [--resume] [방이름]");
    let name = name.into_string().map_err(|_| anyhow!("잘못된 방 이름"))?;
    Ok(Start::Named(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_args() {
        let parse = |args: &[&str]| super::start_args(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), Start::New);
        assert_eq!(parse(&["--resume"]).unwrap(), Start::List);
        assert_eq!(parse(&["방"]).unwrap(), Start::Named("방".into()));
        assert_eq!(
            parse(&["--resume", "방"]).unwrap(),
            Start::Named("방".into())
        );
        assert!(parse(&["방", "다른 방"]).is_err());
        assert!(parse(&["--resume", "방", "다른 방"]).is_err());
    }
}
