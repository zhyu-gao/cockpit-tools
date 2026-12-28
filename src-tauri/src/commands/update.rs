use crate::modules::linux_updater::{self, UpdateRuntimeInfo};
use crate::modules::logger;
use crate::modules::update_checker::{
    self, ReleaseHistoryItem, ReleaseNotes, UpdateSettings, VersionJumpInfo,
};
use std::time::Instant;

/// Check if we should check for updates (based on interval settings)
#[tauri::command]
pub fn should_check_updates() -> Result<bool, String> {
    // #1104: respect external-network kill switch for auto update probes.
    if !crate::modules::config::get_user_config().external_network_enabled {
        return Ok(false);
    }
    let settings = update_checker::load_update_settings()?;
    Ok(update_checker::should_check_for_updates(&settings))
}

/// Update the last check time
#[tauri::command]
pub fn update_last_check_time() -> Result<(), String> {
    let started = Instant::now();
    let result = update_checker::update_last_check_time();
    match &result {
        Ok(_) => logger::log_info(&format!(
            "[StartupPerf][UpdaterCommand] update_last_check_time completed in {}ms",
            started.elapsed().as_millis()
        )),
        Err(err) => logger::log_error(&format!(
            "[StartupPerf][UpdaterCommand] update_last_check_time failed in {}ms: {}",
            started.elapsed().as_millis(),
            err
        )),
    }
    result
}

/// Get update settings
#[tauri::command]
pub fn get_update_settings() -> Result<UpdateSettings, String> {
    let started = Instant::now();
    let result = update_checker::load_update_settings();
    match &result {
        Ok(settings) => logger::log_info(&format!(
            "[StartupPerf][UpdaterCommand] get_update_settings completed in {}ms: auto_check={}, auto_install={}, last_check_time={}",
            started.elapsed().as_millis(),
            settings.auto_check,
            settings.auto_install,
            settings.last_check_time
        )),
        Err(err) => logger::log_error(&format!(
            "[StartupPerf][UpdaterCommand] get_update_settings failed in {}ms: {}",
            started.elapsed().as_millis(),
            err
        )),
    }
    result
}

/// Patch only the updater fields changed by the caller.
#[tauri::command]
pub fn patch_update_settings(
    auto_check: Option<bool>,
    check_interval_hours: Option<u64>,
    auto_install: Option<bool>,
    last_run_version: Option<String>,
    remind_on_update: Option<bool>,
    skipped_version: Option<String>,
) -> Result<UpdateSettings, String> {
    update_checker::patch_update_settings(move |settings| {
        if let Some(value) = auto_check {
            settings.auto_check = value;
        }
        if let Some(value) = check_interval_hours {
            settings.check_interval_hours = value;
        }
        if let Some(value) = auto_install {
            settings.auto_install = value;
        }
        if let Some(value) = last_run_version {
            settings.last_run_version = value;
        }
        if let Some(value) = remind_on_update {
            settings.remind_on_update = value;
        }
        if let Some(value) = skipped_version {
            settings.skipped_version = value;
        }
    })
}

/// Check if a version jump occurred (for post-update changelog display)
#[tauri::command]
pub async fn check_version_jump() -> Result<Option<VersionJumpInfo>, String> {
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(update_checker::check_version_jump)
        .await
        .map_err(|error| error.to_string())?;
    match &result {
        Ok(Some(info)) => logger::log_info(&format!(
            "[StartupPerf][UpdaterCommand] check_version_jump hit in {}ms: {} -> {}",
            started.elapsed().as_millis(),
            info.previous_version,
            info.current_version
        )),
        Ok(None) => logger::log_info(&format!(
            "[StartupPerf][UpdaterCommand] check_version_jump completed in {}ms: no jump",
            started.elapsed().as_millis()
        )),
        Err(err) => logger::log_error(&format!(
            "[StartupPerf][UpdaterCommand] check_version_jump failed in {}ms: {}",
            started.elapsed().as_millis(),
            err
        )),
    }
    result
}

/// Read the changelog bundled with the application.
#[tauri::command]
pub async fn get_release_history(
    locale: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<ReleaseHistoryItem>, String> {
    tokio::task::spawn_blocking(move || {
        update_checker::get_local_release_history(locale.as_deref(), limit)
    })
    .await
    .map_err(|error| error.to_string())
}

/// Return bundled notes immediately while installation-time notes are read separately.
#[tauri::command]
pub async fn get_bundled_release_notes(version: String) -> Result<ReleaseNotes, String> {
    tokio::task::spawn_blocking(move || update_checker::get_bundled_release_notes(&version))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_pending_release_notes(version: String) -> Result<Option<ReleaseNotes>, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::task::spawn_blocking(move || update_checker::get_pending_release_notes(&version)),
    )
    .await
    .map_err(|_| "Local update notes read timed out".to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn save_pending_update_notes(
    version: String,
    release_notes: String,
    release_notes_zh: String,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        update_checker::save_pending_update_notes(version, release_notes, release_notes_zh)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Write updater lifecycle logs from frontend into app.log
#[tauri::command]
pub fn update_log(level: String, message: String) -> Result<(), String> {
    let level = level.trim().to_lowercase();
    let message = message.trim();
    if message.is_empty() {
        return Ok(());
    }

    let text = format!("[Updater] {}", message);
    match level.as_str() {
        "error" => logger::log_error(&text),
        "warn" | "warning" => logger::log_warn(&text),
        _ => logger::log_info(&text),
    }

    Ok(())
}

#[tauri::command]
pub async fn get_update_runtime_info() -> Result<UpdateRuntimeInfo, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::task::spawn_blocking(linux_updater::get_update_runtime_info),
    )
    .await
    .map_err(|_| "UPDATE_RUNTIME_DETECTION_TIMEOUT")?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn install_linux_update(
    app: tauri::AppHandle,
    expected_version: Option<String>,
) -> Result<(), String> {
    linux_updater::install_linux_update(app, expected_version).await
}

// Opening the app bundle through LaunchServices after the old process exits
// keeps the new app out of the old registration's subtree.
#[cfg(target_os = "macos")]
const MACOS_UPDATE_RELAUNCH: &str = r#"
bundle="$1"
shift
while IFS= read -r line; do :; done
if [ "$#" -eq 0 ]; then
    exec /usr/bin/open -n -a "$bundle"
fi
exec /usr/bin/open -n -a "$bundle" --args "$@"
"#;

#[cfg(target_os = "macos")]
fn macos_update_bundle(executable: &std::path::Path) -> Option<&std::path::Path> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then_some(bundle)
}

#[tauri::command]
pub fn relaunch_after_update(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::{ChildStdin, Command, Stdio};
        use std::sync::Mutex;
        use tauri::Manager;

        // Holding the writer until this process exits is more reliable than
        // sleeping or checking whether a PID still exists.
        static RELAUNCH_PIPE: Mutex<Option<ChildStdin>> = Mutex::new(None);
        let env = app.env();
        let exe = tauri::process::current_binary(&env).map_err(|error| error.to_string())?;
        if let Some(bundle) = macos_update_bundle(&exe) {
            let mut pipe = RELAUNCH_PIPE.lock().map_err(|error| error.to_string())?;
            if pipe.is_some() {
                return Ok(());
            }
            let spawn_guard = crate::modules::app_lifecycle::acquire_process_spawn_guard(
                "macOS 更新重启",
            ).map_err(|error| error.to_string())?;
            let mut child = Command::new("/bin/sh")
                .args(["-c", MACOS_UPDATE_RELAUNCH, "cockpit-update-relaunch"])
                .arg(bundle)
                .args(env.args_os.iter().skip(1))
                .env_remove("__CFBundleIdentifier")
                .env_remove("XPC_SERVICE_NAME")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .map_err(|error| format!("无法安排 macOS 更新重启: {error}"))?;
            *pipe = child.stdin.take();
            drop(spawn_guard);
            drop(pipe);
            crate::modules::floating_card_window::request_app_exit();
            app.exit(0);
            return Ok(());
        }
    }

    app.request_restart();
    Ok(())
}

// Fork releases publish unsigned Windows packages without Tauri updater manifests.
// On Windows, check and download updates from our own GitHub Releases instead of
// plugins.updater.endpoints (which point to the upstream jlcodes99 repository).

const FORK_RELEASE_API_URL: &str =
    "https://api.github.com/repos/zhyu-gao/cockpit-tools/releases/latest";
const FORK_RELEASE_LATEST_PAGE: &str =
    "https://github.com/zhyu-gao/cockpit-tools/releases/latest";
const FORK_RELEASE_TAG_PREFIX: &str =
    "https://github.com/zhyu-gao/cockpit-tools/releases/tag/";
const FORK_RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/zhyu-gao/cockpit-tools/releases/download/";

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubReleaseUpdateInfo {
    pub version: String,
    pub tag_name: String,
    pub current_version: String,
    pub notes: String,
    pub html_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub asset_size: u64,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NsisDownloadEventData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_length: Option<u64>,
}

#[derive(Clone, serde::Serialize)]
pub struct NsisDownloadEvent {
    pub event: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<NsisDownloadEventData>,
}

fn parse_version_triple(value: &str) -> Option<(u64, u64, u64)> {
    let trimmed = value.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn is_version_newer(latest: &str, current: &str) -> bool {
    match (parse_version_triple(latest), parse_version_triple(current)) {
        (Some(left), Some(right)) => left > right,
        _ => false,
    }
}

fn expected_asset_name(version: &str, portable: bool) -> String {
    if portable {
        format!("Cockpit.Tools_{}_x64-portable.zip", version)
    } else {
        format!("Cockpit.Tools_{}_x64-setup.exe", version)
    }
}

fn asset_suffix(portable: bool) -> &'static str {
    if portable { "_x64-portable.zip" } else { "_x64-setup.exe" }
}

fn build_github_release_update_info(
    tag_name: &str,
    notes: String,
    html_url: String,
    download_url: String,
    asset_name: String,
    asset_size: u64,
    current_version: &str,
) -> Option<GithubReleaseUpdateInfo> {
    let trimmed_tag = tag_name.trim();
    let version = trimmed_tag
        .strip_prefix('v')
        .or_else(|| trimmed_tag.strip_prefix('V'))
        .unwrap_or(trimmed_tag)
        .to_string();
    if !is_version_newer(&version, current_version) {
        return None;
    }
    Some(GithubReleaseUpdateInfo {
        version,
        tag_name: trimmed_tag.to_string(),
        current_version: current_version.to_string(),
        notes,
        html_url,
        download_url,
        asset_name,
        asset_size,
    })
}

async fn fetch_latest_tag_via_redirect() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent("Cockpit-Tools-Updater")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(8))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| format!("创建更新兜底客户端失败: {e}"))?;
    let response = client
        .get(FORK_RELEASE_LATEST_PAGE)
        .send()
        .await
        .map_err(|e| format!("访问 Releases 最新页面失败: {e}"))?;
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let tag = location
        .split("/tag/")
        .nth(1)
        .map(|tail| tail.split(['?', '#']).next().unwrap_or(tail).trim().to_string())
        .filter(|tag| tag.starts_with('v'))
        .ok_or_else(|| format!("Releases 最新页面未返回有效 tag（HTTP {}）", response.status()))?;
    Ok(tag)
}

#[tauri::command]
pub async fn check_github_release_update(
    current_version: String,
    portable: bool,
) -> Result<Option<GithubReleaseUpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .user_agent("Cockpit-Tools-Updater")
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("创建更新检查客户端失败: {e}"))?;

    let api_result = client
        .get(FORK_RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .header("Cache-Control", "no-cache")
        .send()
        .await;

    match api_result {
        Ok(response) if response.status().is_success() => {
            let value: serde_json::Value = response
                .json()
                .await
                .map_err(|e| format!("解析 GitHub Release 信息失败: {e}"))?;
            if value.get("draft").and_then(|v| v.as_bool()) == Some(true)
                || value.get("prerelease").and_then(|v| v.as_bool()) == Some(true)
            {
                return Ok(None);
            }
            let tag_name = value
                .get("tag_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if tag_name.is_empty() {
                return Err("GitHub 返回的 Release 缺少 tag_name".into());
            }
            let notes = value
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let html_url = value
                .get("html_url")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{FORK_RELEASE_TAG_PREFIX}{tag_name}"));
            let version = tag_name.trim_start_matches(['v', 'V']).to_string();
            let asset_name = expected_asset_name(&version, portable);
            let mut download_url = format!("{FORK_RELEASE_DOWNLOAD_PREFIX}{tag_name}/{asset_name}");
            let mut asset_size = 0u64;
            let mut found_asset = false;
            if let Some(assets) = value.get("assets").and_then(|v| v.as_array()) {
                let matched = assets
                    .iter()
                    .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(asset_name.as_str()))
                    .or_else(|| {
                        let suffix = asset_suffix(portable);
                        assets.iter().find(|a| {
                            a.get("name")
                                .and_then(|n| n.as_str())
                                .is_some_and(|name| name.ends_with(suffix))
                        })
                    });
                if let Some(asset) = matched {
                    found_asset = true;
                    if let Some(url) = asset.get("browser_download_url").and_then(|u| u.as_str()) {
                        if url.starts_with(FORK_RELEASE_DOWNLOAD_PREFIX) {
                            download_url = url.to_string();
                        }
                    }
                    asset_size = asset.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
                }
            }
            if is_version_newer(&version, &current_version) && !found_asset {
                return Err(format!("新版 {tag_name} 暂未找到对应的 Windows 安装包资产"));
            }
            let result = build_github_release_update_info(
                &tag_name, notes, html_url, download_url, asset_name, asset_size, &current_version,
            );
            logger::log_info(&format!(
                "[Updater] 查询自有仓库 GitHub Releases: current={}, latest={}, has_update={}",
                current_version, tag_name, result.is_some()
            ));
            Ok(result)
        }
        Ok(response) => {
            let status = response.status();
            logger::log_warn(&format!(
                "[Updater] GitHub Releases API 返回状态 {}，尝试使用 Releases 页面兜底",
                status
            ));
            let tag = fetch_latest_tag_via_redirect().await?;
            let fallback_asset =
                expected_asset_name(&tag.trim_start_matches(['v', 'V']).to_string(), portable);
            let info = build_github_release_update_info(
                &tag,
                String::new(),
                format!("{FORK_RELEASE_TAG_PREFIX}{tag}"),
                format!("{FORK_RELEASE_DOWNLOAD_PREFIX}{tag}/{fallback_asset}"),
                fallback_asset,
                0,
                &current_version,
            );
            logger::log_info(&format!(
                "[Updater] Releases 页面兜底检查结果: current={}, latest={}, has_update={}",
                current_version, tag, info.is_some()
            ));
            Ok(info)
        }
        Err(error) => {
            logger::log_warn(&format!(
                "[Updater] GitHub Releases API 请求失败: {}，尝试 Releases 页面兜底",
                error
            ));
            let tag = fetch_latest_tag_via_redirect().await.map_err(|fallback_err| {
                format!("GitHub 更新检查失败（API: {error}；页面兜底: {fallback_err}）")
            })?;
            let fallback_asset =
                expected_asset_name(&tag.trim_start_matches(['v', 'V']).to_string(), portable);
            Ok(build_github_release_update_info(
                &tag,
                String::new(),
                format!("{FORK_RELEASE_TAG_PREFIX}{tag}"),
                format!("{FORK_RELEASE_DOWNLOAD_PREFIX}{tag}/{fallback_asset}"),
                fallback_asset,
                0,
                &current_version,
            ))
        }
    }
}

#[tauri::command]
pub async fn download_nsis_update_package(
    version: String,
    download_url: String,
    on_event: tauri::ipc::Channel<NsisDownloadEvent>,
) -> Result<String, String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let version = version.trim().to_string();
    if version.is_empty()
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err("无效的更新版本号".into());
    }
    if !download_url.starts_with(FORK_RELEASE_DOWNLOAD_PREFIX) {
        return Err("更新下载地址不在允许的仓库 Release 范围内".into());
    }

    let dir = std::env::temp_dir().join("cockpit-updater");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("创建更新下载目录失败: {e}"))?;
    let filename = format!("Cockpit.Tools_{}_x64-setup.exe", version);
    let final_path = dir.join(&filename);
    let part_path = dir.join(format!("{}.part", filename));
    if part_path.exists() {
        let _ = std::fs::remove_file(&part_path);
    }

    let client = reqwest::Client::builder()
        .user_agent("Cockpit-Tools-Updater")
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(10 * 60))
        .build()
        .map_err(|e| format!("创建下载客户端失败: {e}"))?;
    let response = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("下载更新安装包失败: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("下载更新安装包返回 HTTP {}", response.status()));
    }
    let total = response.content_length().unwrap_or(0);
    let _ = on_event.send(NsisDownloadEvent {
        event: "Started",
        data: Some(NsisDownloadEventData {
            content_length: if total > 0 { Some(total) } else { None },
            chunk_length: None,
        }),
    });

    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| format!("创建临时安装包文件失败: {e}"))?;
    let mut downloaded: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取更新安装包数据失败: {e}"))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("写入更新安装包失败: {e}"))?;
        downloaded += chunk.len() as u64;
        let _ = on_event.send(NsisDownloadEvent {
            event: "Progress",
            data: Some(NsisDownloadEventData {
                content_length: None,
                chunk_length: Some(chunk.len() as u64),
            }),
        });
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新更新安装包文件失败: {e}"))?;
    drop(file);

    if downloaded == 0 || (total > 0 && downloaded != total) {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!(
            "下载文件大小校验失败: downloaded={}, expected={}",
            downloaded, total
        ));
    }
    if final_path.exists() {
        std::fs::remove_file(&final_path)
            .map_err(|e| format!("清理旧安装包缓存失败: {e}"))?;
    }
    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| format!("保存安装包文件失败: {e}"))?;
    let _ = on_event.send(NsisDownloadEvent {
        event: "Finished",
        data: None,
    });
    logger::log_info(&format!(
        "[Updater] 更新安装包下载完成: path={}, bytes={}",
        final_path.display(),
        downloaded
    ));
    Ok(final_path.to_string_lossy().to_string())
}

#[cfg(target_os = "windows")]
fn ps_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[tauri::command]
pub fn install_nsis_update_package_and_exit(
    app: tauri::AppHandle,
    package_path: String,
) -> Result<(), String> {
    let canonical = std::fs::canonicalize(&package_path)
        .map_err(|e| format!("安装包不存在或不可读: {e}"))?;
    let temp_root = std::env::temp_dir()
        .canonicalize()
        .map_err(|e| format!("读取临时目录失败: {e}"))?;
    let is_exe = canonical
        .extension()
        .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"));
    if !canonical.starts_with(&temp_root) || !is_exe {
        return Err("安装包路径不在允许的临时目录内或不是可执行文件".into());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("读取当前程序路径失败: {e}"))?;
        let script = format!(
            "$targetPid = {}; $deadline = (Get-Date).AddSeconds(60); \
             while ((Get-Process -Id $targetPid -ErrorAction SilentlyContinue) -and ((Get-Date) -lt $deadline)) {{ Start-Sleep -Milliseconds 300 }}; \
             Start-Sleep -Seconds 1; \
             $setup = {}; \
             if (Test-Path -LiteralPath $setup) {{ \
                 Start-Process -FilePath $setup -ArgumentList '/S','/R','/UPDATE' -Wait; \
                 Start-Sleep -Seconds 2; \
                 if (-not (Get-Process -Name 'cockpit-tools' -ErrorAction SilentlyContinue)) {{ \
                     $appExe = {}; \
                     if (Test-Path -LiteralPath $appExe) {{ Start-Process -FilePath $appExe }} \
                 }} \
             }}",
            std::process::id(),
            ps_single_quote(&canonical.to_string_lossy()),
            ps_single_quote(&current_exe.to_string_lossy()),
        );
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("启动更新安装任务失败: {e}"))?;
        logger::log_info("[Updater] 已启动 NSIS 静默覆盖安装守护任务，正在退出当前进程...");
        app.exit(0);
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("仅 Windows 支持此安装方式".into())
    }
}
