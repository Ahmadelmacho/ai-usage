//! GitHub Releases update check (`Ahmadelmacho/ai-usage`) and sleek native in-app updater:
//! streams AIUsage.zip with live progress, verifies GitHub's SHA-256 digest in pure Rust,
//! extracts safely, and runs `install.ps1` completely silently with automatic restart & cleanup.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use reqwest::blocking::Client;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::providers::now_epoch;
use crate::win::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

pub const REPO: &str = "Ahmadelmacho/ai-usage";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const TOAST_ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

/// Sends a silent, native Windows 10/11 toast notification branded as "AI Usage".
/// Registers per-user HKCU AppUserModelId + `aiusage://` URI handler (no admin needed)
/// so clicking the notification opens AI Usage and clicking "Update now" starts updating immediately.
pub fn notify_update(tag: &str) {
    if parse_tag(tag).is_none() {
        return;
    }
    let clean = tag.trim();
    let icon_path = crate::win::work_dir().join("toast-icon.png");
    let _ = fs::write(&icon_path, TOAST_ICON_PNG);

    let exe_path = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let icon_str = icon_path.to_string_lossy().replace('\'', "''");
    let exe_str = exe_path.replace('\'', "''");

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let ps = format!(r"{sys_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = format!(
        "$aumid = 'AIUsage.App'; \
         $reg = 'HKCU:\\Software\\Classes\\AppUserModelId\\' + $aumid; \
         New-Item -Path $reg -Force | Out-Null; \
         Set-ItemProperty -Path $reg -Name 'DisplayName' -Value 'AI Usage'; \
         Set-ItemProperty -Path $reg -Name 'IconUri' -Value '{icon_str}'; \
         Set-ItemProperty -Path $reg -Name 'IconBackgroundColor' -Value '0'; \
         $nset = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\' + $aumid; \
         New-Item -Path $nset -Force | Out-Null; \
         Set-ItemProperty -Path $nset -Name 'Enabled' -Value 1 -Type DWord; \
         Set-ItemProperty -Path $nset -Name 'ShowInActionCenter' -Value 1 -Type DWord; \
         $proto = 'HKCU:\\Software\\Classes\\aiusage'; \
         New-Item -Path ($proto + '\\shell\\open\\command') -Force | Out-Null; \
         Set-ItemProperty -Path $proto -Name '(Default)' -Value 'URL:AI Usage'; \
         Set-ItemProperty -Path $proto -Name 'URL Protocol' -Value ''; \
         Set-ItemProperty -Path ($proto + '\\shell\\open\\command') -Name '(Default)' -Value ('\"' + '{exe_str}' + '\" \"%1\"'); \
         $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'AI Usage.lnk'; \
         if (Test-Path -LiteralPath $lnk) {{ \
           try {{ \
             Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; using System.Runtime.InteropServices.ComTypes; public static class AiuLnk {{ [ComImport, Guid(\"00021401-0000-0000-C000-000000000046\")] class SL {{}} [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid(\"886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99\")] interface IPS {{ int a(out uint c); int b(uint i, out PK k); int c(ref PK k, out PV v); int SetValue(ref PK k, ref PV v); int Commit(); }} [StructLayout(LayoutKind.Sequential, Pack=4)] struct PK {{ public Guid g; public uint p; }} [StructLayout(LayoutKind.Explicit)] struct PV {{ [FieldOffset(0)] public ushort vt; [FieldOffset(8)] public IntPtr s; }} public static void Set(string path, string id) {{ var l = new SL(); var pf = (IPersistFile)l; pf.Load(path, 2); var ps = (IPS)l; var k = new PK {{ g = new Guid(\"9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3\"), p = 5 }}; var v = new PV {{ vt = 31, s = Marshal.StringToCoTaskMemUni(id) }}; try {{ ps.SetValue(ref k, ref v); ps.Commit(); pf.Save(path, true); }} finally {{ Marshal.FreeCoTaskMem(v.s); }} }} }}' -ErrorAction SilentlyContinue; \
             [AiuLnk]::Set($lnk, $aumid); \
           }} catch {{}} \
         }}; \
         [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
         [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null; \
         $x = New-Object Windows.Data.Xml.Dom.XmlDocument; \
         $x.LoadXml(\"<toast activationType='protocol' launch='aiusage://open'><visual><binding template='ToastGeneric'><text>AI Usage {clean} is available</text><text>Click Update now to install in one click.</text></binding></visual><actions><action content='Update now' activationType='protocol' arguments='aiusage://update'/><action content='Open' activationType='protocol' arguments='aiusage://open'/></actions><audio silent='true'/></toast>\"); \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($aumid).Show([Windows.UI.Notifications.ToastNotification]::new($x))"
    );
    let _ = Command::new(&ps)
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .env_remove("PSMODULEPATH")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateProgress {
    pub stage: String, // "fetching" | "downloading" | "verifying" | "installing" | "error"
    pub tag: String,
    pub percent: u8,
    pub detail: String,
    pub error: Option<String>,
}

pub fn parse_tag(tag: &str) -> Option<Vec<u32>> {
    let trimmed = tag.trim();
    let rest = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if rest.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in rest.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u32>().ok()?);
    }
    Some(parts)
}

pub fn is_newer(tag: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parse_tag(tag), parse_tag(current)) else {
        return false;
    };
    a > b
}

pub enum CheckError {
    RateLimitedUntil(f64),
    Other,
}

pub fn check_latest(strict: bool) -> Result<Option<String>, CheckError> {
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| CheckError::Other)?;
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = client
        .get(&url)
        .header("User-Agent", "ai-usage-updater")
        .header("Accept", "application/vnd.github+json")
        .send();

    let resp = match resp {
        Ok(r) => r,
        Err(_) => return if strict { Err(CheckError::Other) } else { Ok(None) },
    };

    let status = resp.status().as_u16();
    if status == 403 || status == 429 {
        if !strict {
            return Ok(None);
        }
        let now = now_epoch();
        let mut until: Option<f64> = None;
        let headers = resp.headers();
        if headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            == Some("0")
            && let Some(t) = headers
                .get("x-ratelimit-reset")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
            && t.is_finite()
            && t >= now - 60.0
            && t <= now + 86400.0
        {
            until = Some(t);
        }
        if let Some(ra) = headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<f64>().ok())
        {
            let t = now + ra;
            if t.is_finite() && t >= now - 60.0 && t <= now + 86400.0 {
                until = Some(until.map_or(t, |cur| cur.max(t)));
            }
        }
        return match until {
            Some(t) => Err(CheckError::RateLimitedUntil(t)),
            None => Err(CheckError::Other),
        };
    }

    if status != 200 {
        return if strict { Err(CheckError::Other) } else { Ok(None) };
    }

    let Ok(rel) = resp.json::<Value>() else {
        return if strict { Err(CheckError::Other) } else { Ok(None) };
    };
    if rel.get("draft").and_then(Value::as_bool) == Some(true)
        || rel.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return Ok(None);
    }
    let Some(tag) = rel.get("tag_name").and_then(Value::as_str) else {
        return Ok(None);
    };
    if is_newer(tag, VERSION) {
        Ok(Some(tag.to_string()))
    } else {
        Ok(None)
    }
}

fn find_install_ps1(dir: &Path) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("install.ps1"))
        {
            return Some(p);
        }
        if p.is_dir()
            && let Some(found) = find_install_ps1(&p)
        {
            return Some(found);
        }
    }
    None
}

fn extract_zip_safe(zip_path: &Path, dst_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|_| "Could not open downloaded archive".to_string())?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|_| "Downloaded archive is corrupted".to_string())?;
    fs::create_dir_all(dst_dir).map_err(|_| "Could not create temp folder".to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|_| "Could not read archive entry".to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dst_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|_| "Could not create directory".to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|_| "Could not create directory".to_string())?;
            }
            let mut out =
                File::create(&out_path).map_err(|_| "Could not extract file".to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|_| "Could not extract file".to_string())?;
        }
    }
    Ok(())
}

/// Native in-app updater: downloads AIUsage.zip with live progress, verifies SHA-256 against
/// GitHub Releases API, extracts, and runs `install.ps1` silently so the app restarts seamlessly
/// with zero lingering PowerShell console.
pub fn run_in_app_update<F>(tag: Option<&str>, api_base: &str, mut emit: F) -> Result<(), String>
where
    F: FnMut(UpdateProgress),
{
    let display_tag = tag.unwrap_or("latest").to_string();
    emit(UpdateProgress {
        stage: "fetching".into(),
        tag: display_tag.clone(),
        percent: 5,
        detail: "Checking release details…".into(),
        error: None,
    });

    let meta = (|| -> Result<(Client, String, String, String, PathBuf), String> {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|_| "Could not start download client".to_string())?;

        let rel_url = if let Some(t) = tag.filter(|t| parse_tag(t).is_some()) {
            format!("{}/repos/{REPO}/releases/tags/{t}", api_base.trim_end_matches('/'))
        } else {
            format!("{}/repos/{REPO}/releases/latest", api_base.trim_end_matches('/'))
        };

        let rel: Value = client
            .get(&rel_url)
            .header("User-Agent", "ai-usage-updater")
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|_| "Could not reach GitHub. Check your connection.".to_string())?
            .error_for_status()
            .map_err(|e| format!("GitHub returned HTTP {}", e.status().map(|s| s.as_u16()).unwrap_or(0)))?
            .json()
            .map_err(|_| "Could not read GitHub release details".to_string())?;

        let tag_name = rel
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or(&display_tag)
            .to_string();
        if !is_newer(&tag_name, VERSION) {
            return Err(format!("Already up to date (v{VERSION})"));
        }

        let asset = rel
            .get("assets")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|a| a.get("name").and_then(Value::as_str) == Some("AIUsage.zip"))
            })
            .ok_or_else(|| format!("Release {tag_name} has no AIUsage.zip"))?;

        let digest = asset
            .get("digest")
            .and_then(Value::as_str)
            .unwrap_or("");
        let want_sha = digest
            .strip_prefix("sha256:")
            .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| format!("Release {tag_name} has no valid SHA-256 checksum"))?
            .to_ascii_lowercase();

        let dl_url = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://127.0.0.1:"))
            .ok_or_else(|| "Invalid download URL in release".to_string())?
            .to_string();

        let tmp_dir = std::env::temp_dir().join(format!("AIUsage-upd-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp_dir).map_err(|_| "Could not create temp directory".to_string())?;
        Ok((client, tag_name, want_sha, dl_url, tmp_dir))
    })();

    let (client, tag_name, want_sha, dl_url, tmp_dir) = match meta {
        Ok(v) => v,
        Err(e) => {
            emit(UpdateProgress {
                stage: "error".into(),
                tag: display_tag,
                percent: 0,
                detail: String::new(),
                error: Some(e.clone()),
            });
            return Err(e);
        }
    };
    let zip_path = tmp_dir.join("AIUsage.zip");

    let run = (|| -> Result<PathBuf, String> {
        emit(UpdateProgress {
            stage: "downloading".into(),
            tag: tag_name.clone(),
            percent: 10,
            detail: format!("Downloading AI Usage {tag_name}…"),
            error: None,
        });

        let mut resp = client
            .get(&dl_url)
            .header("User-Agent", "ai-usage-updater")
            .send()
            .map_err(|_| "Download failed. Check your connection.".to_string())?
            .error_for_status()
            .map_err(|e| format!("Download failed (HTTP {})", e.status().map(|s| s.as_u16()).unwrap_or(0)))?;

        let total = resp.content_length().unwrap_or(0);
        let mut out_file =
            File::create(&zip_path).map_err(|_| "Could not write download file".to_string())?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65536];
        let mut downloaded: u64 = 0;
        let mut last_pct: u8 = 10;

        loop {
            let n = resp
                .read(&mut buf)
                .map_err(|_| "Download interrupted. Try again.".to_string())?;
            if n == 0 {
                break;
            }
            out_file
                .write_all(&buf[..n])
                .map_err(|_| "Could not write download file".to_string())?;
            hasher.update(&buf[..n]);
            downloaded += n as u64;

            if total > 0 {
                let pct = 10 + ((downloaded * 70) / total).min(70) as u8;
                if pct >= last_pct + 2 || downloaded == total {
                    last_pct = pct;
                    emit(UpdateProgress {
                        stage: "downloading".into(),
                        tag: tag_name.clone(),
                        percent: pct,
                        detail: format!(
                            "Downloading {:.1} / {:.1} MB…",
                            downloaded as f64 / 1_048_576.0,
                            total as f64 / 1_048_576.0
                        ),
                        error: None,
                    });
                }
            }
        }
        drop(out_file);

        emit(UpdateProgress {
            stage: "verifying".into(),
            tag: tag_name.clone(),
            percent: 84,
            detail: "Verifying SHA-256 signature…".into(),
            error: None,
        });

        let got_sha = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if got_sha != want_sha {
            return Err("SHA-256 verification failed. Nothing was installed.".to_string());
        }

        emit(UpdateProgress {
            stage: "installing".into(),
            tag: tag_name.clone(),
            percent: 92,
            detail: "Extracting & restarting AI Usage…".into(),
            error: None,
        });

        let app_dir = tmp_dir.join("app");
        extract_zip_safe(&zip_path, &app_dir)?;
        let install_ps1 = find_install_ps1(&app_dir)
            .ok_or_else(|| "Release archive is missing install.ps1".to_string())?;
        Ok(install_ps1)
    })();

    let install_ps1 = match run {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_dir);
            emit(UpdateProgress {
                stage: "error".into(),
                tag: tag_name,
                percent: 0,
                detail: String::new(),
                error: Some(e.clone()),
            });
            return Err(e);
        }
    };

    // Launch install.ps1 completely silently, detached from this process, and remove temp dir after
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let ps = format!(r"{sys_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let install_str = install_ps1.to_string_lossy().replace('\'', "''");
    let tmp_str = tmp_dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "& '{install_str}' -Silent; Remove-Item -LiteralPath '{tmp_str}' -Recurse -Force -ErrorAction SilentlyContinue"
    );

    let base_flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    let spawn_with = |flags: u32| {
        Command::new(&ps)
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ])
            .current_dir(std::env::temp_dir())
            .env_remove("PSMODULEPATH")
            .creation_flags(flags)
            .spawn()
    };

    if spawn_with(base_flags | CREATE_BREAKAWAY_FROM_JOB).is_err()
        && let Err(e) = spawn_with(base_flags)
    {
        let _ = fs::remove_dir_all(&tmp_dir);
        let msg = format!("Could not start installer ({e})");
        emit(UpdateProgress {
            stage: "error".into(),
            tag: tag_name,
            percent: 0,
            detail: String::new(),
            error: Some(msg.clone()),
        });
        return Err(msg);
    }

    emit(UpdateProgress {
        stage: "installing".into(),
        tag: tag_name,
        percent: 100,
        detail: "Finishing update…".into(),
        error: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_comparison() {
        assert_eq!(parse_tag("v1.4.2"), Some(vec![1, 4, 2]));
        assert_eq!(parse_tag("v1.2-beta"), None);
        assert!(is_newer("v2.1.0", "2.0.0"));
        assert!(!is_newer("v2.0.0", "2.0.0"));
        assert!(!is_newer("v1.9.9", "2.0.0"));
    }

    #[test]
    fn in_app_updater_never_installs_a_release_that_is_not_newer() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = if path.contains("/releases/") {
                    serde_json::json!({
                        "tag_name": format!("v{VERSION}"),
                        "assets": [{
                            "name": "AIUsage.zip",
                            "digest": format!("sha256:{}", "0".repeat(64)),
                            "browser_download_url": format!("http://127.0.0.1:{port}/dl/AIUsage.zip")
                        }]
                    })
                    .to_string()
                    .into_bytes()
                } else {
                    b"zip bytes".to_vec()
                };
                let _ = seen.send(path);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(hdr.as_bytes());
                let _ = s.write_all(&body);
            }
        });

        let mut stages = Vec::new();
        let res = run_in_app_update(None, &format!("http://127.0.0.1:{port}"), |p| {
            stages.push(p.stage);
        });
        let paths: Vec<String> = requests.try_iter().collect();
        assert_eq!(res, Err(format!("Already up to date (v{VERSION})")));
        assert_eq!(paths, [format!("/repos/{REPO}/releases/latest")]);
        assert_eq!(stages, ["fetching", "error"]);
    }

    #[test]
    fn in_app_updater_rejects_bad_sha256() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = listener.accept() else { break };
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]);
                let (ct, body) = if req.contains("/releases/") {
                    (
                        "application/json",
                        serde_json::json!({
                            "tag_name": "v9.9.9",
                            "assets": [{
                                "name": "AIUsage.zip",
                                "digest": format!("sha256:{}", "0".repeat(64)),
                                "browser_download_url": format!("http://127.0.0.1:{port}/dl/AIUsage.zip")
                            }]
                        })
                        .to_string()
                        .into_bytes(),
                    )
                } else {
                    ("application/octet-stream", b"corrupted zip bytes".to_vec())
                };
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(hdr.as_bytes());
                let _ = s.write_all(&body);
            }
        });

        let mut stages = Vec::new();
        let res = run_in_app_update(Some("v9.9.9"), &format!("http://127.0.0.1:{port}"), |p| {
            stages.push(p.stage);
        });
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("SHA-256"));
        assert!(stages.contains(&"verifying".to_string()));
        assert!(stages.contains(&"error".to_string()));
        let _ = srv.join();
    }
}
