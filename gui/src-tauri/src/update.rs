//! 经 GitHub Releases 自动更新。
//!
//! 走的是 `tauri-plugin-updater`,而不是自己拿 reqwest 下载再启动安装器。
//!
//! 以前是后者,代价有三条,每一条都足以让「更新」这件事名存实亡:
//!
//! 1. **签名从来没验过。** `latest.json` 里的 `signature` 字段被读进来又原样丢掉,
//!    下载到什么就执行什么。配置里那把 updater pubkey 纯属摆设。
//! 2. **产物类型是猜的。** 代码按操作系统硬编码扩展名(macOS 一律 `.dmg`),再
//!    `open` 一下。macOS 上这只是弹出一个磁盘映像让用户自己把 .app 拖进
//!    「应用程序」——那不叫自动更新,那叫手动重装。
//! 3. **和发版流程对不上。** 发版侧现在产出的是更新器专用产物(macOS 的
//!    `.app.tar.gz`、Linux 的 `.AppImage.tar.gz`),`open` 一个 tar.gz 只会解压到
//!    下载目录,什么也不会更新。
//!
//! 插件把这三件事一次性解决:验签名(验不过就拒绝安装)、认得每个平台该拿哪种
//! 产物、并且在 macOS / Linux 上是**原地替换**当前这个应用包,不需要用户再动手。
//!
//! 公钥和正式通道的端点在 `tauri.conf.json` 的 `plugins.updater` 里,这里不再重复一份。
//!
//! ## 更新通道
//!
//! 和「服务」页的「换分支」对应:帮忙测试的人可以把客户端换到测试通道,先装上还没正式
//! 发布的版本。通道存在配置的 `update.channel`(见 `config::UpdateChannel`),默认正式。
//!
//! - **正式通道**:只读 `tauri.conf.json` 里的端点,也就是最新正式 release 的 `latest.json`。
//! - **测试通道**:另外再读 [`BETA_ENDPOINT`]。它是一个固定的 release(`updater-beta`)
//!   里的 `latest.json`,CI 每发一个测试版(pre-release,版本号形如 `2.9.0-beta.1`)就覆盖
//!   一次,见 `.github/workflows/build-release.yml` 的 `release-beta`。两份清单各查一次、
//!   **取版本高的**:正式版 2.9.0 发出来之后,停在 2.9.0-beta.3 上的人照样会收到 2.9.0,
//!   不会卡在测试版上等下一个测试版。
//! - **切回正式通道**:插件默认只装「比现在新」的版本,而 `2.8.2 < 2.9.0-beta.1`,测试版
//!   用户切回正式通道后永远等不到更新。所以版本比较由 [`should_offer`] 自己定:正在用的是
//!   测试版时,正式通道上的最新正式版哪怕更旧也提供出来(`is_downgrade`),装不装由用户
//!   点「下载安装」决定,不会自动降级。正在用的是正式版时,行为和加通道之前完全一样。

use semver::Version;
use serde::Serialize;
use tauri::Emitter;
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

use crate::config::UpdateChannel;
use crate::i18n::t;
use crate::tr;

/// 测试通道的清单。CI 每发一个测试版就把这个固定 release 里的 `latest.json` 覆盖一次
/// (`build-release.yml` 的 `BETA_CHANNEL_TAG`,`tests/test_update_channels.py` 核对两边一致)。
/// 这个 release 本身是 pre-release,不会变成「最新 release」,不影响正式通道的端点。
pub const BETA_ENDPOINT: &str =
    "https://github.com/3F3Feng/voice-input-framework/releases/download/updater-beta/latest.json";

/// 更新检查结果。前五个字段保持原样——前端 `App.vue` 按这个形状读;后面的是加通道时加的。
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct UpdateInfo {
    pub available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub body: String,
    pub download_size: u64,
    /// 这次是按哪个通道查的:`"stable"` / `"beta"`。
    pub channel: UpdateChannel,
    /// `latest_version` 是不是测试版(版本号带 `-beta.N` 这类后缀)。
    pub is_prerelease: bool,
    /// 提供的版本比正在用的**旧**:用的是测试版、通道又切回了正式。界面上该说
    /// 「切回正式版 x」,而不是「新版本 x」。
    pub is_downgrade: bool,
    /// 要顺带告诉用户的一句话(比如测试通道的清单没取到、这次只查了正式版)。没有就是空串。
    pub notice: String,
}

/// 当前的更新通道和正在用的版本。`get_update_channel` / `set_update_channel` 返回它。
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ChannelInfo {
    /// `"stable"` / `"beta"`。
    pub channel: UpdateChannel,
    pub current_version: String,
    /// 正在用的是不是测试版。是的话,切回正式通道后「检查更新」会提供最新正式版(降级)。
    pub current_is_prerelease: bool,
}

pub fn channel_info(current: &Version, channel: UpdateChannel) -> ChannelInfo {
    ChannelInfo {
        channel,
        current_version: current.to_string(),
        current_is_prerelease: !current.pre.is_empty(),
    }
}

// ── 规则(纯函数,单测覆盖)──

/// 远端清单里的这个版本要不要提供给用户。插件的 `version_comparator` 用的就是它。
///
/// 比的是 semver:`2.8.2 < 2.9.0-beta.1 < 2.9.0-beta.2 < 2.9.0-beta.10 < 2.9.0`。
pub fn should_offer(channel: UpdateChannel, current: &Version, remote: &Version) -> bool {
    if remote > current {
        return true;
    }
    match channel {
        UpdateChannel::Beta => false,
        // 正在用测试版、通道是正式:正式版哪怕更旧也给出来,让用户能切回去。
        UpdateChannel::Stable => !current.pre.is_empty() && remote.pre.is_empty(),
    }
}

/// 测试通道两份清单各自查到的结果里挑版本高的那个。一样高时用正式通道那份。
pub fn pick_newer<T>(
    stable: Option<(Version, T)>,
    beta: Option<(Version, T)>,
) -> Option<(Version, T)> {
    match (stable, beta) {
        (Some(s), Some(b)) => Some(if b.0 > s.0 { b } else { s }),
        (s, b) => s.or(b),
    }
}

/// 把查到的结果整理成给前端的 [`UpdateInfo`]。`offered`:要提供的版本和它的说明。
pub fn describe(
    channel: UpdateChannel,
    current: &Version,
    offered: Option<(&Version, Option<&str>)>,
    notice: String,
) -> UpdateInfo {
    match offered {
        Some((version, body)) => UpdateInfo {
            available: true,
            current_version: current.to_string(),
            latest_version: version.to_string(),
            body: body
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| tr!("版本 {}", "Version {}", version)),
            // 清单里没有体积,下载时才知道。留 0,前端本来也没用它。
            download_size: 0,
            channel,
            is_prerelease: !version.pre.is_empty(),
            is_downgrade: version < current,
            notice,
        },
        None => UpdateInfo {
            available: false,
            current_version: current.to_string(),
            latest_version: current.to_string(),
            body: String::new(),
            download_size: 0,
            channel,
            is_prerelease: !current.pre.is_empty(),
            is_downgrade: false,
            notice,
        },
    }
}

// ── 查更新 ──

/// 按通道配好的更新器。`endpoint`:换掉 `tauri.conf.json` 里的端点(测试通道用);
/// `None` = 用配置里的正式通道端点。公钥一律用配置里的那把,两个通道同一把签名。
fn updater_for(
    app: &tauri::AppHandle,
    channel: UpdateChannel,
    endpoint: Option<&str>,
) -> Result<Updater, String> {
    let unavailable = |e: tauri_plugin_updater::Error| {
        tr!("更新器不可用: {}", "Updater unavailable: {}", e)
    };
    let mut builder = app
        .updater_builder()
        .version_comparator(move |current, remote| {
            should_offer(channel, &current, &remote.version)
        });
    if let Some(url) = endpoint {
        let url: tauri::Url = url
            .parse()
            .map_err(|e| tr!("更新地址无效: {}", "Invalid update URL: {}", e))?;
        builder = builder.endpoints(vec![url]).map_err(unavailable)?;
    }
    // Windows 上插件拉起安装器后直接 `process::exit(0)`,不经过 `RunEvent::Exit`:
    // 不在这里删会话标记,装完更新后第一次启动就会误报「上次异常退出」。
    // 插件自己的钩子(`cleanup_before_exit`)会被这里覆盖,所以照样调一次。
    // 钩子只在真的装更新时才会跑,只查更新时挂上也没有影响。
    #[cfg(windows)]
    {
        let handle = app.clone();
        builder = builder.on_before_exit(move || {
            crate::crash::end_session();
            handle.cleanup_before_exit();
        });
    }
    builder.build().map_err(unavailable)
}

fn check_failed(e: tauri_plugin_updater::Error) -> String {
    tr!("检查更新失败: {}", "Couldn't check for updates: {}", e)
}

fn with_version(update: Option<Update>) -> Option<(Version, Update)> {
    let update = update?;
    // 插件自己就是按 semver 解析的清单,这里不会失败;万一失败,当作没有这个更新。
    match Version::parse(&update.version) {
        Ok(v) => Some((v, update)),
        Err(e) => {
            eprintln!("[update] 认不出清单里的版本号 {}: {}", update.version, e);
            None
        }
    }
}

/// 按通道查一次。返回挑中的那个更新(没有就是 `None`)和要顺带告诉用户的话。
async fn find(
    app: &tauri::AppHandle,
    channel: UpdateChannel,
) -> Result<(Option<(Version, Update)>, String), String> {
    let stable = updater_for(app, channel, None)?;
    match channel {
        UpdateChannel::Stable => {
            let found = stable.check().await.map_err(check_failed)?;
            Ok((with_version(found), String::new()))
        }
        UpdateChannel::Beta => {
            let beta = updater_for(app, channel, Some(BETA_ENDPOINT))?;
            // 两份一起查:前端「检查更新」只等 10 秒,一份接一份查在慢网络上可能不够。
            let (stable_found, beta_found) = tokio::join!(stable.check(), beta.check());
            match (stable_found, beta_found) {
                (Ok(s), Ok(b)) => Ok((pick_newer(with_version(s), with_version(b)), String::new())),
                // 还没发过测试版时测试通道的清单是 404,插件报「找不到有效的清单」。
                (Ok(s), Err(e)) => {
                    eprintln!("[update] 测试通道的清单没取到: {}", e);
                    Ok((
                        with_version(s),
                        tr!(
                            "测试通道这次没查到(可能还没有发过测试版,或者网络有问题:{}),只查了正式版。",
                            "Couldn't read the beta channel (there may be no beta yet, or a network problem: {}); only checked stable releases.",
                            e
                        ),
                    ))
                }
                (Err(e), Ok(b)) => {
                    eprintln!("[update] 正式通道的清单没取到: {}", e);
                    Ok((
                        with_version(b),
                        tr!(
                            "正式版的清单这次没取到({}),只查了测试版。",
                            "Couldn't read the stable channel ({}); only checked beta releases.",
                            e
                        ),
                    ))
                }
                (Err(e), Err(_)) => Err(check_failed(e)),
            }
        }
    }
}

/// 查一次有没有新版本(按 `channel`)。不下载任何东西。
pub async fn check(app: &tauri::AppHandle, channel: UpdateChannel) -> Result<UpdateInfo, String> {
    let current = app.package_info().version.clone();
    let (found, notice) = find(app, channel).await?;
    let info = describe(
        channel,
        &current,
        found
            .as_ref()
            .map(|(version, update)| (version, update.body.as_deref())),
        notice,
    );
    if info.available {
        eprintln!(
            "[update] channel={:?} current={} latest={} → {}",
            channel,
            info.current_version,
            info.latest_version,
            if info.is_downgrade { "可切回正式版" } else { "有更新" }
        );
    } else {
        eprintln!("[update] channel={:?} current={} → 已是最新", channel, current);
    }
    Ok(info)
}

/// 装完更新、正在重启进新版本。见 `download_and_install` 末尾。
pub static RESTARTING_FOR_UPDATE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 下载并安装(按 `channel` 重新查一次,装查到的那个)。装完重启进新版本。
///
/// 签名验不过时插件会在这里返回错误,**不会**装上去——这正是要它的原因。
pub async fn download_and_install(
    app: &tauri::AppHandle,
    channel: UpdateChannel,
) -> Result<String, String> {
    let (found, _) = find(app, channel).await?;
    let Some((_, update)) = found else {
        return Ok(t("已是最新版本", "You're up to date").to_string());
    };

    let version = update.version.clone();
    let _ = app.emit(
        "update-progress",
        t("正在下载更新...", "Downloading update…"),
    );

    // 进度回调只用来喂界面。两处要当心:
    //
    // 1. 回调是**每收到一块数据**就调一次,几十兆的包能有上千块。每块都 emit
    //    一次到 webview 会把 IPC 刷爆、界面反而卡住。所以只在百分比真的变了
    //    (或没有总长时每攒够 1 MB)才发一次。
    // 2. 总长度可能是 None(服务端没给 Content-Length),那时不要拿它算百分比,
    //    算出来的是假的;老老实实报已下载的字节数。
    let app_for_progress = app.clone();
    let mut downloaded: u64 = 0;
    let mut last_tick: u64 = u64::MAX;
    update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let (tick, msg) = match total {
                    Some(total) if total > 0 => {
                        let pct = downloaded * 100 / total;
                        (pct, tr!("下载中 {}%", "Downloading {}%", pct))
                    }
                    _ => {
                        let mb = downloaded / (1024 * 1024);
                        (mb, tr!("下载中 {} MB", "Downloading {} MB", mb))
                    }
                };
                if tick != last_tick {
                    last_tick = tick;
                    let _ = app_for_progress.emit("update-progress", msg);
                }
            },
            || {},
        )
        .await
        .map_err(|e| tr!("更新失败: {}", "Update failed: {}", e))?;

    // 以前装完直接 exit(0),用户看到的是「应用自己关了」,还得自己再去打开。现在
    // 直接重启进新版本。
    //
    // 从非主线程调 `restart()` 时 Tauri 会先走一遍 `RunEvent::Exit`,而那里会停掉
    // 本地的 STT / LLM 服务;打上这个标记,退出处理就跳过停服务,新进程启动时按 pid
    // 记账把它们认领回来(`reclaim_orphans`),不用把几个 G 的模型重新加载一遍。
    // (Windows 上 NSIS 安装器会自己结束并重新拉起应用,走不到这里。)
    RESTARTING_FOR_UPDATE.store(true, std::sync::atomic::Ordering::SeqCst);
    eprintln!("[update] {} 已安装,重启应用", version);
    let _ = app.emit(
        "update-progress",
        t("安装完成，正在重启…", "Installed. Restarting…"),
    );
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    /// CI 给测试版排的号(`X.Y.Z-beta.N`)要靠 semver 的这几条顺序才成立。
    #[test]
    fn beta_versions_sort_between_stable_releases() {
        assert!(v("2.9.0-beta.1") > v("2.8.2"));
        assert!(v("2.9.0-beta.2") > v("2.9.0-beta.1"));
        // 数字段按数字比,不是按字符串:beta.10 在 beta.9 后面。
        assert!(v("2.9.0-beta.10") > v("2.9.0-beta.9"));
        assert!(v("2.9.0") > v("2.9.0-beta.10"));
    }

    #[test]
    fn the_stable_channel_on_a_stable_build_only_offers_newer_releases() {
        let ch = UpdateChannel::Stable;
        assert!(should_offer(ch, &v("2.8.2"), &v("2.9.0")));
        assert!(!should_offer(ch, &v("2.8.2"), &v("2.8.2")));
        assert!(!should_offer(ch, &v("2.8.2"), &v("2.8.1")));
    }

    /// 测试版用户切回正式通道:正式版更新的照常给,更旧的也给(降级),免得永远等不到。
    #[test]
    fn the_stable_channel_on_a_beta_build_offers_the_latest_release_even_if_older() {
        let ch = UpdateChannel::Stable;
        assert!(should_offer(ch, &v("2.9.0-beta.2"), &v("2.9.0")));
        assert!(should_offer(ch, &v("2.9.0-beta.2"), &v("2.8.2")));
        // 正式通道的清单里本不该出现测试版;万一出现,也只在更新时才给。
        assert!(!should_offer(ch, &v("2.9.0-beta.2"), &v("2.9.0-beta.1")));
        assert!(should_offer(ch, &v("2.9.0-beta.2"), &v("2.9.0-beta.3")));
    }

    #[test]
    fn the_beta_channel_never_offers_a_downgrade() {
        let ch = UpdateChannel::Beta;
        assert!(should_offer(ch, &v("2.8.2"), &v("2.9.0-beta.1")));
        assert!(should_offer(ch, &v("2.9.0-beta.1"), &v("2.9.0-beta.2")));
        assert!(should_offer(ch, &v("2.9.0-beta.3"), &v("2.9.0")));
        assert!(!should_offer(ch, &v("2.9.0-beta.2"), &v("2.8.2")));
        assert!(!should_offer(ch, &v("2.9.0-beta.2"), &v("2.9.0-beta.2")));
        assert!(!should_offer(ch, &v("2.9.0"), &v("2.9.0-beta.3")));
    }

    /// 测试通道取两份清单里高的那份:正式版追上来之后不会卡在旧测试版上。
    #[test]
    fn the_beta_channel_takes_whichever_manifest_is_newer() {
        let pick = |s: Option<&str>, b: Option<&str>| {
            pick_newer(s.map(|s| (v(s), "stable")), b.map(|b| (v(b), "beta")))
                .map(|(ver, from)| (ver.to_string(), from))
        };
        assert_eq!(
            pick(None, Some("2.9.0-beta.1")),
            Some(("2.9.0-beta.1".into(), "beta"))
        );
        assert_eq!(
            pick(Some("2.9.0"), Some("2.9.0-beta.3")),
            Some(("2.9.0".into(), "stable"))
        );
        assert_eq!(
            pick(Some("2.9.0"), Some("2.10.0-beta.1")),
            Some(("2.10.0-beta.1".into(), "beta"))
        );
        assert_eq!(pick(Some("2.9.0"), None), Some(("2.9.0".into(), "stable")));
        assert_eq!(pick(None, None), None);
    }

    #[test]
    fn describe_marks_downgrades_and_prereleases() {
        let back = describe(
            UpdateChannel::Stable,
            &v("2.9.0-beta.2"),
            Some((&v("2.8.2"), Some("notes"))),
            String::new(),
        );
        assert!(back.available && back.is_downgrade && !back.is_prerelease);
        assert_eq!(back.latest_version, "2.8.2");
        assert_eq!(back.current_version, "2.9.0-beta.2");
        assert_eq!(back.body, "notes");

        let beta = describe(
            UpdateChannel::Beta,
            &v("2.8.2"),
            Some((&v("2.9.0-beta.1"), None)),
            "n".into(),
        );
        assert!(beta.available && !beta.is_downgrade && beta.is_prerelease);
        assert!(beta.body.contains("2.9.0-beta.1"), "{}", beta.body);
        assert_eq!(beta.notice, "n");
        assert_eq!(beta.channel, UpdateChannel::Beta);

        let none = describe(UpdateChannel::Beta, &v("2.9.0-beta.1"), None, String::new());
        assert!(!none.available && !none.is_downgrade && none.is_prerelease);
        assert_eq!(none.latest_version, none.current_version);
    }

    /// 前端按这些字段名读;通道按 `"stable"` / `"beta"` 传。
    #[test]
    fn the_wire_format_is_what_the_frontend_reads() {
        let info = describe(UpdateChannel::Beta, &v("2.8.2"), None, String::new());
        let json = serde_json::to_value(&info).unwrap();
        for key in [
            "available",
            "current_version",
            "latest_version",
            "body",
            "download_size",
            "channel",
            "is_prerelease",
            "is_downgrade",
            "notice",
        ] {
            assert!(json.get(key).is_some(), "UpdateInfo 少了 {key}: {json}");
        }
        assert_eq!(json["channel"], "beta");

        let ch = serde_json::to_value(channel_info(&v("2.9.0-beta.1"), UpdateChannel::Stable))
            .unwrap();
        assert_eq!(
            ch,
            serde_json::json!({
                "channel": "stable",
                "current_version": "2.9.0-beta.1",
                "current_is_prerelease": true,
            })
        );
        let parsed: UpdateChannel = serde_json::from_str("\"beta\"").unwrap();
        assert_eq!(parsed, UpdateChannel::Beta);
        assert!(serde_json::from_str::<UpdateChannel>("\"nightly\"").is_err());
    }

    /// 正式通道的端点(配置里)必须是「最新正式 release」;测试通道是另一个固定 release。
    /// 两个指到同一处,切通道就等于没切。
    #[test]
    fn the_two_channels_read_different_manifests() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let endpoints = conf["plugins"]["updater"]["endpoints"].as_array().unwrap();
        assert_eq!(endpoints.len(), 1);
        let stable = endpoints[0].as_str().unwrap();
        assert!(
            stable.ends_with("/releases/latest/download/latest.json"),
            "{stable}"
        );
        assert!(BETA_ENDPOINT.starts_with("https://"));
        assert!(
            BETA_ENDPOINT.ends_with("/releases/download/updater-beta/latest.json"),
            "{BETA_ENDPOINT}"
        );
        // 同一个仓库。
        let repo = |u: &str| u.split("/releases/").next().unwrap().to_string();
        assert_eq!(repo(stable), repo(BETA_ENDPOINT));
        BETA_ENDPOINT.parse::<tauri::Url>().unwrap();
    }
}
