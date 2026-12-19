//! GitHub release checks and polkit-based .deb self-updates.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const RELEASE_LATEST_URL: &str = "https://github.com/veilzon/veilpdf/releases/latest";
pub const RELEASE_DOWNLOAD_BASE: &str = "https://github.com/veilzon/veilpdf/releases/download";
const USER_AGENT: &str = "VeilPDF-Updater";
const UPDATE_TIMEOUT_SECS: u64 = 12;
const DOWNLOAD_TIMEOUT_SECS: u64 = 90;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
}

pub fn updates_disabled_by_env() -> bool {
    match std::env::var_os("VEILPDF_DISABLE_UPDATE_CHECK") {
        Some(value) => {
            let value = value.to_string_lossy();
            !value.is_empty() && value != "0"
        }
        None => false,
    }
}

pub fn parse_version(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if without_v.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in without_v.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse::<u64>().ok()?);
    }
    Some(parts)
}

pub fn is_newer(current: &str, candidate: &str) -> bool {
    let (Some(current), Some(candidate)) = (parse_version(current), parse_version(candidate))
    else {
        return false;
    };
    let len = current.len().max(candidate.len());
    for i in 0..len {
        let a = current.get(i).copied().unwrap_or(0);
        let b = candidate.get(i).copied().unwrap_or(0);
        if b != a {
            return b > a;
        }
    }
    false
}

pub fn arch_suffix(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && !tag.contains("..")
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// Extracts `vX.Y.Z` from the final URL of a GitHub `/releases/latest`
/// redirect (`https://github.com/OWNER/REPO/releases/tag/vX.Y.Z`).
pub fn tag_from_release_url(url: &str) -> Option<String> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let (_, tag) = without_query.rsplit_once("/releases/tag/")?;
    let tag = tag.trim_end_matches('/');
    if tag.contains('/') || !valid_tag(tag) {
        return None;
    }
    Some(tag.to_string())
}

pub fn release_info_for_tag(tag: &str, current: &str, arch: &str) -> Option<UpdateInfo> {
    let suffix = arch_suffix(arch)?;
    let tag = tag.trim();
    if !valid_tag(tag) {
        return None;
    }
    let version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_string();
    parse_version(&version)?;
    if !is_newer(current, &version) {
        return None;
    }
    let asset_name = format!("veilpdf_{version}_{suffix}.deb");
    let asset_url = format!("{RELEASE_DOWNLOAD_BASE}/{tag}/{asset_name}");
    Some(UpdateInfo {
        version,
        tag: tag.to_string(),
        asset_name,
        asset_url,
    })
}

fn http_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(timeout_secs))
        .redirects(5)
        .user_agent(USER_AGENT)
        .build()
}

fn ureq_error_message(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        other => format!("Ağ hatası: {other}"),
    }
}

pub fn fetch_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let agent = http_agent(DOWNLOAD_TIMEOUT_SECS);
    let response = agent
        .get(url)
        .set("Accept", "application/octet-stream")
        .call()
        .map_err(ureq_error_message)?;
    if response.status() != 200 {
        return Err(format!("HTTP {}", response.status()));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("İndirme klasörü oluşturulamadı: {e}"))?;
        }
    }
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "update.deb".to_string());
    let part = dest.with_file_name(format!("{file_name}.part"));
    let result = (|| -> Result<(), String> {
        let mut file =
            File::create(&part).map_err(|e| format!("Geçici dosya oluşturulamadı: {e}"))?;
        let mut reader = response.into_reader();
        std::io::copy(&mut reader, &mut file)
            .map_err(|e| format!("İndirme sırasında hata: {e}"))?;
        file.flush()
            .map_err(|e| format!("İndirme dosyası yazılamadı: {e}"))?;
        fs::rename(&part, dest).map_err(|e| format!("İndirme tamamlanamadı: {e}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
        let _ = fs::remove_file(dest);
    }
    result
}

pub fn validate_deb_file(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("Paket dosyası açılamadı: {e}"))?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)
        .map_err(|_| "İndirilen dosya çok küçük.".to_string())?;
    if &magic != b"!<arch>\n" {
        return Err("İndirilen dosya geçerli bir .deb paketi değil.".to_string());
    }
    Ok(())
}

fn safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

pub fn download_update_from_url(
    url: &str,
    asset_name: &str,
    dest_dir: &Path,
) -> Result<PathBuf, String> {
    if !safe_asset_name(asset_name) {
        return Err("Geçersiz güncelleme dosya adı.".to_string());
    }
    let dest = dest_dir.join(asset_name);
    fetch_to_file(url, &dest)?;
    if let Err(error) = validate_deb_file(&dest) {
        let _ = fs::remove_file(&dest);
        return Err(error);
    }
    Ok(dest)
}

pub fn install_command(deb: &Path) -> Command {
    let mut cmd = Command::new("pkexec");
    cmd.arg("/usr/bin/env")
        .arg("DEBIAN_FRONTEND=noninteractive")
        .arg("/usr/bin/apt-get")
        .arg("install")
        .arg("-y")
        .arg("--no-install-recommends")
        .arg(deb);
    cmd
}

pub fn check_for_update_with(
    latest_url: &str,
    current: &str,
    arch: &str,
) -> Result<Option<UpdateInfo>, String> {
    let agent = http_agent(UPDATE_TIMEOUT_SECS);
    let response = agent
        .head(latest_url)
        .set("Accept", "text/html")
        .call()
        .map_err(ureq_error_message)?;
    if response.status() != 200 {
        return Err(format!("HTTP {}", response.status()));
    }
    let tag = tag_from_release_url(response.get_url())
        .ok_or_else(|| "GitHub sürüm adresi çözümlenemedi.".to_string())?;
    Ok(release_info_for_tag(&tag, current, arch))
}

pub fn check_for_update(current: &str) -> Result<Option<UpdateInfo>, String> {
    let latest_url = std::env::var("VEILPDF_UPDATE_LATEST_URL")
        .ok()
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .unwrap_or_else(|| RELEASE_LATEST_URL.to_string());
    check_for_update_with(&latest_url, current, std::env::consts::ARCH)
}

pub fn download_update(info: &UpdateInfo) -> Result<PathBuf, String> {
    if !info
        .asset_url
        .starts_with(&format!("{RELEASE_DOWNLOAD_BASE}/"))
    {
        return Err("Güncelleme adresi GitHub deposuna ait değil.".to_string());
    }
    let dir = std::env::temp_dir().join(format!("veilpdf-update-{}", std::process::id()));
    download_update_from_url(&info.asset_url, &info.asset_name, &dir)
}

pub fn auto_install_supported() -> bool {
    (Path::new("/usr/bin/pkexec").exists() || Path::new("/bin/pkexec").exists())
        && Path::new("/usr/bin/apt-get").exists()
}

pub fn install_deb_via_pkexec(deb: &Path) -> Result<(), String> {
    if !auto_install_supported() {
        return Err(
            "Otomatik kurulum yalnızca Pardus/Debian (.deb) paket kurulumlarında kullanılabilir."
                .to_string(),
        );
    }
    let output = install_command(deb)
        .output()
        .map_err(|e| format!("Polkit başlatılamadı: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    match output.status.code() {
        Some(126) => Err("Polkit yetkilendirmesi iptal edildi.".to_string()),
        Some(127) => {
            Err("Polkit yetkilendirmesi reddedildi veya pkexec çalıştırılamadı.".to_string())
        }
        Some(code) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .rev()
                .filter(|line| !line.trim().is_empty())
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            if detail.is_empty() {
                Err(format!("Paket kurulamadı (çıkış kodu {code})."))
            } else {
                Err(format!("Paket kurulamadı (çıkış kodu {code}):\n{detail}"))
            }
        }
        None => Err("Paket kurulum işlemi beklenmedik şekilde sonlandı.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "veilpdf-updater-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn serve_once(status: &str, body: &[u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = body.to_vec();
        let status = status.to_string();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 2048];
                let _ = stream.read(&mut req);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/release")
    }

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!(parse_version("v0.1.4"), Some(vec![0, 1, 4]));
        assert_eq!(parse_version("0.1.4"), Some(vec![0, 1, 4]));
        assert_eq!(parse_version("v1"), Some(vec![1]));
        assert_eq!(parse_version("v0.1.x"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("v"), None);

        assert!(is_newer("0.1.4", "v0.1.5"));
        assert!(is_newer("0.1.9", "v0.1.10"));
        assert!(is_newer("0.9.9", "v1.0.0"));
        assert!(!is_newer("0.1.4", "v0.1.4"));
        assert!(!is_newer("0.2.0", "v0.1.9"));
        assert!(!is_newer("0.1.4", "bozuk"));
        assert!(!is_newer("bozuk", "v0.1.5"));
    }

    #[test]
    fn architecture_mapping() {
        assert_eq!(arch_suffix("x86_64"), Some("amd64"));
        assert_eq!(arch_suffix("aarch64"), Some("arm64"));
        assert_eq!(arch_suffix("riscv64"), None);
    }

    #[test]
    fn release_tag_url_and_asset_selection() {
        assert_eq!(
            tag_from_release_url("https://github.com/veilzon/veilpdf/releases/tag/v0.2.0"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            tag_from_release_url("https://github.com/veilzon/veilpdf/releases/tag/v0.2.0?x=1"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            tag_from_release_url("https://github.com/other/repo/releases/tag/v0.2.0"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            tag_from_release_url("https://github.com/veilzon/veilpdf"),
            None
        );
        assert_eq!(
            tag_from_release_url("https://github.com/veilzon/veilpdf/releases/tag/v..%2F"),
            None
        );

        let info = release_info_for_tag("v0.2.0", "0.1.4", "x86_64").unwrap();
        assert_eq!(
            info,
            UpdateInfo {
                version: "0.2.0".into(),
                tag: "v0.2.0".into(),
                asset_name: "veilpdf_0.2.0_amd64.deb".into(),
                asset_url: "https://github.com/veilzon/veilpdf/releases/download/v0.2.0/veilpdf_0.2.0_amd64.deb".into(),
            }
        );
        assert!(release_info_for_tag("v0.2.0", "0.2.0", "x86_64").is_none());
        assert!(release_info_for_tag("v0.2.0", "0.1.4", "riscv64").is_none());
        assert!(release_info_for_tag("v../../evil", "0.1.4", "x86_64").is_none());
        assert!(release_info_for_tag("v0.2.0\u{0}evil", "0.1.4", "x86_64").is_none());
    }

    #[test]
    fn fetch_and_validate_deb_from_local_http() {
        let dir = temp_dir("http");
        let url = serve_once("200 OK", b"!<arch>\ndebian-binary   fake payload");
        let dest = dir.join("update.deb");
        fetch_to_file(&url, &dest).unwrap();
        validate_deb_file(&dest).unwrap();
        assert!(std::fs::read(&dest).unwrap().starts_with(b"!<arch>\n"));

        let bad = dir.join("bad.deb");
        std::fs::write(&bad, b"<html>not a deb</html>").unwrap();
        assert!(validate_deb_file(&bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fetch_reports_http_errors_and_removes_partial_file() {
        let dir = temp_dir("http-error");
        let url = serve_once("404 Not Found", b"not found");
        let dest = dir.join("missing.deb");
        let err = fetch_to_file(&url, &dest).unwrap_err();
        assert!(err.contains("404"), "{err}");
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_update_from_url_writes_validated_asset() {
        let dir = temp_dir("download");
        let url = serve_once("200 OK", b"!<arch>\nveilpdf package");
        let out = download_update_from_url(&url, "veilpdf_0.2.0_amd64.deb", &dir).unwrap();
        assert_eq!(out, dir.join("veilpdf_0.2.0_amd64.deb"));
        assert!(std::fs::read(&out).unwrap().starts_with(b"!<arch>\n"));

        let bad_url = serve_once("200 OK", b"<html>oops</html>");
        assert!(download_update_from_url(&bad_url, "bad.deb", &dir).is_err());
        assert!(!dir.join("bad.deb").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_command_uses_pkexec_apt_get_and_noninteractive_frontend() {
        let cmd = install_command(Path::new("/tmp/veil pdf/update.deb"));
        assert_eq!(cmd.get_program(), "pkexec");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "/usr/bin/env",
                "DEBIAN_FRONTEND=noninteractive",
                "/usr/bin/apt-get",
                "install",
                "-y",
                "--no-install-recommends",
                "/tmp/veil pdf/update.deb",
            ]
        );
    }

    #[test]
    fn check_for_update_with_reads_local_latest_url_response() {
        let url = serve_once("200 OK", b"");
        let latest_url = format!("{}/releases/tag/v0.3.0", url.trim_end_matches("/release"));
        let info = check_for_update_with(&latest_url, "0.1.4", "x86_64")
            .unwrap()
            .unwrap();
        assert_eq!(info.version, "0.3.0");
        assert_eq!(info.asset_name, "veilpdf_0.3.0_amd64.deb");

        let err_url = serve_once("500 Internal Server Error", b"boom");
        assert!(check_for_update_with(&err_url, "0.1.4", "x86_64").is_err());
    }
}
