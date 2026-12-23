use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;

const REPO: &str = "anjfgkfkrh/Perch";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

struct TempDir(PathBuf);

impl TempDir {
    fn create() -> Result<Self> {
        let base = env::temp_dir();
        let pid = std::process::id();
        for attempt in 0..100_u32 {
            let path = base.join(format!("perch-update-{pid}-{attempt}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        bail!("임시 폴더를 만들 수 없습니다")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn target_asset() -> Option<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some("perch-linux-x86_64")
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some("perch-macos-arm64")
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        None
    }
}

fn parse_latest_tag(json: &str) -> Result<String> {
    let release: Release =
        serde_json::from_str(json).context("최신 릴리스 정보를 읽지 못했습니다")?;
    ensure!(
        !release.tag_name.is_empty(),
        "릴리스 태그가 비어 있습니다"
    );
    Ok(release.tag_name)
}

fn normalize_version(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

fn expected_sha256(sums: &str, filename: &str) -> Option<String> {
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn compute_sha256(path: &Path) -> Result<Option<String>> {
    for (program, args) in [
        ("sha256sum", &[][..]),
        ("shasum", &["-a", "256"][..]),
    ] {
        let output = Command::new(program)
            .args(args)
            .arg(path)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(output) = output else {
            continue;
        };
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(hash) = stdout.split_whitespace().next()
                && hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Ok(Some(hash.to_ascii_lowercase()));
            }
        }
    }
    Ok(None)
}

fn curl_text(url: &str) -> Result<String> {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: perch",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .context("curl을 실행할 수 없습니다")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("다운로드 실패 ({url}): {}", stderr.trim());
    }
    String::from_utf8(output.stdout).context("응답이 올바른 UTF-8이 아닙니다")
}

fn curl_download(url: &str, destination: &Path) -> Result<()> {
    let status = Command::new("curl")
        .args(["-fsSL", "-H", "User-Agent: perch", "-o"])
        .arg(destination)
        .arg(url)
        .stdin(Stdio::null())
        .status()
        .context("curl을 실행할 수 없습니다")?;
    ensure!(status.success(), "다운로드 실패: {url}");
    Ok(())
}

fn replace_binary(new_binary: &Path, target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("실행 파일 경로를 확인할 수 없습니다: {}", target.display()))?;
    let staged = parent.join(format!(".perch.new.{}", std::process::id()));
    fs::copy(new_binary, &staged).with_context(|| {
        format!(
            "새 바이너리를 복사하지 못했습니다: {}",
            staged.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(&staged)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if let Err(error) = fs::rename(&staged, target) {
        let _ = fs::remove_file(&staged);
        return Err(error).with_context(|| {
            format!("실행 파일을 교체하지 못했습니다: {}", target.display())
        });
    }
    Ok(())
}

pub fn run() -> Result<()> {
    let Some(asset) = target_asset() else {
        bail!(
            "이 환경은 미리 빌드된 바이너리를 지원하지 않습니다.\n\
             소스에서 업데이트하세요: cargo install --git https://github.com/{REPO}.git --locked"
        );
    };
    let api_url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let tag = parse_latest_tag(&curl_text(&api_url)?)?;
    let latest = normalize_version(&tag);
    if latest == VERSION {
        println!("이미 최신 버전입니다 (v{VERSION}).");
        return Ok(());
    }
    println!("업데이트: v{VERSION} → v{latest}");

    let temp = TempDir::create()?;
    let archive_name = format!("{asset}.tar.gz");
    let archive_path = temp.path().join(&archive_name);
    let download_base = format!("https://github.com/{REPO}/releases/download/{tag}");
    curl_download(&format!("{download_base}/{archive_name}"), &archive_path)?;

    if let Ok(sums) = curl_text(&format!("{download_base}/SHA256SUMS.txt"))
        && let Some(expected) = expected_sha256(&sums, &archive_name)
        && let Some(actual) = compute_sha256(&archive_path)?
    {
        ensure!(
            actual == expected,
            "체크섬 불일치: 기대값 {expected}, 실제값 {actual}"
        );
    }

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(temp.path())
        .stdin(Stdio::null())
        .status()
        .context("tar를 실행할 수 없습니다")?;
    ensure!(status.success(), "압축 해제에 실패했습니다");

    let extracted = temp.path().join(asset).join("perch");
    ensure!(
        extracted.is_file(),
        "압축 파일에서 perch 바이너리를 찾지 못했습니다"
    );

    let current = env::current_exe().context("현재 실행 파일 경로를 알 수 없습니다")?;
    replace_binary(&extracted, &current)?;
    println!("업데이트 완료: v{latest} ({})", current.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_tag_and_version() {
        let tag = parse_latest_tag(r#"{"tag_name":"v0.1.3","name":"perch v0.1.3"}"#).unwrap();
        assert_eq!(tag, "v0.1.3");
        assert_eq!(normalize_version(&tag), "0.1.3");
        assert_eq!(normalize_version("0.2.0"), "0.2.0");
    }

    #[test]
    fn finds_matching_sha256_entry() {
        let sums = "\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  perch-linux-x86_64.tar.gz\n\
fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210  *perch-macos-arm64.tar.gz\n";
        assert_eq!(
            expected_sha256(sums, "perch-linux-x86_64.tar.gz").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            expected_sha256(sums, "perch-macos-arm64.tar.gz").as_deref(),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        assert_eq!(expected_sha256(sums, "missing.tar.gz"), None);
    }

    #[test]
    fn replace_binary_swaps_target_atomically() {
        let dir = TempDir::create().unwrap();
        let target = dir.path().join("perch");
        let fresh = dir.path().join("fresh");
        fs::write(&target, b"old").unwrap();
        fs::write(&fresh, b"new").unwrap();
        replace_binary(&fresh, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }
}
