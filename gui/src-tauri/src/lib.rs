mod alt_popup;
mod alternatives;
#[cfg(target_os = "linux")]
mod atspi;
mod audio;
mod caret;
mod caret_edit;
mod clipboard_busy;
mod config;
mod context;
mod crash;
mod env_check;
mod heartbeat;
mod history;
mod hotkey;
mod i18n;
mod indicator;
mod input;
mod input_watch;
mod lan_share;
mod loading;
mod local_setup;
mod log;
mod mobile_pairing;
mod permissions;
mod server_manager;
mod service_update;
mod stt;
mod syslang;
mod tray;
mod update;
#[cfg(target_os = "linux")]
mod x11_window;

use std::sync::Mutex;
use tauri::{Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;

use i18n::t;

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        $crate::log::__log_inner("INFO", &msg);
    }};
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        $crate::log::__log_inner("ERROR", &msg);
    }};
}

/// 值得注意、但不是故障的事(比如回落到默认麦克风)。以前这类提示只能用
/// `log_error!`,日志页里一片红,真正的错误反而不显眼。
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        $crate::log::__log_inner("WARN", &msg);
    }};
}

pub struct AppState {
    pub stt: Mutex<stt::SttClient>,
    pub recorder: Mutex<audio::AudioRecorder>,
    pub config: Mutex<config::VoiceInputConfig>,
    pub indicator_status: std::sync::Arc<Mutex<String>>,
    /// 本地 STT / LLM 子进程的管理器。远程模式下它就是个空壳,不做任何事。
    pub servers: std::sync::Arc<Mutex<server_manager::ServerManager>>,
    /// 后台心跳最近一次看到的 STT 服务状态(见 `heartbeat`)。开始录音前看它。
    pub stt_health: Mutex<heartbeat::SttHealth>,
    /// 这次启动是不是全新安装(见 `VoiceInputConfig::is_fresh_install`)。只能在
    /// `setup` 里 `load` 之前问一次——`load` 会立刻写出一份默认配置,之后再问
    /// 永远是 false——所以记在这里给前端的首启向导用。
    pub fresh_install: bool,
}

#[tauri::command]
async fn set_server_host(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    host: String,
    port: Option<u16>,
    token: Option<String>,
) -> Result<(), String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.server.host = host;
    if let Some(port) = port {
        cfg.server.port = port;
    }
    if let Some(token) = token {
        cfg.server.token = Some(token.trim().to_string()).filter(|t| !t.is_empty());
    }
    stt::set_api_token(cfg.server.active_token());
    // 本地管理模式下这个输入框改的是「远程地址」,只存不用——客户端仍然连
    // 本地端口。切回远程模式时 `set_server_mode` 会重新指向它。
    if cfg.server.mode == config::ServerMode::Remote {
        // 地址一律由 `effective_stt_url()` 推导,不在这里再拼一遍:以前这里
        // 自己 `format!("http://{host}:{port}")`,用户填完整 URL 时会拼出
        // `http://1.2.3.4:6544:6544`。
        let url = cfg.server.effective_stt_url();
        let mut stt_client = state.stt.lock().map_err(|e| e.to_string())?;
        *stt_client = stt::SttClient::new(&url);
    }
    cfg.save(&app).ok();
    Ok(())
}

/// 按当前模式解析该连的 STT 地址,并把客户端指过去。返回连的是哪儿。
///
/// 前端需要这个命令是因为「连哪儿」不是前端能算的:本地管理模式下地址来自
/// `server.local.stt_port`,远程模式才是 `host` / `port`,而 `host` 还可能本身
/// 就是一条完整 URL。前端曾经拿远程那对字段自己拼,于是本地模式下服务在
/// 127.0.0.1 上跑着,客户端却一直去敲用户填的远程地址。
///
/// 只重指客户端,不碰配置,也不发请求——通不通由调用方紧接着拉一次模型列表
/// 来判断。
#[tauri::command]
async fn connect_effective_server(state: State<'_, AppState>) -> Result<String, String> {
    let url = {
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.server.effective_stt_url()
    };
    {
        let mut stt_client = state.stt.lock().map_err(|e| e.to_string())?;
        *stt_client = stt::SttClient::new(&url);
    }
    Ok(url)
}

/// 把主窗口显示出来并前置。
///
/// macOS 上本应用以 accessory(菜单栏应用)身份运行,这类应用**不会自动激活
/// 自己**:窗口即使是 visible 的也只是待在别人后面,而且没有 Dock 图标可点。
/// 所以除了 show/unminimize/set_focus,还要显式 activate 一次 NSApp。
///
/// AppKit 只能在主线程操作,因此整段都通过 run_on_main_thread 转发。
pub(crate) fn show_main_window(app: &tauri::AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }

        // accessory 应用必须自己抢一次激活,否则上面的 set_focus 只是把窗口
        // 排到本应用内部的最前,整个应用仍然不是前台,用户看不到它。
        #[cfg(target_os = "macos")]
        unsafe {
            use objc2::runtime::AnyObject;
            use objc2::{class, msg_send};

            let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if !ns_app.is_null() {
                let _: () = msg_send![ns_app, activateIgnoringOtherApps: true];
            }
        }
    });
}

/// 录音前的麦克风权限闸门。
///
/// - 已授权 / 非 macOS:放行。
/// - 从未询问:触发一次系统弹窗,本次录音失败并提示用户授权后重试
///   (弹窗期间 cpal 拿到的只有静音,直接录会得到一段空音频)。
/// - 已拒绝 / 受限:系统不会再弹窗,提示去「系统设置」手动打开。
fn check_microphone_permission() -> Result<(), String> {
    use permissions::PermissionStatus;
    match permissions::microphone_status() {
        PermissionStatus::Granted => Ok(()),
        PermissionStatus::NotDetermined => {
            permissions::request_microphone();
            Err(t(
                "正在申请麦克风权限,请在系统弹窗中点击「允许」,然后重新录音。",
                "Requesting microphone permission. Click \"Allow\" in the system prompt, then record again.",
            )
            .to_string())
        }
        PermissionStatus::Denied => Err(t(
            "未获得麦克风权限。请到「系统设置 → 隐私与安全性 → 麦克风」中勾选 Voice Input。",
            "No microphone permission. Turn on Voice Input in System Settings → Privacy & Security → Microphone.",
        )
        .to_string()),
        PermissionStatus::Restricted => Err(t(
            "麦克风权限被系统策略限制(如屏幕使用时间 / MDM),无法录音。",
            "Microphone access is restricted by system policy (e.g. Screen Time / MDM), so recording isn't possible.",
        )
        .to_string()),
    }
}

/// 录音相关、不打断流程但必须让用户知道的事(麦克风回落、录音中断开、
/// 录满 5 分钟自动停止):记进日志,再发给前端弹 toast。
///
/// 这些以前要么只 `eprintln`,要么干脆不说 —— 打包后的应用没有终端,
/// 等于没人看得见。
pub(crate) fn emit_app_warning(app: &tauri::AppHandle, msg: &str) {
    log_warn!("{}", msg);
    let _ = app.emit("app-warning", msg.to_string());
}

/// Start recording: acquire device, create stream, begin capture, show indicator.
/// Extracted so both Tauri commands and the hotkey thread can call the same logic.
pub fn start_recording_internal(app: &tauri::AppHandle, state: &AppState) -> Result<(), String> {
    // 录音是麦克风权限真正被需要的时刻,在这里拦截。缺权限时 cpal 照样能开流,
    // 但只会送来静音——与其转录一段空音频,不如直接报错说清楚原因。
    check_microphone_permission()?;

    // 服务连不上 / 模型还在加载 / 加载失败时不开始录音,直接说原因(R13)。
    // 以前快捷键路径不看这些,说完一整句才报连不上,这段话白说了。
    let url = state
        .stt
        .lock()
        .map(|c| c.stt_url.clone())
        .unwrap_or_default();
    if let Ok(health) = state.stt_health.lock() {
        heartbeat::recording_gate(&health, &url)?;
    }

    let (device, language, context_awareness, read_caret) = {
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        let read_caret = cfg.ui.context_read_caret.then(|| cfg.ui.context_excluded_apps.clone());
        (
            cfg.audio.device.clone(),
            cfg.audio.language.clone(),
            cfg.ui.context_awareness,
            read_caret,
        )
    };
    {
        let mut recorder = state.recorder.lock().map_err(|e| e.to_string())?;
        // 已经在录了就原地拒绝,一个字节的状态都别动。
        // 下面那两步都是破坏性的:`create_stream_channel` 会把正在跑的回调手里
        // 那个 sender 换掉(流式分片从此进不来),而 `start()` 认出重复启动返回
        // Err 之后,错误分支的 `reset()` 会连采样缓冲一起清空。
        // 真实场景:快捷键正按着录音,用户又去设置面板点了一下「录音」,
        // 松手时只剩一句 "No audio captured"。
        if recorder.is_recording() {
            return Err(t(
                "正在录音中,请先结束当前录音。",
                "Already recording. Finish the current recording first.",
            )
            .to_string());
        }
        recorder.create_stream_channel();
        let warn_app = app.clone();
        let on_warning: audio::WarningSink =
            std::sync::Arc::new(move |msg: String| emit_app_warning(&warn_app, &msg));
        match recorder.start(device, on_warning) {
            Ok(note) => {
                // 说下一句了:上一句的候选条收起来。
                alt_popup::close(app);
                if let Some(note) = note {
                    emit_app_warning(app, &note);
                }
                // 按下就连、边录边传(见 `stt::LiveSession`)。连接在后台建,不挡录音;
                // 连不上或服务端太老时,松手后照以前的办法一次性上传。
                if let Some(chunk_rx) = recorder.take_chunk_receiver() {
                    let context_rx = context_awareness.then(|| capture_context(app, read_caret));
                    let (session, task) =
                        stt::LiveSession::start(&url, chunk_rx, &language, context_rx);
                    tauri::async_runtime::spawn(task);
                    // 换下来的旧会话(理论上不该有)随之丢掉,等于告诉服务端作废。
                    if let Ok(mut live) = LIVE_SESSION.lock() {
                        *live = Some(session);
                    }
                }
                let _ = indicator::show(app);
                alt_popup::prepare(app);
                Ok(())
            }
            Err(e) => {
                recorder.reset();
                Err(e)
            }
        }
    }
}

/// 取这次录音的上下文(前台应用、窗口标题、光标前后的文字或最近输进这个窗口的几句,见
/// context.rs / caret.rs),取到了从返回的 receiver 出来。不挡录音:会话连上服务端之后,
/// 上下文什么时候到就什么时候发。
///
/// `read_caret`:要读光标前后的文字时是「不读的应用」名单,不读时 None。前台窗口在主线程上
/// 问(macOS 走 AppKit);读文字在另一个线程上,限时 150 ms(UI Automation 碰上卡死的应用会挂住)。
fn capture_context(
    app: &tauri::AppHandle,
    read_caret: Option<Vec<String>>,
) -> tokio::sync::oneshot::Receiver<Option<String>> {
    context::begin_capture();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let window = on_main_thread(&app, || Ok(context::foreground()))
            .await
            .ok()
            .flatten();
        let Some(window) = window else {
            let _ = tx.send(None);
            return;
        };
        let caret = match read_caret {
            Some(excluded) if caret::SUPPORTED && !context::is_excluded(&window.app, &excluded) => {
                let started = std::time::Instant::now();
                let caret = tauri::async_runtime::spawn_blocking(move || caret::read(excluded))
                    .await
                    .ok()
                    .flatten();
                // 只记长度和耗时,不记内容。
                match &caret {
                    Some(c) => log_info!(
                        "[context] 读到光标前后的文字:前 {} 字、后 {} 字{},页面上 {} 字,{} ms",
                        c.before.chars().count(),
                        c.after.chars().count(),
                        if c.exact { "" } else { "(只有整个框的值)" },
                        c.nearby.chars().count(),
                        started.elapsed().as_millis()
                    ),
                    None => log_info!(
                        "[context] 没读到光标前后的文字({}),{} ms",
                        window.app,
                        started.elapsed().as_millis()
                    ),
                }
                caret
            }
            _ => None,
        };
        let _ = tx.send(context::capture(window, caret).map(|c| c.to_message()));
    });
    rx
}

/// `recording-cancelled` 事件的载荷:录音太短(点了一下),没拿去识别。
/// 按 Esc 放弃时载荷是 null。App.vue / Onboarding.vue 按这个串认。
pub(crate) const RECORDING_TOO_SHORT: &str = "too_short";

/// 正在进行的边录边传会话(见 `stt::LiveSession`)。按下时建,松手时交给转写。
/// 丢掉它(Esc 放弃、下一次按下时替换)就是告诉服务端这段不要了。
static LIVE_SESSION: Mutex<Option<stt::LiveSession>> = Mutex::new(None);

/// 放弃这段录音时调用:服务端录音期间已经转好 / 正在转的段一律作废,连接关掉。
pub(crate) fn cancel_live_transcription() {
    if let Ok(mut live) = LIVE_SESSION.lock() {
        live.take();
    }
}

/// Stop recording: capture samples, hide indicator, spawn transcription.
/// Extracted so both Tauri commands and the hotkey thread use the same code path.
///
/// 录到的太短(点了一下)时不识别:立刻收起胶囊,发 `recording-cancelled`("too_short")。
/// 这时调用方往往已经发过 `hotkey-release`,前端两个事件都要收得住。
pub fn stop_recording_internal(app: &tauri::AppHandle, state: &AppState) -> Result<String, String> {
    let (chunk_rx, fallback_samples, src_rate, elapsed) = {
        let mut recorder = state.recorder.lock().map_err(|e| e.to_string())?;
        let chunk_rx = recorder.take_chunk_receiver();
        // `stop()` 会清掉起点,得先问。
        let elapsed = recorder.elapsed();
        let (samples, rate) = recorder.stop()?;
        (chunk_rx, samples, rate, elapsed)
    };

    // 点一下就松手、或者麦克风几乎没送来声音:不发给服务端(见 `audio::judge_recording`)。
    let verdict = audio::judge_recording(fallback_samples.len(), src_rate, elapsed);
    if verdict != audio::RecordingVerdict::Transcribe {
        // 边录边传的连接按下时就建了:丢掉会话,后台任务会告诉服务端 `cancel` 并关连接。
        cancel_live_transcription();
        drop(chunk_rx);
        if verdict == audio::RecordingVerdict::Tap {
            log_info!(
                "[stop] 录到 {} 个采样({} ms),当成点了一下:不识别,收起胶囊",
                fallback_samples.len(),
                elapsed.as_millis()
            );
            // 不留「识别中」「没听到声音」:立刻关。前端收到后收起录音 / 识别中的状态。
            let _ = indicator::hide(app);
            let _ = app.emit("recording-cancelled", RECORDING_TOO_SHORT);
        } else {
            log_warn!(
                "[stop] 录了 {} ms 只收到 {} 个采样,麦克风可能没送来声音;不发给服务端",
                elapsed.as_millis(),
                fallback_samples.len()
            );
            // 和服务端回「没听到声音」时一样:胶囊上停一会儿灰点,主窗口弹提示。
            indicator::show_failure(app, stt::NO_SPEECH);
            let _ = app.emit("transcribe-error", stt::NO_SPEECH.to_string());
            let app_handle = app.clone();
            tauri::async_runtime::spawn(async move {
                indicator::hide_later(&app_handle, indicator::FAILURE_LINGER).await;
            });
        }
        return Ok(String::new());
    }

    // 必须在 `recorder.stop()` 之后取:stop 放掉了采集端的 sender,会话才知道音频到头了。
    let live = LIVE_SESSION.lock().ok().and_then(|mut l| l.take());
    let live_mode = live.is_some();
    let stream = match (live, chunk_rx) {
        (Some(session), _) => Some(AudioStream::Live(session)),
        (None, Some(rx)) => Some(AudioStream::Chunks(rx)),
        (None, None) => None,
    };

    let has_window = app.get_webview_window(indicator::INDICATOR_LABEL).is_some();
    eprintln!("[stop] indicator window exists: {}", has_window);

    {
        let mut status = state.indicator_status.lock().map_err(|e| e.to_string())?;
        *status = t("识别中...", "Transcribing…").to_string();
    }

    log_info!(
        "[stop] live={}, stream={}, fallback_samples={}, src_rate={}, elapsed_ms={}",
        live_mode,
        stream.is_some(),
        fallback_samples.len(),
        src_rate,
        elapsed.as_millis()
    );

    let (host, language) = {
        let stt_client = state.stt.lock().map_err(|e| e.to_string())?;
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        (stt_client.stt_url.clone(), cfg.audio.language.clone())
    };

    let indicator_status = state.indicator_status.clone();
    let app_handle = app.clone();

    // Use tauri::async_runtime::spawn to run transcription from any thread.
    // This uses Tauri's internal global tokio runtime handle, so it works
    // even when called from the hotkey listener (a std::thread, not tokio).
    tauri::async_runtime::spawn(async move {
        eprintln!("[transcribe] Background task started, host={}", host);
        let transcribe_start = std::time::Instant::now();
        let result = run_transcription(
            &app_handle,
            &indicator_status,
            &host,
            &language,
            stream,
            fallback_samples,
            src_rate,
        )
        .await;
        let elapsed_ms = transcribe_start.elapsed().as_millis() as u64;

        match result {
            Ok((text, alternatives)) => {
                eprintln!(
                    "[transcribe] Done: {} chars in {}ms",
                    text.len(),
                    elapsed_ms
                );
                // Show processing time on indicator for 500ms before hiding
                indicator::show_result(&app_handle, elapsed_ms);
                if let Ok(mut status) = indicator_status.lock() {
                    *status = String::new();
                }
                indicator::hide_later(&app_handle, std::time::Duration::from_millis(500)).await;
                tray::remember_result(&app_handle, &text);
                let _ = app_handle.emit("transcribe-done", text.clone());
                auto_output_after_transcribe(&app_handle, &text, alternatives).await;
            }
            Err(e) => {
                eprintln!("[transcribe] Error: {}", e);
                if let Ok(mut status) = indicator_status.lock() {
                    *status = String::new();
                }
                // 胶囊先停在失败状态(红点 + 一句原因;静音是灰点「没听到声音」)
                // 再关。以前这里立刻关掉,原因只进主窗口 —— 窗口藏着时用户什么
                // 都看不到。toast 立刻发,不必等胶囊。
                indicator::show_failure(&app_handle, &e);
                let _ = app_handle.emit("transcribe-error", e);
                indicator::hide_later(&app_handle, indicator::FAILURE_LINGER).await;
            }
        }
    });

    Ok(String::new())
}

#[tauri::command]
async fn start_recording(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    start_recording_internal(&app, &state)
}

#[tauri::command]
async fn stop_recording(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    stop_recording_internal(&app, &state)
}

/// 松手时手里的音频流。
enum AudioStream {
    /// 边录边传的会话(正常情况):音频大多已经在服务端,只差最后一小段。
    Live(stt::LiveSession),
    /// 没有会话时(按下时没拿到分块通道之类):还没消费的分块,松手后一次性上传。
    Chunks(tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>),
}

/// 返回最终的文字,和其中没把握的词(位置是对这段文字的)。
async fn run_transcription(
    app_handle: &tauri::AppHandle,
    indicator_status: &std::sync::Arc<Mutex<String>>,
    host: &str,
    language: &str,
    stream: Option<AudioStream>,
    fallback_samples: Vec<f32>,
    src_rate: u32,
) -> Result<(String, Vec<alternatives::Alternative>), String> {
    let client = stt::SttClient::new(host);
    eprintln!(
        "[transcribe] Starting transcription, host={}, lang={}",
        host, language
    );

    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<stt::StreamEvent>();

    let indicator_status_fwd = indicator_status.clone();
    let app_fwd = app_handle.clone();
    let event_forwarder = tokio::spawn(async move {
        let mut found = Vec::new();
        while let Some(event) = event_rx.recv().await {
            if let stt::StreamEvent::FinalResult { alternatives, .. } = &event {
                found = alternatives.clone();
            }
            match &event {
                stt::StreamEvent::LlmStart { .. } | stt::StreamEvent::LlmProgress { .. } => {
                    if let Ok(mut status) = indicator_status_fwd.lock() {
                        *status = t("LLM 处理中...", "Post-processing…").to_string();
                    }
                }
                // 后处理没做成、退回了原文:结果照常输出,但要让用户知道这次没经过
                // LLM。以前服务端静默吞掉,用户只会觉得「后处理怎么没效果」。
                stt::StreamEvent::FinalResult {
                    llm_error: Some(reason),
                    ..
                } => {
                    log_error!("[transcribe] LLM 后处理失败,已使用原文: {}", reason);
                    let _ = app_fwd.emit("transcribe-warning", reason.clone());
                }
                _ => {}
            }
            let _ = app_fwd.emit("transcribe-progress", &event);
        }
        found
    });

    let result = if let Some(AudioStream::Live(live)) = stream {
        eprintln!("[transcribe] Using live mode (streamed while recording)");
        live.finish(Some(event_tx)).await
    } else if let Some(AudioStream::Chunks(rx)) = stream {
        eprintln!("[transcribe] Using streaming mode");
        client
            .transcribe_stream(rx, language, None, Some(event_tx))
            .await
    } else {
        eprintln!(
            "[transcribe] Using fallback batch mode ({} samples)",
            fallback_samples.len()
        );
        // 以前判的是 `wav.is_empty()`,可 WAV 至少有 44 字节的头,永远不空,
        // 一个采样都没有也会被送去转写。
        if fallback_samples.is_empty() {
            return Err(stt::NO_SPEECH.to_string());
        }
        let wav = audio::encode_wav_resampled(&fallback_samples, src_rate);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let pcm = if wav.len() > 44 && &wav[..4] == b"RIFF" {
            wav[44..].to_vec()
        } else {
            wav
        };
        let _ = tx.send(pcm);
        drop(tx);
        client
            .transcribe_stream(rx, language, None, Some(event_tx))
            .await
    };

    let found = event_forwarder.await.unwrap_or_default();
    result.map(|text| (text, found))
}

// ── Audio device commands ──

#[tauri::command]
async fn get_audio_devices(
    state: State<'_, AppState>,
) -> Result<Vec<audio::AudioDeviceInfo>, String> {
    let recorder = state.recorder.lock().map_err(|e| e.to_string())?;
    Ok(recorder.list_devices())
}

#[tauri::command]
async fn get_audio_level(state: State<'_, AppState>) -> Result<f32, String> {
    let recorder = state.recorder.lock().map_err(|e| e.to_string())?;
    Ok(recorder.get_level())
}

#[tauri::command]
async fn get_indicator_status(state: State<'_, AppState>) -> Result<String, String> {
    let status = state.indicator_status.lock().map_err(|e| e.to_string())?;
    Ok(status.clone())
}

// ── Transcription ──

#[tauri::command]
async fn get_models(state: State<'_, AppState>) -> Result<Vec<stt::ModelInfo>, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    let client = stt::SttClient::new(&host);
    client.get_stt_models().await
}

#[tauri::command]
async fn switch_model(state: State<'_, AppState>, name: String) -> Result<String, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).switch_stt_model(&name).await
}

/// 某个 STT 模型的加载状态。切换是异步的(服务端立即返回、后台加载),
/// 前端轮询它,等真正加载完才说「已切换」,加载失败时把原因带回来。
#[tauri::command]
async fn get_model_status(
    state: State<'_, AppState>,
    name: String,
) -> Result<serde_json::Value, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).get_model_status(&name).await
}

#[tauri::command]
async fn get_llm_models(state: State<'_, AppState>) -> Result<Vec<stt::ModelInfo>, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).get_llm_models().await
}

#[tauri::command]
async fn switch_llm_model(state: State<'_, AppState>, name: String) -> Result<String, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).switch_llm_model(&name).await
}

// ── Config commands ──

/// 版本号与构建标识。
///
/// **版本号只有一个来源:`gui/src-tauri/Cargo.toml` 的 `package.version`。**
/// `tauri.conf.json` 里不再写 `version`(Tauri 缺省就回落到 Cargo.toml),
/// `gui/package.json` 的 `version` 字段也删掉了 —— 那两处从来没人读,却总
/// 和真版本号对不上,界面上一度显示的还是配置文件的 schema 版本「2.0」。
#[derive(Debug, Clone, serde::Serialize)]
pub struct BuildInfo {
    /// 应用版本,来自 `CARGO_PKG_VERSION`。
    pub version: String,
    /// 每次构建都不同的 UUID,见 `build.rs`。
    pub build_id: String,
    /// 构建时刻,`YYYY-MM-DD HH:MM UTC`。
    pub built_at: String,
}

impl BuildInfo {
    pub fn current() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            build_id: env!("VIF_BUILD_ID").to_string(),
            built_at: env!("VIF_BUILD_TIME").to_string(),
        }
    }
}

#[tauri::command]
async fn get_build_info() -> Result<BuildInfo, String> {
    Ok(BuildInfo::current())
}

/// 手机配对页要用的:本地模式的 STT 端口,以及是不是本地模式。
fn pairing_target(state: &State<'_, AppState>) -> Result<(bool, u16), String> {
    let c = state.config.lock().map_err(|e| e.to_string())?;
    Ok((
        c.server.mode == config::ServerMode::Local,
        c.server.local.stt_port,
    ))
}

/// 读出手机配对的当前状态(只读,不改 Tailscale 的任何配置)。
#[tauri::command]
async fn get_mobile_pairing(
    state: State<'_, AppState>,
) -> Result<mobile_pairing::PairingInfo, String> {
    let (local, port) = pairing_target(&state)?;
    Ok(mobile_pairing::gather(local, port).await)
}

/// 用户点了「开启手机访问」:执行 `tailscale serve`,把 STT 服务转成 tailnet 内的 HTTPS。
#[tauri::command]
async fn enable_mobile_pairing(
    state: State<'_, AppState>,
) -> Result<mobile_pairing::PairingInfo, String> {
    let (local, port) = pairing_target(&state)?;
    Ok(mobile_pairing::enable(local, port).await)
}

// ── 局域网共享(手机直连) ──

fn lan_info(local: &config::LocalServerConfig) -> lan_share::LanShareInfo {
    lan_share::info(local, lan_share::primary_lan_ip(), cfg!(windows))
}

/// 当前的局域网共享状态:开没开、手机里该填的地址和令牌。
#[tauri::command]
async fn get_lan_share(state: State<'_, AppState>) -> Result<lan_share::LanShareInfo, String> {
    let cfg = state.config.lock().map_err(|e| e.to_string())?;
    Ok(lan_info(&cfg.server.local))
}

/// 开 / 关局域网共享。打开时没有令牌就先生成一个(关掉时令牌留着,下次手机上不用重填)。
///
/// 只改配置和客户端带的令牌;**已经在跑的服务要重启才会按新设置监听**,前端在这之后会重启
/// 本应用拉起的 STT / LLM 服务。
#[tauri::command]
async fn set_lan_share(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<lan_share::LanShareInfo, String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    if enabled
        && cfg
            .server
            .local
            .lan_token
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
    {
        cfg.server.local.lan_token = Some(lan_share::generate_token()?);
    }
    cfg.server.local.lan_share = enabled;
    cfg.save(&app)?;
    stt::set_api_token(cfg.server.active_token());
    log_info!(
        "[lan] 局域网共享{}",
        if enabled { "已开启" } else { "已关闭" }
    );
    Ok(lan_info(&cfg.server.local))
}

/// 换一个新令牌(怀疑令牌泄露、或想让之前配过的手机失效时用)。手机里要重填。
#[tauri::command]
async fn regenerate_lan_token(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<lan_share::LanShareInfo, String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.server.local.lan_token = Some(lan_share::generate_token()?);
    cfg.save(&app)?;
    stt::set_api_token(cfg.server.active_token());
    log_info!("[lan] 已重新生成局域网令牌");
    Ok(lan_info(&cfg.server.local))
}

#[tauri::command]
async fn get_config(state: State<'_, AppState>) -> Result<config::VoiceInputConfig, String> {
    Ok(state.config.lock().map_err(|e| e.to_string())?.clone())
}

#[tauri::command]
async fn update_config(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    new_config: config::VoiceInputConfig,
) -> Result<(), String> {
    new_config.save(&app)?;
    // 关掉上下文感知:记着的那几句也一起忘掉,不等它们自己过期。
    if !new_config.ui.context_awareness {
        context::forget_outputs();
    } else if new_config.ui.context_read_caret {
        // 打开了读光标前后的文字(Linux 上要先起焦点跟踪)。
        caret::prepare();
    }
    *state.config.lock().map_err(|e| e.to_string())? = new_config;
    Ok(())
}

// ── LLM prompt commands ──

#[tauri::command]
async fn get_llm_prompt(state: State<'_, AppState>) -> Result<String, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).get_llm_prompt().await
}

#[tauri::command]
async fn save_llm_prompt(state: State<'_, AppState>, text: String) -> Result<(), String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).save_llm_prompt(&text).await
}

/// 选一个音频文件转写(F21)。返回 `None` 表示用户取消了选择。
///
/// 服务端一直有 `/transcribe`,界面上却没有入口;要转一段录音只能用仓库里另一个
/// Python 小工具。现在 WAV(任意采样率 / 声道)都能直接转,其它格式服务端会说清楚
/// 要先转成 WAV。
#[tauri::command]
async fn pick_and_transcribe_file(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<serde_json::Value>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(t("选择要转写的音频", "Choose audio to transcribe"))
        .add_filter(t("WAV 音频", "WAV audio"), &["wav", "wave"])
        .add_filter(t("所有文件", "All files"), &["*"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let Some(picked) = rx.await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| {
        tr!(
            "读不到选中的文件: {}",
            "Can't read the selected file: {}",
            e
        )
    })?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "audio.wav".into());
    let meta = std::fs::metadata(&path)
        .map_err(|e| tr!("读不到 {}: {}", "Can't read {}: {}", file_name, e))?;
    // 和服务端的上传上限一致(shared/constants.py 的 MAX_UPLOAD_SIZE),免得传半天才被拒。
    const MAX_UPLOAD: u64 = 100 * 1024 * 1024;
    if meta.len() > MAX_UPLOAD {
        return Err(tr!(
            "{} 超过 100 MB,请先切成小段再转写",
            "{} is over 100 MB. Split it into shorter pieces first.",
            file_name
        ));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| tr!("读不到 {}: {}", "Can't read {}: {}", file_name, e))?;
    let (host, language) = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        (c.stt_url.clone(), cfg.audio.language.clone())
    };
    let text = stt::SttClient::new(&host)
        .transcribe_file(bytes, &file_name, &language)
        .await?;
    Ok(Some(serde_json::json!({ "file": file_name, "text": text })))
}

#[tauri::command]
async fn get_vocabulary(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).get_vocabulary().await
}

#[tauri::command]
async fn save_vocabulary(
    state: State<'_, AppState>,
    entries: Vec<String>,
) -> Result<serde_json::Value, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).save_vocabulary(&entries).await
}

#[tauri::command]
async fn reset_llm_prompt(state: State<'_, AppState>) -> Result<String, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    stt::SttClient::new(&host).reset_llm_prompt().await
}

/// 读后处理开关。前端每次连上服务都会调一次(`loadModels`)。
///
/// 顺手把读到的权威值写进本地缓存:这是除了启动对账之外,最频繁的一个能让缓存
/// 跟上权威的时机。缓存越新,下次冷启动时「要不要拉 LLM 服务」这个决定就越准,
/// 需要对账去纠正的次数也就越少。
#[tauri::command]
async fn get_llm_enabled(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    let enabled = stt::SttClient::new(&host).get_llm_enabled().await?;
    cache_llm_enabled(&app, &state, enabled);
    Ok(enabled)
}

/// 后处理开关的完整状态:开没开、这台服务支不支持、不支持的原因(F17)。
///
/// 前端连上服务时调它,不支持的平台上把开关置灰并把原因写在旁边——以前在
/// Windows / Linux 上照样能拨,拨了之后要等满 30 秒才说「还在加载模型」。
#[tauri::command]
async fn get_llm_status(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<stt::LlmStatus, String> {
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    let status = stt::SttClient::new(&host).get_llm_status().await?;
    cache_llm_enabled(&app, &state, status.enabled);
    Ok(status)
}

/// 打开后处理时,等 LLM 服务加载完模型的上限。
///
/// 超时不代表「失败了」,只代表「还没好」——进程还在跑,模型还在读。取 30 秒是
/// 个取舍:用户说「开起来就几秒」,真等到几十秒说明这台机器或这个模型不对劲,
/// 与其把开关一直锁着不动,不如放开,让他看着「服务器」面板等它变成「运行中」
/// 再拨一次(那时 `start` 会直接采纳,一秒就成)。
const LLM_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 打开后处理时 LLM 超过 `LLM_READY_TIMEOUT` 还没加载完,后台最多再等多久。
/// 首次使用要下载好几 GB,慢网下十分钟不算离谱。
const LLM_LATE_READY_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// 「还在加载」这类返回的固定开头,前端据此显示成提示而不是错误。
/// 前端按两种语言的开头都认(App.vue 的 `toggleLlm`)。
pub(crate) fn llm_still_loading() -> &'static str {
    t(
        "LLM 服务还在加载模型",
        "LLM service is still loading the model",
    )
}

/// 后处理开关的操作代数,见 `set_llm_enabled`。
static LLM_TOGGLE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 打开后处理超时之后,在后台接着等 LLM 服务。
///
/// - 等到了:替用户把后处理开上,通知前端(`llm-enabled-late`)把开关拨上;
/// - 加载失败 / 等太久:把刚拉起的进程收回去(只收自己拉起的),通知前端原因;
/// - 用户中途又拨了开关:这一次作废,什么都不做。
async fn finish_llm_enable_late(
    app: tauri::AppHandle,
    servers: std::sync::Arc<Mutex<server_manager::ServerManager>>,
    cfg: config::ServerConfig,
    host: String,
    gen: u64,
) {
    let stale = || LLM_TOGGLE_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen;
    let started = std::time::Instant::now();
    let outcome = loop {
        if stale() {
            return;
        }
        match server_manager::wait_ready(
            &cfg,
            server_manager::ServerKind::Llm,
            std::time::Duration::from_secs(5),
        )
        .await
        {
            server_manager::Readiness::Ready => break Ok(()),
            server_manager::Readiness::Failed(reason) => {
                break Err(tr!(
                    "LLM 模型加载失败:{}",
                    "LLM model failed to load: {}",
                    reason
                ))
            }
            server_manager::Readiness::TimedOut if started.elapsed() >= LLM_LATE_READY_LIMIT => {
                break Err(tr!(
                    "LLM 服务加载超过 {} 分钟仍未就绪,已停止",
                    "LLM service still wasn't ready after {} minutes, so it was stopped",
                    LLM_LATE_READY_LIMIT.as_secs() / 60
                ))
            }
            server_manager::Readiness::TimedOut => {}
        }
    };
    if stale() {
        return;
    }
    let outcome = match outcome {
        Ok(()) => stt::SttClient::new(&host).set_llm_enabled(true).await,
        Err(e) => Err(e),
    };
    match outcome {
        Ok(()) => {
            let state = app.state::<AppState>();
            cache_llm_enabled(&app, &state, true);
            log_info!("[llm] LLM 服务加载完成,后处理已自动开启");
            let _ = app.emit(
                "llm-enabled-late",
                serde_json::json!({
                    "ok": true,
                    "message": t(
                        "LLM 服务加载好了,后处理已开启",
                        "LLM service is ready. LLM post-processing is on."
                    )
                }),
            );
        }
        Err(e) => {
            rollback_llm_start(&servers, &cfg).await;
            log_error!("[llm] {}", e);
            let _ = app.emit(
                "llm-enabled-late",
                serde_json::json!({ "ok": false, "message": e }),
            );
        }
    }
}

/// 自动启动后等 STT 就绪的上限,只用于开关对账。MLX 首次加载模型实测 10–30 秒,
/// 给得宽一点:等不到只是跳过对账,不影响任何别的事。
const STT_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// 把后处理开关的状态写进本地配置。
///
/// **权威在 STT 服务的 `/llm/enabled`**(它自己持久化在 `stt_state.json` 里)。
/// 这里存的只是一份缓存,用来回答一个 STT 还没起来时问不到的问题:**启动时要不要
/// 拉起 LLM 服务**。客户端配置里本来就有 `llm.enabled` 这个字段,只是从来没人读过
/// ——现在给了它唯一的、明确的职责,而不是让它继续当第二份说不清谁说了算的真相。
///
/// 缓存会不会和权威走散?会。所以 `auto_start` 在 STT 健康之后必定拿权威对一次账
/// (见 `reconcile_llm_after_start`),不一致时一律改缓存、跟着权威走。
fn cache_llm_enabled(app: &tauri::AppHandle, state: &AppState, enabled: bool) {
    let Ok(mut cfg) = state.config.lock() else {
        log_error!("[llm] 配置锁不可用,开关状态没能写进配置");
        return;
    };
    // 远程模式下这个值说的是**别人那台服务器**的开关,拿它去决定本机启动时拉不拉
    // LLM 服务是张冠李戴。缓存只记本地那台服务说过的话,所以远程模式下一个字都
    // 不写——这也让「远程模式下这个开关的行为和改动前逐字相同」成立。
    if cfg.server.mode != config::ServerMode::Local {
        return;
    }
    if cfg.llm.enabled == enabled {
        return;
    }
    cfg.llm.enabled = enabled;
    if let Err(e) = cfg.save(app) {
        log_error!("[llm] 开关状态没能写进配置: {}", e);
    }
}

/// 开 / 关 LLM 后处理。本地管理模式下顺带管 LLM 服务的启停。
///
/// 两个方向的顺序是**反过来**的,这不是随手写的:
///
/// - 开:先把 LLM 服务拉起来**并等它真的能应答**,再去翻 STT 的标志位。反过来
///   就会留下一个「后处理已开、LLM 端口还是死的」的窗口——那几秒里转录会白等
///   一次反代超时。任何一步失败都直接返回错误,标志位保持原样:绝不能出现
///   界面上写着「已启用」而服务并没有起来的状态。
/// - 关:先关标志位,STT 立刻不会再往 LLM 端口发东西,然后才动进程。
///
/// 远程模式下没有本地进程可管,两个分支都退化成「只翻标志位」,和改动前逐字
/// 相同(见 `local_managed`)。
/// 开启后处理的中途失败时,把本次拉起的 LLM 服务收回去。
///
/// 只收 `ServerOwner::App` 那一档,和 `plan_llm_shutdown` 用的是同一条规则——
/// 端口上那个服务完全可能是 `start` 采纳来的、用户自己在终端里跑的进程。
async fn rollback_llm_start(
    servers: &std::sync::Arc<Mutex<server_manager::ServerManager>>,
    cfg: &config::ServerConfig,
) {
    let status = server_manager::status(servers, cfg, server_manager::ServerKind::Llm).await;
    if server_manager::plan_llm_shutdown(&status) != server_manager::LlmShutdownPlan::Stop {
        return;
    }
    match server_manager::stop(servers, cfg, server_manager::ServerKind::Llm) {
        Ok(msg) => log_info!("[llm] 后处理没能开起来,已把刚拉起的 LLM 服务收回去:{}", msg),
        Err(e) => log_error!("[llm] 后处理没能开起来,收回 LLM 服务也失败了:{}", e),
    }
}

#[tauri::command]
async fn set_llm_enabled(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let host = {
        let c = state.stt.lock().map_err(|e| e.to_string())?;
        c.stt_url.clone()
    };
    let local_managed = cfg.mode == config::ServerMode::Local;
    let servers = state.servers.clone();
    let mut notes: Vec<String> = Vec::new();
    // 每拨一次开关换一代,让还在后台等「晚到的就绪」的上一次操作知道自己作废了。
    let my_gen = LLM_TOGGLE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;

    if enabled {
        // 不支持的平台先拦下来,别去拉起一个注定加载失败的 LLM 进程(F17)。
        // 问不到(老服务端 / 暂时不通)就照旧往下走,由后面的步骤报错。
        if let Ok(st) = stt::SttClient::new(&host).get_llm_status().await {
            if !st.supported {
                return Err(st.reason.unwrap_or_else(|| {
                    t(
                        "这台机器不支持 LLM 后处理",
                        "LLM post-processing isn't supported on this machine",
                    )
                    .to_string()
                }));
            }
        }
        if local_managed {
            let msg = server_manager::start(&servers, &cfg, server_manager::ServerKind::Llm)
                .await
                .map_err(|e| {
                    tr!(
                        "LLM 服务启动失败,后处理未开启:{}",
                        "LLM service failed to start, so LLM post-processing is off: {}",
                        e
                    )
                })?;
            log_info!("[llm] {}", msg);
            match server_manager::wait_ready(
                &cfg,
                server_manager::ServerKind::Llm,
                LLM_READY_TIMEOUT,
            )
            .await
            {
                server_manager::Readiness::Ready => {}
                // 模型加载失败(没装推理库、下载断了、内存不够)不会自己
                // 好起来。以前这里分不出失败和加载中,要白等满 30 秒才说「还在加载」,
                // 并且留下一个永远加载不完的进程。现在立刻把原因说出来,并把刚拉起的
                // 进程收回去(照样只收自己拉起的)。
                server_manager::Readiness::Failed(reason) => {
                    rollback_llm_start(&servers, &cfg).await;
                    return Err(tr!(
                        "LLM 模型加载失败,后处理未开启:{}",
                        "LLM model failed to load, so LLM post-processing is off: {}",
                        reason
                    ));
                }
                server_manager::Readiness::TimedOut => {
                    // 以前到这里就撂下不管:开关拨回「关」,进程接着加载,加载完了也没人
                    // 去开后处理、也没人停它,几个 G 的模型白占到应用退出。现在后台接着等,
                    // 好了就替用户把后处理开上,失败或等太久就把进程收回去。
                    tauri::async_runtime::spawn(finish_llm_enable_late(
                        app.clone(),
                        servers.clone(),
                        cfg.clone(),
                        host.clone(),
                        my_gen,
                    ));
                    return Err(tr!(
                        "{}(已等 {} 秒),加载好后会自动开启后处理。",
                        "{} (waited {}s). LLM post-processing will turn on by itself once it's ready.",
                        llm_still_loading(),
                        LLM_READY_TIMEOUT.as_secs()
                    ));
                }
            }
            notes.push(t("LLM 服务已就绪", "LLM service is ready").into());
        }
        if let Err(e) = stt::SttClient::new(&host).set_llm_enabled(true).await {
            // 服务已经起来了、模型也加载完了,偏偏最后这一步没成。直接返回错误
            // 会留下一个谁也不会去停的进程:前端会把开关拨回「关」,而「关」那条
            // 分支只在用户主动拨动时才跑——开关看着已经是关的,用户没有理由再碰它,
            // 于是几个 G 的模型就这么占到应用退出为止。
            //
            // 收的时候照样只收自己拉起的:`start` 有可能是采纳了用户在终端里
            // 跑着的那个服务,那不是我们能动的东西。
            if local_managed {
                rollback_llm_start(&servers, &cfg).await;
            }
            return Err(e);
        }
        notes.push(t("LLM 后处理已启用", "LLM post-processing is on").into());
    } else {
        stt::SttClient::new(&host).set_llm_enabled(false).await?;
        notes.push(t("LLM 后处理已禁用", "LLM post-processing is off").into());
        if local_managed {
            let status =
                server_manager::status(&servers, &cfg, server_manager::ServerKind::Llm).await;
            match server_manager::plan_llm_shutdown(&status) {
                server_manager::LlmShutdownPlan::Stop => {
                    match server_manager::stop(&servers, &cfg, server_manager::ServerKind::Llm) {
                        Ok(msg) => {
                            log_info!("[llm] {}", msg);
                            notes.push(msg);
                        }
                        // 停不掉不该把「后处理已关」这件已经做成的事翻回去:标志位
                        // 关了,后处理就是关的,只是内存还占着。如实说出来即可。
                        Err(e) => notes.push(tr!(
                            "LLM 服务没能停掉:{}",
                            "Couldn't stop the LLM service: {}",
                            e
                        )),
                    }
                }
                plan => {
                    if let Some(reason) = plan.keep_reason() {
                        log_info!("[llm] {}", reason);
                        notes.push(reason.into());
                    }
                }
            }
        }
    }

    cache_llm_enabled(&app, &state, enabled);
    Ok(notes.join(t("；", "; ")))
}

/// STT 起来之后,拿服务端的权威标志和启动时用的本地缓存对一次账。
///
/// 启动那一刻 STT 还没起来,`/llm/enabled` 根本问不到,只能先信缓存;缓存要是
/// 过期了(上次是在远程模式下拨的开关、有人直接改了服务端的状态文件、上次退出
/// 时写配置失败……),唯一能发现的时机就是这里。权威说开着就把 LLM 补起来,
/// 权威说关着就把刚拉起的收回去——收的时候照样只收自己拉起的,规则不放松。
async fn reconcile_llm_after_start(
    app: &tauri::AppHandle,
    servers: std::sync::Arc<Mutex<server_manager::ServerManager>>,
    cfg: config::ServerConfig,
    started_llm: bool,
) {
    // 对账只要 STT 的 HTTP 接口能答话:`/llm/enabled` 不依赖 STT 模型。所以模型
    // 加载失败也照样对账,只有等到超时(服务压根没起来)才跳过。
    match server_manager::wait_ready(&cfg, server_manager::ServerKind::Stt, STT_READY_TIMEOUT).await
    {
        server_manager::Readiness::Ready | server_manager::Readiness::Failed(_) => {}
        server_manager::Readiness::TimedOut => {
            log_error!(
                "[llm] STT 服务没能在 {} 秒内就绪,后处理开关的对账跳过",
                STT_READY_TIMEOUT.as_secs()
            );
            return;
        }
    }
    let truth = match stt::SttClient::new(&cfg.effective_stt_url())
        .get_llm_enabled()
        .await
    {
        Ok(v) => v,
        Err(e) => {
            log_error!("[llm] 读不到 STT 的后处理开关,对账跳过: {}", e);
            return;
        }
    };

    match server_manager::plan_llm_reconcile(started_llm, truth) {
        server_manager::LlmReconcile::InSync => {}
        server_manager::LlmReconcile::StartLlm => {
            log_info!("[llm] 服务端的后处理开关是开的,补起 LLM 服务");
            match server_manager::start(&servers, &cfg, server_manager::ServerKind::Llm).await {
                Ok(msg) => log_info!("[server] {}", msg),
                Err(e) => log_error!("[server] 补起 LLM 服务失败: {}", e),
            }
        }
        server_manager::LlmReconcile::StopLlm => {
            log_info!("[llm] 服务端的后处理开关是关的,把刚拉起的 LLM 服务收回去");
            let status =
                server_manager::status(&servers, &cfg, server_manager::ServerKind::Llm).await;
            if server_manager::plan_llm_shutdown(&status) == server_manager::LlmShutdownPlan::Stop {
                match server_manager::stop(&servers, &cfg, server_manager::ServerKind::Llm) {
                    Ok(msg) => log_info!("[server] {}", msg),
                    Err(e) => log_error!("[server] 收回 LLM 服务失败: {}", e),
                }
            }
        }
    }

    // 缓存一律跟着权威走,下次启动就不会再错一遍。
    let state = app.state::<AppState>();
    cache_llm_enabled(app, &state, truth);
}

#[tauri::command]
async fn register_hotkey(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    shortcut: String,
) -> Result<(), String> {
    // 分不分左右由配置说了算。这个开关以前只存不读 —— 前端有、配置文件里有、
    // 迁移代码里也有,就是没有任何地方拿它做过判断。
    let distinguish = state
        .config
        .lock()
        .map(|c| c.hotkey.distinguish_left_right)
        .unwrap_or(true);
    // 失败原因原样交给前端显示。以前只回一句英文「Invalid hotkey format」,
    // 前端再把它吞成「更新失败」——用户不知道是 Cmd 不支持还是自己录错了。
    let keys = hotkey::parse_hotkey_checked(&shortcut, distinguish)?;
    hotkey::start_listener(app.clone(), keys);
    eprintln!("[hotkey] Re-registered: {}", shortcut);
    wait_listener_started().await
}

/// 等新监听器报告起没起来(见 `hotkey::start_status`)。
///
/// 以前注册只管 spawn:macOS 上缺「输入监控」时 CGEventTap 建不起来,快捷键是哑的,
/// 可 `register_hotkey` 照样说成功。一秒内没报上来就当作成功(不拿「不知道」去吓用户)。
async fn wait_listener_started() -> Result<(), String> {
    let started = std::time::Instant::now();
    loop {
        match hotkey::start_status() {
            Some(Err(e)) => return Err(e),
            // Linux 的 rdev 只能先乐观报成功,真失败会在几毫秒内改口,多看一小会儿。
            Some(Ok(())) if !cfg!(target_os = "linux") || started.elapsed().as_millis() >= 300 => {
                return Ok(())
            }
            _ if started.elapsed().as_secs() >= 1 => return Ok(()),
            _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

/// 启动时建的那个快捷键监听器起没起来。前端启动后问一次,起不来就在主界面上说,
/// 而不是让用户按了快捷键没反应才去日志里找原因。
#[tauri::command]
async fn get_hotkey_status() -> Result<(), String> {
    wait_listener_started().await
}

/// 只校验、不注册。录制一结束前端就拿它问一次,用的是和注册同一个解析器:
/// 录得下来却注册不了的组合当场就能说出原因,而不是等用户点了「应用」才失败。
#[tauri::command]
fn validate_hotkey(shortcut: String) -> Result<(), String> {
    // 分不分左右不影响合法性,随便给一个即可。
    hotkey::parse_hotkey_checked(&shortcut, true).map(|_| ())
}

/// 切换「按住说话 / 按一下开始、再按一下结束」,立即生效并存进配置。
#[tauri::command]
async fn set_hotkey_toggle(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    toggle: bool,
) -> Result<(), String> {
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.hotkey.toggle = toggle;
    cfg.save(&app)?;
    hotkey::set_toggle_mode(toggle);
    Ok(())
}

/// 设置页开始 / 结束录制新快捷键时调用,录制期间旧快捷键不触发录音。
#[tauri::command]
async fn set_hotkey_suspended(suspended: bool) -> Result<(), String> {
    hotkey::set_suspended(suspended);
    Ok(())
}

#[tauri::command]
async fn get_autostart(app: tauri::AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    if enabled {
        app.autolaunch().enable().map_err(|e| e.to_string())
    } else {
        app.autolaunch().disable().map_err(|e| e.to_string())
    }
}

// ── Diarize commands ──

/// 把文字输入到「用户正在用的那个窗口」。
///
/// 主窗口上的「⌨️ 输入」按钮以前直接调 `type_text`:可用户点按钮的那一下,
/// 焦点就在本应用自己的窗口上,字全敲给了自己(一个没有输入框的界面),
/// 目标应用里什么都没出现。`hand_back_focus` 为 true 时先把主窗口藏起来、
/// 把前台还给上一个应用,等焦点落稳再输入。
#[tauri::command]
async fn auto_input(
    app: tauri::AppHandle,
    text: String,
    hand_back_focus: Option<bool>,
) -> Result<(), String> {
    if hand_back_focus.unwrap_or(false) {
        if let Some(window) = app.get_webview_window("main") {
            // 托盘没建成时藏起来就再也找不回来了(R20),最小化同样能把焦点让出去。
            if tray::available() {
                let _ = window.hide();
            } else {
                let _ = window.minimize();
            }
        }
        // macOS:只藏窗口不够,本应用仍是前台应用;`hide:` 会让系统把前台
        // 交还给上一个应用。AppKit 只能在主线程调用。
        #[cfg(target_os = "macos")]
        {
            let _ = app.run_on_main_thread(|| unsafe {
                use objc2::runtime::AnyObject;
                use objc2::{class, msg_send};
                let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                if !ns_app.is_null() {
                    let nil: *mut AnyObject = std::ptr::null_mut();
                    let _: () = msg_send![ns_app, hide: nil];
                }
            });
        }
        // 前台切换是异步的,马上敲字会落进半路上的窗口。
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        let result = deliver_text(&app, &text, None, || {}).await;
        // `hide:` 之后整个应用处于「隐藏」状态,之后悬浮胶囊 orderFront 也出不来。
        // 输完就解除隐藏,但不抢前台(主窗口本身已经藏起来了)。
        #[cfg(target_os = "macos")]
        {
            let _ = app.run_on_main_thread(|| unsafe {
                use objc2::runtime::AnyObject;
                use objc2::{class, msg_send};
                let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                if !ns_app.is_null() {
                    let _: () = msg_send![ns_app, unhideWithoutActivation];
                }
            });
        }
        return result;
    }
    deliver_text(&app, &text, None, || {}).await
}

/// 转写完成后按设置把结果自动送进用户正在用的窗口,做完发 `auto-input` 给前端弹提示。
///
/// 以前这一步在主窗口的 webview 里(App.vue 收 `transcribe-done` → `document.hasFocus()`
/// → `invoke("auto_input")`),于是「结果进不进得去」取决于主窗口 webview 的状态。
/// 开机自启 + 「启动时最小化」时主窗口建出来就藏起来、从没显示过。按日志和代码推断:
/// wry 建 WebView2 时 `MoveFocus` 把焦点给了它,窗口随即被藏起(开机时本应用拿不到前台,
/// 窗口也从没真正激活过),没有任何东西把焦点收回去,webview 里的 `hasFocus()` 一直是
/// true —— 每一句都被当成「主窗口在前台」跳过,只弹了一条看不见的提示。用户把主界面
/// 点开一次再关掉,焦点正常交接过一次,之后就好了。前端监听本身是在跑的:那几句都进了
/// 识别历史(历史是同一个监听里记的)。
///
/// 现在识别历史照样由前端记,输出这一步不再经过 webview;「本应用在不在前台」问的是
/// 窗口系统。
///
/// `alternatives`:这句里没把握的词。打进去之后在旁边弹候选条(见 alt_popup.rs)。
async fn auto_output_after_transcribe(
    app: &tauri::AppHandle,
    text: &str,
    alternatives: Vec<alternatives::Alternative>,
) {
    if text.is_empty() {
        return;
    }
    let Some((enabled, method, context_awareness, excluded, popup)) = app
        .state::<AppState>()
        .config
        .lock()
        .ok()
        .map(|c| {
            (
                c.ui.auto_input,
                c.ui.input_method,
                c.ui.context_awareness,
                // 「读光标前后的文字」开着时是「不读文字的应用」名单,关着是 None。
                c.ui.context_read_caret.then(|| c.ui.context_excluded_apps.clone()),
                c.ui.alternatives_popup,
            )
        })
    else {
        return;
    };
    // 只复制时用不着问前台是谁。
    let in_front = enabled && method != config::InputMethod::Copy && app_in_front(app);
    let decision = input::decide_auto_output(enabled, method, in_front);
    // 要输进哪个窗口(上下文感知开着、真要输进去时才问):前一句没有结尾标点时给这一句前面
    // 补上(「聊天」预设把整段最后的句号省掉,见 context::separator),输完再记下这句。
    // 只复制的不补也不记:不知道它会被贴到哪儿。
    let window = if context_awareness
        && method != config::InputMethod::Copy
        && decision == input::AutoOutput::Deliver
    {
        on_main_thread(app, || Ok(context::foreground()))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let sentence = text;
    let separator = match &window {
        Some(w) => {
            let (separator, basis) = if context::landed_since_capture(w) {
                let caret = match &excluded {
                    Some(excluded)
                        if caret::SUPPORTED && !context::is_excluded(&w.app, excluded) =>
                    {
                        read_box(excluded).await
                    }
                    _ => None,
                };
                context::separator_after_reread(w, caret.as_ref(), sentence)
            } else {
                context::separator_for(w, sentence)
            };
            log_info!("[output] 和前一句之间补「{}」(依据:{})", separator, basis);
            separator
        }
        None => "",
    };
    let text = format!("{separator}{sentence}");
    let text = text.as_str();
    // 候选条要核对输入框里还是不是这句,所以「读光标前后的文字」关着时不弹。字一进去就弹,
    // 不等下面剪贴板还原。
    let offer = window
        .as_ref()
        .filter(|w| {
            popup
                && !alternatives.is_empty()
                && excluded
                    .as_ref()
                    .is_some_and(|excluded| !context::is_excluded(&w.app, excluded))
        })
        .map(|w| {
            let before = alt_popup::CaretBefore::look();
            (app.clone(), w.clone(), sentence.to_string(), alternatives, before)
        });
    let on_pasted = || {
        if let Some((app, window, sentence, alternatives, before)) = offer.clone() {
            tauri::async_runtime::spawn(async move {
                alt_popup::offer(&app, &window, separator, &sentence, alternatives, before).await;
            });
        }
    };
    let delivering = Delivering::start();
    let report = match decision {
        input::AutoOutput::Off => return,
        input::AutoOutput::SkipAppInFront => {
            log_info!("[output] 本应用的窗口在前台,这一句没有自动输入");
            input::AutoInputReport::AppInFront
        }
        input::AutoOutput::Deliver => match deliver_text(app, text, window.as_ref(), on_pasted).await {
            Ok(()) => {
                log_info!(
                    "[output] 自动输入完成({:?},{} 字)",
                    method,
                    text.chars().count()
                );
                if method == config::InputMethod::Copy {
                    input::AutoInputReport::Copied
                } else {
                    // 记下这句输进了哪个窗口:下一句往同一个窗口说时当前文(见 context.rs)。
                    if let Some(window) = &window {
                        context::remember_output(window, text);
                    }
                    input::AutoInputReport::Inserted
                }
            }
            Err(e) => {
                log_error!("[output] 自动输入失败: {}", e);
                alt_popup::close(app);
                input::AutoInputReport::Failed { message: e }
            }
        },
    };
    drop(delivering);
    let _ = app.emit("auto-input", report);
}

/// 本应用的窗口是不是在前台 —— 这时自动输入只会敲给自己。问窗口系统,不问 webview。
fn app_in_front(app: &tauri::AppHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        input::foreground_is_this_process()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let Some(window) = app.get_webview_window("main") else {
            return false;
        };
        input::window_in_front(
            window.is_visible().unwrap_or(false),
            window.is_minimized().unwrap_or(false),
            window.is_focused().unwrap_or(false),
        )
    }
}

/// 在主线程上跑一段键盘模拟,等它跑完再拿结果。
///
/// enigo 在 macOS 上模拟 `Key::Unicode('v')` 这类按键时,要按**当前键盘布局**查键码,
/// 走的是 `TSMGetInputSourceProperty` —— 这个系统调用只许在主线程上调。以前是在
/// tokio 工作线程上直接调的,macOS 当场断言失败(SIGTRAP),整个应用被带走:v2.3.1 上
/// 两份崩溃报告,栈都是 `deliver_text → press_paste → enigo … → TSMGetInputSourceProperty
/// → dispatch_assert_queue_fail`。平时不崩是因为 enigo 缓存了布局,切过输入法之后才会
/// 重新查,所以是「偶尔」在识别完、贴字那一下崩。
///
/// 其它平台上主线程同样安全,不单独区分。
async fn on_main_thread<T: Send + 'static>(
    app: &tauri::AppHandle,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(|e| {
        tr!(
            "切到主线程失败: {}",
            "Couldn't switch to the main thread: {}",
            e
        )
    })?;
    rx.await
        .map_err(|_| t("键盘模拟没有执行完", "Keyboard simulation didn't finish").to_string())?
}

/// 按配置的方式把文字送进当前焦点窗口。
///
/// 粘贴方式是默认的:逐字模拟键盘时,文本里的换行会变成回车键 —— 在聊天软件里
/// 等于把没说完的话提前发出去;长文本逐字敲也慢,还会被激活的输入法截走。
///
/// `window`:输进的是哪个窗口,给下一句补标点用(见 `context::separator_for`);不知道、用不着
/// (上下文感知关着、从历史里重新输入)时 None。
///
/// `on_pasted`:按键送出去之后马上叫一声,不等剪贴板还原;自动再贴一次时会再叫。只在知道 `window`
/// 时叫。
async fn deliver_text(
    app: &tauri::AppHandle,
    text: &str,
    window: Option<&context::Foreground>,
    on_pasted: impl Fn() + Send + Sync,
) -> Result<(), String> {
    use std::time::Duration;
    use tauri_plugin_clipboard_manager::ClipboardExt;
    /// 模拟的按键多久之后算落定:这之后按下的才是用户按的。
    const KEYS_SETTLE: Duration = Duration::from_millis(30);
    /// 粘贴前看一眼输入框最多等多久。看不到就不核对,不能为它拖慢每一句。
    const LOOK_BEFORE: Duration = Duration::from_millis(100);

    if text.is_empty() {
        return Ok(());
    }
    context::begin_output();
    // `excluded`:「读光标前后的文字」开着时是「不读文字的应用」名单,关着是 None。
    let (method, excluded) = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| {
            let excluded = c.ui.context_read_caret.then(|| c.ui.context_excluded_apps.clone());
            (c.ui.input_method, excluded)
        })
        .unwrap_or_default();
    if method == config::InputMethod::Type {
        let typed = text.to_string();
        let result = on_main_thread(app, move || input::type_text(&typed)).await;
        if let (Ok(()), Some(window)) = (&result, window) {
            tokio::time::sleep(KEYS_SETTLE).await;
            context::finish_output(window, text);
            on_pasted();
        }
        return result;
    }
    // 别的程序正开着剪贴板时读不了也写不了。等不到也往下走:写不进去下面会报错。
    wait_for_clipboard().await;
    if method == config::InputMethod::Copy {
        return app
            .clipboard()
            .write_text(text.to_string())
            .map_err(|e| tr!("写剪贴板失败: {}", "Couldn't write to the clipboard: {}", e));
    }

    let previous = app.clipboard().read_text().ok();
    app.clipboard().write_text(text.to_string()).map_err(|e| {
        notify(app, t("没输进去,剪贴板用不了", "Clipboard unavailable"));
        tr!("写剪贴板失败: {}", "Couldn't write to the clipboard: {}", e)
    })?;
    // 剪贴板变更在有的平台上是异步生效的,紧接着粘贴可能贴出旧内容。这段时间里顺便看一眼
    // 输入框,粘贴之后拿来核对字进去没有(先只有 Windows)。
    let look_at = window.zip(excluded).filter(|(w, excluded)| {
        cfg!(target_os = "windows") && !context::is_excluded(&w.app, excluded)
    });
    let (_, before) = tokio::join!(tokio::time::sleep(Duration::from_millis(60)), async {
        let (_, excluded) = look_at.as_ref()?;
        tokio::time::timeout(LOOK_BEFORE, read_box(excluded)).await.ok()?
    });

    // 等剪贴板空出来再按,还是可能撞上别的程序(见 clipboard_busy.rs),所以贴完核对一眼:确定一个
    // 字都没进去,就再贴一次。只再贴一次,而且只在读得准的框里贴:贴错了就是一句话两遍。
    let mut again = false;
    let pasted = loop {
        // 再贴一次之前要确认什么都没变过:还是那个窗口,用户没碰过键盘鼠标,剪贴板里还是这句。
        let retry = again.then(|| (app.clone(), window.cloned(), text.to_string()));
        let pressed = paste_when_free(app, move || {
            retry.as_ref().is_none_or(|(app, window, text)| {
                input_watch::untouched()
                    && context::foreground() == *window
                    && app.clipboard().read_text().ok().as_ref() == Some(text)
            })
        })
        .await;
        if let Ok(false) = pressed {
            return Err(not_pasted(app));
        }
        // 不等下面那几百毫秒:用户可能紧接着就按回车发出去了。
        tokio::time::sleep(KEYS_SETTLE).await;
        if let (Ok(_), Some(window)) = (&pressed, window) {
            context::finish_output(window, text);
            on_pasted();
        }
        // 等目标应用把剪贴板读走再还原。
        tokio::time::sleep(Duration::from_millis(500) - KEYS_SETTLE).await;
        if let (Ok(_), Some((window, excluded)), Some(before)) = (&pressed, &look_at, &before) {
            match after_paste(app, window, before, excluded).await {
                AfterPaste::Fine => {}
                AfterPaste::Nothing { safe_to_repeat: true } if !again => {
                    log_info!("[output] 再贴一次");
                    again = true;
                    continue;
                }
                // 剪贴板先不还原,这句留在里面给用户自己贴。
                AfterPaste::Nothing { .. } => return Err(not_pasted(app)),
            }
        }
        break pressed.map(|_| ());
    };
    // 还原前确认剪贴板里还是我们写的那段 —— 这几百毫秒里用户自己复制了别的东西,就别把它覆盖掉。
    if let Some(prev) = previous {
        if app.clipboard().read_text().ok().as_deref() == Some(text) {
            let _ = app.clipboard().write_text(prev);
        }
    }
    pasted
}

/// 正在往别的应用里送几句字:从开始贴,到剪贴板还原、这句记下来为止。
static DELIVERING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Delivering;

impl Delivering {
    fn start() -> Self {
        DELIVERING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for Delivering {
    fn drop(&mut self) {
        DELIVERING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 等正在送的那句送完。最多等两秒:剪贴板一直被占着时别卡住候选条。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
async fn wait_for_delivery() {
    let started = std::time::Instant::now();
    while DELIVERING.load(std::sync::atomic::Ordering::SeqCst) > 0
        && started.elapsed() < std::time::Duration::from_secs(2)
    {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// 等剪贴板空出来就按 Ctrl+V。没按时 false:等了 `clipboard_busy::WAIT_LIMIT` 还占着,或者
/// `still_wanted`(空出来之后、按之前在主线程上问)说不用按了。
///
/// 剪贴板被别的程序占着时按 Ctrl+V,目标应用什么都贴不出来,也不报错(见 clipboard_busy.rs)。
/// 「看」和「按」挨着做,中间不留空档。
async fn paste_when_free(
    app: &tauri::AppHandle,
    still_wanted: impl Fn() -> bool + Clone + Send + 'static,
) -> Result<bool, String> {
    enum Press {
        Done,
        NotWanted,
        Busy(String),
    }
    let started = std::time::Instant::now();
    let mut held_by: Option<String> = None;
    loop {
        let still_wanted = still_wanted.clone();
        // 必须在主线程上模拟按键,见 `on_main_thread`。
        let press = on_main_thread(app, move || {
            if let Some(holder) = clipboard_busy::holder() {
                return Ok(Press::Busy(holder));
            }
            if !still_wanted() {
                return Ok(Press::NotWanted);
            }
            context::begin_output();
            input::press_paste().map(|()| Press::Done)
        })
        .await?;
        let waited = started.elapsed();
        match press {
            Press::Busy(holder) => {
                // 说得出名字的优先:同一次占用里,有时问得出是谁,有时问不出。
                if held_by.as_ref().is_none_or(String::is_empty) {
                    held_by = Some(holder);
                }
                if waited >= clipboard_busy::WAIT_LIMIT {
                    log_warn!(
                        "[output] 剪贴板一直被别的程序占着({}),等了 {} ms,没有粘贴",
                        holder_name(held_by.as_deref()),
                        waited.as_millis()
                    );
                    return Ok(false);
                }
                tokio::time::sleep(clipboard_busy::POLL).await;
            }
            Press::NotWanted => {
                log_info!("[output] 窗口换了、用户动过手或者剪贴板变了,没有粘贴");
                return Ok(false);
            }
            Press::Done => {
                if held_by.is_some() {
                    log_info!(
                        "[output] 粘贴前剪贴板被别的程序占着({}),等了 {} ms",
                        holder_name(held_by.as_deref()),
                        waited.as_millis()
                    );
                }
                return Ok(true);
            }
        }
    }
}

/// 等剪贴板空出来,最多 `clipboard_busy::WAIT_LIMIT`。
async fn wait_for_clipboard() {
    let started = std::time::Instant::now();
    while started.elapsed() < clipboard_busy::WAIT_LIMIT && clipboard_busy::holder().is_some() {
        tokio::time::sleep(clipboard_busy::POLL).await;
    }
}

fn holder_name(holder: Option<&str>) -> &str {
    match holder {
        Some(name) if !name.is_empty() => name,
        _ => "认不出是哪个",
    }
}

/// 读一次焦点输入框里的字。读不到时 None。
async fn read_box(excluded: &[String]) -> Option<caret::CaretText> {
    let excluded = excluded.to_vec();
    tauri::async_runtime::spawn_blocking(move || caret::read(excluded))
        .await
        .ok()
        .flatten()
}

/// 粘贴之后核对的结论。
enum AfterPaste {
    /// 字进去了;或者看不到、拿不准 —— 说错了,用户会把同一句再贴一遍。
    Fine,
    /// 确定一个字都没进去。`safe_to_repeat`:可以自动再贴一次,见 `caret::safe_to_repeat`。
    Nothing { safe_to_repeat: bool },
}

/// 粘贴之后再看一眼输入框,字进去没有。`before` 是粘贴前看到的。日志只记结论,不记内容。
async fn after_paste(
    app: &tauri::AppHandle,
    window: &context::Foreground,
    before: &caret::CaretText,
    excluded: &[String],
) -> AfterPaste {
    /// 第一眼没变,隔这么久再看一眼:应用可能只是反应慢。
    const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(400);

    let mut safe_to_repeat = false;
    for wait in [std::time::Duration::ZERO, LOOK_AGAIN] {
        tokio::time::sleep(wait).await;
        let Some(after) = read_box(excluded).await else {
            log_info!("[output] 没法核对字进没进去({}):读不到输入框", window.app);
            return AfterPaste::Fine;
        };
        match caret::pasted(before, &after, context::reflects_pastes(&window.app)) {
            caret::Pasted::Yes => {
                log_info!("[output] 核对过:输入框里的字变了");
                context::saw_a_paste(&window.app);
                return AfterPaste::Fine;
            }
            caret::Pasted::CantTell => {
                log_info!("[output] 没法核对字进没进去({}):读到的没变", window.app);
                return AfterPaste::Fine;
            }
            caret::Pasted::No => safe_to_repeat = caret::safe_to_repeat(before, &after),
        }
    }
    // 字没变也可能是用户动了手:空框里贴进去、马上按回车发掉了,框又空了。
    let same_window = on_main_thread(app, || Ok(context::foreground()))
        .await
        .ok()
        .flatten()
        .is_some_and(|now| &now == window);
    if !same_window || !input_watch::untouched() {
        return AfterPaste::Fine;
    }
    log_warn!("[output] 粘贴之后输入框里的字没变({}),没贴进去", window.app);
    AfterPaste::Nothing { safe_to_repeat }
}

/// 在屏幕底下弹一句提示。主窗口多半藏着,只在那里说,用户看不到。
fn notify(app: &tauri::AppHandle, message: &'static str) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        indicator::show_notice(&app, message).await;
    });
}

/// 文字没贴进去、还在剪贴板里:弹提示,返回给主窗口提示用的完整说明。
fn not_pasted(app: &tauri::AppHandle) -> String {
    // 这句没进输入框,下一句不能拿它当前文来补标点。
    context::begin_output();
    notify(app, t("没贴进去,按 Ctrl+V", "Press Ctrl+V to paste"));
    t(
        "这句话没能贴进输入框。它在剪贴板里,按 Ctrl+V 就能贴上",
        "The text didn't go into the text box. It's on the clipboard; press Ctrl+V to paste it",
    )
    .to_string()
}

// ── Permission commands (macOS TCC) ──

/// 一次性查询三项权限,不弹窗。前端进入设置面板 / 启动时调用。
#[tauri::command]
async fn get_permissions() -> Result<permissions::PermissionReport, String> {
    Ok(permissions::report())
}

/// 申请某项权限并等待结果。
///
/// 仅当该权限「从未询问过」时系统才会弹窗;已拒绝的项系统不再弹窗,前端会改为
/// 引导用户点「打开设置」。最多等 30 秒后返回当前状态,不会无限挂住。
#[tauri::command]
async fn request_permission(
    permission: permissions::Permission,
) -> Result<permissions::PermissionStatus, String> {
    permissions::request(permission);
    Ok(permissions::await_status(permission, std::time::Duration::from_secs(30)).await)
}

/// 打开对应的「系统设置 → 隐私与安全性」子面板。
#[tauri::command]
async fn open_permission_settings(permission: permissions::Permission) -> Result<(), String> {
    permissions::open_settings(permission)
}

/// 配置里存的更新通道。锁只在这一句里拿,不跨 await。
fn update_channel(state: &State<'_, AppState>) -> Result<config::UpdateChannel, String> {
    Ok(state.config.lock().map_err(|e| e.to_string())?.update.channel)
}

/// 「检查更新」:按配置里的更新通道查(见 `update.rs` 的「更新通道」)。
#[tauri::command]
async fn check_update(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<update::UpdateInfo, String> {
    let channel = update_channel(&state)?;
    eprintln!("[update] Checking for updates ({:?})...", channel);
    update::check(&app, channel).await
}

#[tauri::command]
async fn install_update(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let channel = update_channel(&state)?;
    eprintln!("[update] Starting install ({:?})...", channel);
    update::download_and_install(&app, channel).await
}

/// 当前的客户端更新通道和正在用的版本。
#[tauri::command]
async fn get_update_channel(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<update::ChannelInfo, String> {
    let channel = update_channel(&state)?;
    Ok(update::channel_info(&app.package_info().version, channel))
}

/// 换客户端的更新通道(`"stable"` / `"beta"`)并存进配置。只存不查:换完要看有没有
/// 可装的版本,再调一次 `check_update`。
#[tauri::command]
async fn set_update_channel(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    channel: config::UpdateChannel,
) -> Result<update::ChannelInfo, String> {
    {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        if cfg.update.channel != channel {
            // 先存盘、存成了再改内存里的:存不进去时两边都还是原来的通道。
            let mut next = cfg.clone();
            next.update.channel = channel;
            next.save(&app)?;
            *cfg = next;
            log_info!("[update] 更新通道换成了 {:?}", channel);
        }
    }
    Ok(update::channel_info(&app.package_info().version, channel))
}

// ── 本地服务器管理 ──
//
// 所有命令都遵循同一个套路:先把配置 clone 出来(`config` 是 `std::sync::Mutex`,
// guard 不是 Send,跨 await 持有会让 Future 不满足 tauri 的约束),再去做
// 探测 / 拉起这些耗时的事。

/// 从状态里取一份服务器配置快照。
fn server_config_snapshot(state: &AppState) -> Result<config::ServerConfig, String> {
    Ok(state
        .config
        .lock()
        .map_err(|e| e.to_string())?
        .server
        .clone())
}

/// 两个服务的完整状态,前端轮询这一个命令就够。
#[tauri::command]
async fn get_server_report(
    state: State<'_, AppState>,
) -> Result<server_manager::ServerReport, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    Ok(server_manager::report(&servers, &cfg).await)
}

/// 启动一个服务。端口上已有健康服务时只会「采纳」,不会重复拉起。
#[tauri::command]
async fn start_server(
    state: State<'_, AppState>,
    kind: server_manager::ServerKind,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    let msg = server_manager::start(&servers, &cfg, kind).await?;
    log_info!("[server] {}", msg);
    Ok(msg)
}

/// 停止一个服务。只停本应用拉起 / 认领的,以及校验过确实属于本项目的外部进程;
/// 认不出身份的一律拒绝。
#[tauri::command]
async fn stop_server(
    state: State<'_, AppState>,
    kind: server_manager::ServerKind,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    let msg = server_manager::stop(&servers, &cfg, kind)?;
    log_info!("[server] {}", msg);
    Ok(msg)
}

#[tauri::command]
async fn restart_server(
    state: State<'_, AppState>,
    kind: server_manager::ServerKind,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    let msg = server_manager::restart(&servers, &cfg, kind).await?;
    log_info!("[server] {}", msg);
    Ok(msg)
}

/// 切换「本地管理 / 远程连接」。
///
/// 切换后必须立刻把 STT 客户端指向新地址,否则 UI 显示的是一套、实际连的是
/// 另一套。注意**不动** `host` 字段:用户在远程模式填的地址要留着。
#[tauri::command]
async fn set_server_mode(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    mode: config::ServerMode,
) -> Result<String, String> {
    let url = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.server.mode = mode;
        stt::set_api_token(cfg.server.active_token());
        let url = cfg.server.effective_stt_url();
        cfg.save(&app)?;
        url
    };
    {
        let mut stt_client = state.stt.lock().map_err(|e| e.to_string())?;
        *stt_client = stt::SttClient::new(&url);
    }
    log_info!("[server] 模式切换为 {:?},连接 {}", mode, url);
    Ok(url)
}

/// 保存本地管理模式的路径 / 端口 / 模型设置。
///
/// 这里做一次存在性校验并把问题原样返回,好过存下去之后在「启动」时才报错。
#[tauri::command]
async fn set_local_server_config(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    local: config::LocalServerConfig,
) -> Result<server_manager::LocalPathReport, String> {
    let url = {
        let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
        cfg.server.local = local;
        let url = cfg.server.effective_stt_url();
        cfg.save(&app)?;
        url
    };
    // 端口可能改了,客户端得跟着走。
    {
        let mut stt_client = state.stt.lock().map_err(|e| e.to_string())?;
        *stt_client = stt::SttClient::new(&url);
    }
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    Ok(server_manager::report(&servers, &cfg).await.local_paths)
}

/// 这次启动是不是全新安装。首启向导(F1)要它区分「新用户」和「升级上来、
/// 配置里还没有 `onboarding_done` 的老用户」。
#[tauri::command]
async fn is_fresh_install(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state.fresh_install)
}

/// 心跳最近一次看到的 STT 服务状态。前端启动时先拉一次:`stt-health` 事件只在
/// 状态变化时才发,webview 起来之前发过的那些它收不到。
#[tauri::command]
async fn get_stt_health(state: State<'_, AppState>) -> Result<heartbeat::SttHealth, String> {
    Ok(state.stt_health.lock().map_err(|e| e.to_string())?.clone())
}

/// 自动探测仓库 / 解释器路径。探测不到时 `problem` 里是给用户看的原因。
#[tauri::command]
async fn detect_local_server() -> Result<server_manager::DetectResult, String> {
    Ok(server_manager::detect())
}

/// 环境体检(F2):按当前配置的仓库 / 解释器查依赖、版本、加速后端和 uv。
/// 路径输入框改完即保存(`set_local_server_config`),所以读配置就是界面上看到的值。
#[tauri::command]
async fn check_environment(state: State<'_, AppState>) -> Result<env_check::EnvReport, String> {
    let local = server_config_snapshot(&state)?.local;
    Ok(env_check::check(&local).await)
}

/// 服务报的项目版本和客户端比(见 `service_update`):应用内更新只换客户端,
/// 仓库里的服务可能还是旧的。
#[tauri::command]
async fn get_service_versions(
    state: State<'_, AppState>,
) -> Result<service_update::VersionReport, String> {
    let cfg = server_config_snapshot(&state)?;
    Ok(service_update::version_report(&cfg).await)
}

/// 「检查服务更新」:fetch 一下,看本机服务的代码落后上游几个提交。只读。
#[tauri::command]
async fn check_service_updates(
    state: State<'_, AppState>,
) -> Result<service_update::CodeStatus, String> {
    let cfg = server_config_snapshot(&state)?;
    Ok(service_update::check_code(&cfg).await)
}

/// 「更新服务」:拉取新代码、重建环境、重启本应用管理的服务。进度走 `service-update`
/// 事件和客户端日志;哪些情况会被拦下见 `service_update::Blocker`。
#[tauri::command]
async fn update_services(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    service_update::update_services(app, servers, cfg, None).await
}

/// 远端有哪些分支、现在在哪个上(给「换分支」的下拉框)。只读。
#[tauri::command]
async fn list_service_branches(
    state: State<'_, AppState>,
) -> Result<service_update::BranchList, String> {
    let cfg = server_config_snapshot(&state)?;
    Ok(service_update::list_branches(&cfg).await)
}

/// 「换分支」:把本机仓库切到远端的另一个分支(比如还没合并的开发分支),再和
/// 「更新服务」一样重建环境、重启服务。进度同样走 `service-update` 事件。
#[tauri::command]
async fn switch_service_branch(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    branch: String,
) -> Result<String, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    service_update::update_services(app, servers, cfg, Some(branch)).await
}

/// 「本机安装」的现状:有没有仓库、会克隆到哪、有没有 git(没有时怎么装)。
#[tauri::command]
async fn get_local_setup_status(
    state: State<'_, AppState>,
    dir: Option<String>,
) -> Result<local_setup::SetupStatus, String> {
    let cfg = server_config_snapshot(&state)?;
    local_setup::status(&cfg, dir.as_deref())
}

/// 一键取代码 + 建环境(见 `local_setup`)。进度走 `local-setup` 事件和客户端日志。
/// 成功后把仓库和解释器路径写进配置——向导中途被关掉,装好的东西也不会白装。
#[tauri::command]
async fn run_local_setup(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    dir: Option<String>,
    llm: bool,
) -> Result<local_setup::Outcome, String> {
    let cfg = server_config_snapshot(&state)?;
    let servers = state.servers.clone();
    let outcome = local_setup::run(app.clone(), servers, cfg, dir, llm).await?;
    let mut cfg = state.config.lock().map_err(|e| e.to_string())?;
    cfg.server.local.repo_path = Some(outcome.repo_path.clone());
    cfg.server.local.python_path = Some(outcome.python_path.clone());
    cfg.save(&app)?;
    Ok(outcome)
}

// ── 应用外壳:托盘、诊断、退出 ──

/// 前端按连接状态更新托盘里的状态行(已连接 · 模型 / 连接中 / 未连接)。
/// 状态只有前端知道得全(连接重试循环在那边),所以由它来推。
#[tauri::command]
async fn set_tray_status(app: tauri::AppHandle, text: String) -> Result<(), String> {
    tray::set_status(&app, &text);
    Ok(())
}

/// 前端解析出实际界面语言(`zh` / `en`,「跟随系统」在前端解析)后调用:
/// 之后 Rust 发出的提示用这个语言,托盘菜单换文案,悬浮胶囊跟着换。
#[tauri::command]
async fn set_ui_language(app: tauri::AppHandle, lang: String) -> Result<(), String> {
    i18n::set_resolved(&lang);
    tray::relabel(&app);
    let _ = app.emit("ui-language", &lang);
    Ok(())
}

/// 托盘有没有建成。建不成时前端要告诉用户:关窗只是最小化,退出在设置的「常规」里。
#[tauri::command]
async fn tray_available() -> Result<bool, String> {
    Ok(tray::available())
}

/// 从界面退出。托盘建不成(典型:Linux 缺 AppIndicator)时,托盘菜单里那个
/// 「退出」根本不存在,关窗按钮又只是最小化——没有这个按钮就退不出去。
#[tauri::command]
async fn quit_app(app: tauri::AppHandle) -> Result<(), String> {
    app.exit(0);
    Ok(())
}

/// 「复制诊断信息」的内容:版本、构建、系统、连接方式、日志文件位置和最近的日志。
/// 用户报问题时一键粘过来,不用我们再一条条问「什么版本、什么系统」。
#[tauri::command]
async fn get_diagnostics(state: State<'_, AppState>) -> Result<String, String> {
    let build = BuildInfo::current();
    let (mode, stt_url) = {
        let cfg = state.config.lock().map_err(|e| e.to_string())?;
        (cfg.server.mode, cfg.server.effective_stt_url())
    };
    let snap = log::snapshot();
    let skip = snap.lines.len().saturating_sub(200);
    let tail: Vec<&str> = snap.lines[skip..].iter().map(|l| l.text.as_str()).collect();
    Ok(tr!(
        "Voice Input v{} · build {} · {}\n系统: {} {}\n连接: {:?} {}\n托盘: {}\n日志文件: {}\n{}\n── 最近 {} 行客户端日志 ──\n{}\n",
        "Voice Input v{} · build {} · {}\nSystem: {} {}\nConnection: {:?} {}\nTray: {}\nLog file: {}\n{}\n── Last {} lines of client log ──\n{}\n",
        build.version,
        build.build_id,
        build.built_at,
        std::env::consts::OS,
        std::env::consts::ARCH,
        mode,
        stt_url,
        if tray::available() {
            t("正常", "OK")
        } else {
            t("不可用", "unavailable")
        },
        snap.file.as_deref().unwrap_or(t("(未创建)", "(not created)")),
        crash::diagnostics_section(),
        tail.len(),
        tail.join("\n")
    ))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 最先装:`setup()` 里、各个后台线程里的 panic 都要进日志文件(见 crash.rs)。
    crash::install_panic_hook();
    tauri::Builder::default()
        // 单实例必须第一个注册(插件文档的要求:它得赶在别的插件做任何初始化之前
        // 把第二个进程拦下)。双开的后果是两套全局快捷键监听,按一次录两遍、
        // 输入两遍;第二个实例现在只负责把第一个的窗口叫出来,然后自己退出。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            log_info!("[app] 应用被再次启动,已把现有窗口调出来(第二个实例直接退出)");
            show_main_window(app);
        }))
        // 更新器插件以前只在 Cargo.toml 里挂着,从没注册过:update.rs 自己用
        // reqwest 下载再启动安装器,`latest.json` 里的签名一眼都没看。注册它之后
        // 端点和公钥统一由 tauri.conf.json 的 plugins.updater 提供,签名验不过
        // 就装不上。
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .setup(|app| {
            // macOS:以 accessory(菜单栏应用)身份运行。
            //
            // 这不只是"不要 Dock 图标"的外观选择 —— 它决定了悬浮胶囊能否
            // 出现在别的应用的全屏 Space 上。常规(regular)应用的普通 NSWindow
            // 在 macOS 上无法加入其它应用的全屏 Space:实测即使
            // collectionBehavior 设成 CanJoinAllSpaces|FullScreenAuxiliary(0x101)
            // 且层级提到 25,isOnActiveSpace 在全屏场景下仍然是 false。
            // accessory 应用则不受此限制。
            //
            // 代价:Dock 图标和应用菜单栏消失。本应用由快捷键 + 托盘驱动,
            // 主窗口通过托盘菜单打开,因此代价可接受。托盘建不成时的退路见下面
            // `tray::setup` 那一段。
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // 日志最先初始化:下面读配置时的「解析失败已备份」要能落进日志文件。
            log::init(app.handle());

            // 必须在 `load` 之前问:找不到配置时 `load` 会立刻写一份默认的出来。
            let fresh_install = config::VoiceInputConfig::is_fresh_install(app.handle());
            let mut cfg = config::VoiceInputConfig::load(app.handle());
            i18n::init_from_pref(&cfg.ui.language, syslang::system_is_chinese());

            // 首次运行:猜一次仓库 / 解释器位置并存进配置。猜不到就留空——
            // UI 会明确说「没探测到,请手动填」,而不是在启动时静默失败。
            if cfg.server.local.repo_path.is_none() {
                let detected = server_manager::detect();
                if detected.repo_path.is_some() {
                    log_info!(
                        "[server] 自动探测到仓库 {:?},解释器 {:?}",
                        detected.repo_path,
                        detected.python_path
                    );
                    cfg.server.local.repo_path = detected.repo_path;
                    cfg.server.local.python_path = detected.python_path;
                    if cfg.server.apply_first_run_defaults(fresh_install) {
                        log_info!(
                            "[server] 首次启动且仓库就在本机:默认本地管理{}",
                            if cfg.server.local.auto_start { "并随应用启动服务" } else { "(还没有解释器,先不自动启动)" }
                        );
                    }
                    let _ = cfg.save(app.handle());
                } else if let Some(problem) = detected.problem {
                    log_info!("[server] {}", problem);
                }
            }

            // 客户端连哪儿由模式决定:远程连 host,本地连 127.0.0.1:stt_port。
            // 老配置没有 mode 字段 → 默认 Remote → 和以前完全一样。
            let stt_url = cfg.server.effective_stt_url();
            stt::set_api_token(cfg.server.active_token());
            let shortcut = cfg.hotkey.key.clone();
            let distinguish_sides = cfg.hotkey.distinguish_left_right;
            hotkey::set_toggle_mode(cfg.hotkey.toggle);
            let start_minimized = cfg.ui.start_minimized;
            // 读光标前后的文字开着:Linux 上现在就起焦点跟踪(AT-SPI 只能从事件里知道焦点在哪,
            // 起晚了,已经在焦点里的输入框要等焦点动一下才认得)。
            if cfg.ui.context_awareness && cfg.ui.context_read_caret {
                caret::prepare();
            }
            let local_mode = cfg.server.mode == config::ServerMode::Local;
            let auto_start = local_mode && cfg.server.local.auto_start;

            // 子进程日志和 pid 记账放在应用数据目录里,和 config.json 同级。
            // 兜底路径的主目录也要认 Windows 的 USERPROFILE,以前只读 HOME。
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| {
                server_manager::home_dir()
                    .unwrap_or_else(|| ".".into())
                    .join(".config/voice-input")
            });
            // 会话标记 + 上次有没有异常退出(后台线程里找崩溃报告,见 crash.rs)。
            crash::start_session(&data_dir, app.handle().clone());
            let mut manager = server_manager::ServerManager::new(data_dir);
            // 上次会话如果是被强杀的,子进程还活着;校验后认领回来,
            // 这样用户还能从 UI 里停掉它们。
            let reclaimed = manager.reclaim_orphans();
            if !reclaimed.is_empty() {
                log_info!("[server] 认领上次遗留的服务进程: {}", reclaimed.join("、"));
            }

            app.manage(AppState {
                stt: Mutex::new(stt::SttClient::new(&stt_url)),
                recorder: Mutex::new(audio::AudioRecorder::new()),
                config: Mutex::new(cfg),
                indicator_status: std::sync::Arc::new(Mutex::new(String::new())),
                servers: std::sync::Arc::new(Mutex::new(manager)),
                stt_health: Mutex::new(heartbeat::SttHealth::unknown(&stt_url)),
                fresh_install,
            });

            // 连接状态不再只在设置面板开着时才更新(R12):后台每 5 秒看一次服务。
            heartbeat::spawn(app.handle().clone());

            let build = BuildInfo::current();
            log_info!(
                "[app] Voice Input v{} · build {} · {}",
                build.version,
                build.build_id,
                build.built_at
            );

            // 托盘建不成(Linux GNOME 缺 AppIndicator 等)以前被 `let _` 吞掉:
            // 再加上「启动时最小化」和「关窗只是隐藏」,应用就既看不见也退不出。
            if let Err(e) = tray::setup(app) {
                log_error!(
                    "[tray] 系统托盘创建失败({}):主窗口不会被隐藏,关闭按钮改为最小化;退出请用「设置 → 常规 → 退出应用」",
                    e
                );
            }
            // 托盘「复制最近一条」接上持久化的历史:重启后不用等说完第一句才能用。
            history::seed_tray(app.handle());

            // 启动时只查询三项权限并记录,不一次性把三个弹窗全甩给用户。
            // 唯一在启动时主动申请的是「输入监控」——全局快捷键监听器马上就要
            // 用它,没有它 CGEventTap 直接创建失败,快捷键完全不工作。
            // 麦克风在开始录音时申请,辅助功能在第一次自动输入时申请。
            let perms = permissions::report();
            log_info!(
                "[perm] 麦克风={:?} 输入监控={:?} 辅助功能={:?}",
                perms.microphone,
                perms.input_monitoring,
                perms.accessibility
            );
            if perms.input_monitoring == permissions::PermissionStatus::NotDetermined {
                // 只在「从未询问」时弹窗:已拒绝时系统不会再弹,重复调用只会
                // 每次启动都骚扰用户却毫无效果。
                log_info!("[perm] 申请输入监控权限(全局快捷键需要)");
                permissions::request_input_monitoring();
            } else if !perms.input_monitoring.is_granted() {
                log_error!("[perm] 缺少输入监控权限,全局快捷键将不工作;请在设置中授权");
            }

            if let Some(keys) = hotkey::parse_hotkey(&shortcut, distinguish_sides) {
                hotkey::start_listener(app.handle().clone(), keys);
                eprintln!("[hotkey] Started listener for: {}", shortcut);
            } else {
                log_error!("[hotkey] 快捷键「{}」无法解析,全局快捷键未注册", shortcut);
            }

            // 本地模式 + 用户勾了「随应用启动」才自动拉起。`start` 内部照样
            // 先探测:用户已经在终端跑着的服务会被采纳,不会被重复拉起。
            //
            // 拉不拉 LLM 取决于后处理开关。这里有个绕不开的先后问题:开关的权威
            // 在 STT 服务上,而此刻 STT 还没起来,问不到。所以启动这一步只能信
            // 本地缓存(`cfg.llm.enabled`),然后在 STT 健康之后立刻拿权威对一次账
            // (`reconcile_llm_after_start`)。反过来「先起 STT、等它好了再决定要不要
            // 起 LLM」也能跑通,但那样 LLM 只能排在 STT 后面,又回到了「STT 的反代
            // 指着一个还没起来的端口」——正是要避免的那种窗口。
            if auto_start {
                let state = app.state::<AppState>();
                let servers = state.servers.clone();
                let snapshot = state
                    .config
                    .lock()
                    .ok()
                    .map(|c| (c.server.clone(), c.llm.enabled));
                let app_handle = app.handle().clone();
                if let Some((server_cfg, llm_wanted)) = snapshot {
                    tauri::async_runtime::spawn(async move {
                        if !llm_wanted {
                            log_info!("[server] LLM 后处理是关的,本次不启动 LLM 服务");
                        }
                        for kind in server_manager::auto_start_plan(llm_wanted) {
                            match server_manager::start(&servers, &server_cfg, kind).await {
                                Ok(msg) => log_info!("[server] 自动启动: {}", msg),
                                Err(e) => {
                                    log_error!("[server] 自动启动 {} 失败: {}", kind.label(), e)
                                }
                            }
                        }
                        reconcile_llm_after_start(&app_handle, servers, server_cfg, llm_wanted)
                            .await;
                    });
                }
            }

            if start_minimized && tray::available() {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            } else {
                // accessory 应用启动时不会自动激活自己:窗口建出来了、也是 visible,
                // 但从不前置,而且没有 Dock 图标可点 —— 用户看到的就是「明明没勾
                // 「启动时最小化」,程序却自己最小化了」。这里显式前置一次。
                show_main_window(app.handle());
            }

            // 标题栏上的关闭按钮只藏窗口,不退应用;退出走托盘菜单里的「退出」。
            // 托盘没建成时藏起来就再也找不回来了,所以改成最小化(任务栏里还在)。
            //
            // `prevent_close()` 这一句是关键:少了它,下面 `hide()` 藏起来的窗口
            // 紧接着还是会被真正关掉,而主窗口一关整个应用就跟着退了——用户点个
            // ✕ 想收起界面,结果连全局快捷键一起没了。以前就是这个样子。
            if let Some(window) = app.get_webview_window("main") {
                let win = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        hotkey::reset_state();
                        if tray::available() {
                            let _ = win.hide();
                        } else {
                            let _ = win.minimize();
                        }
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_server_host,
            connect_effective_server,
            start_recording,
            stop_recording,
            get_audio_devices,
            get_audio_level,
            get_indicator_status,
            get_models,
            switch_model,
            get_model_status,
            get_llm_models,
            get_build_info,
            get_mobile_pairing,
            enable_mobile_pairing,
            get_lan_share,
            set_lan_share,
            regenerate_lan_token,
            switch_llm_model,
            get_config,
            update_config,
            get_llm_prompt,
            save_llm_prompt,
            reset_llm_prompt,
            get_vocabulary,
            pick_and_transcribe_file,
            save_vocabulary,
            get_llm_enabled,
            get_llm_status,
            set_llm_enabled,
            auto_input,
            get_permissions,
            request_permission,
            open_permission_settings,
            register_hotkey,
            get_hotkey_status,
            set_hotkey_suspended,
            set_hotkey_toggle,
            validate_hotkey,
            get_autostart,
            set_autostart,
            check_update,
            install_update,
            get_update_channel,
            set_update_channel,
            get_server_report,
            start_server,
            stop_server,
            restart_server,
            set_server_mode,
            set_local_server_config,
            detect_local_server,
            check_environment,
            get_service_versions,
            check_service_updates,
            update_services,
            list_service_branches,
            switch_service_branch,
            get_local_setup_status,
            run_local_setup,
            log::get_gui_logs,
            log::open_log_dir,
            get_diagnostics,
            crash::get_last_crash,
            crash::dismiss_last_crash,
            crash::get_crash_report_text,
            crash::reveal_crash_report,
            set_tray_status,
            set_ui_language,
            tray_available,
            quit_app,
            get_stt_health,
            is_fresh_install,
            history::history_list,
            history::history_add,
            history::history_delete,
            history::history_update_text,
            history::history_choose_alternative,
            history::history_clear,
            alt_popup::alternatives_popup_state,
            alt_popup::alternatives_popup_fit,
            alt_popup::alternatives_popup_choose,
            alt_popup::alternatives_popup_close,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            let msg = format!("Fatal startup error: {:?}", e);
            eprintln!("{}", msg);
            // Write to log file so user can diagnose silent startup crashes (Windows GUI app
            // has no visible console output by default).
            if let Ok(cwd) = std::env::current_dir() {
                let log_path = cwd.join("vif_startup_error.log");
                let _ = std::fs::write(&log_path, &msg);
            }
            // Try to show a message box on Windows so the user sees the error
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("mshta.exe")
                    .arg(format!(
                        "javascript:alert('{}');close()",
                        msg.replace('\\', "\\\\").replace('\'', "\\'")
                    ))
                    .creation_flags(0x08000000) // CREATE_NO_WINDOW
                    .spawn();
            }
            std::process::exit(1);
        })
        // 从 `.run(context)` 改成 `.build(context).run(callback)`,只为了能拿到
        // `RunEvent::Exit`:应用退出时必须把自己拉起的 Python 子进程带走,
        // 否则它们会继续占着 6544/6545,下次启动只能当成「外部进程」。
        //
        // 覆盖得到的退出路径:托盘「退出」(`app.exit(0)`)、Cmd+Q、
        // 系统注销。**覆盖不到**的是 SIGKILL / 强制退出 / 崩溃——那时谁的代码
        // 都不会跑,子进程会被 launchd 收养并继续运行。这种情况由启动时的
        // `reclaim_orphans` 兜底:核对 pid 与命令行后认领回来,用户仍然能从
        // UI 里停掉;万一认领不成(比如 pid 已被复用),`start` 的健康探测
        // 也会把它当成外部进程直接采纳,绝不会重复拉起。
        .run(|app_handle, event| match event {
            // macOS:本应用是没有 Dock 图标的 accessory 应用。窗口藏着时从启动台 /
            // Finder 再点一次,系统不会起第二个进程,而是给正在跑的这个发「reopen」;
            // 以前没人接,用户看到的是点了没反应。
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_main_window(app_handle),
            // 装完更新重启时不停本地服务:新进程会按 pid 记账认领回来(见 update.rs),
            // 省得把几个 G 的模型重新加载一遍。只在 unix 上这么做 —— Windows 不认领
            // 遗留进程(R33),留下来就成了管不着的外部进程;而且 Windows 的更新由
            // NSIS 安装器负责重启,本来也走不到这里。
            //
            // 两条退出路径都要删会话标记:装完更新重启也是正常退出,留着它下次启动就会
            // 误报「上次异常退出」。`restart()` 是先走完这里、再拉起新进程的。
            tauri::RunEvent::Exit
                if cfg!(unix)
                    && update::RESTARTING_FOR_UPDATE.load(std::sync::atomic::Ordering::SeqCst) =>
            {
                crash::end_session();
            }
            tauri::RunEvent::Exit => {
                crash::end_session();
                // 先把 Arc 克隆出来:`State` 借的是 `app_handle`,而 guard 的
                // 析构要排在 `state` 之后,直接锁会活不过这个块。
                // 先把 Arc 克隆出来(`State` 借的是 `app_handle`),再把锁的结果
                // 单独绑一个变量——`if let` 里的临时值要活到块尾,会比 `servers`
                // 本身还晚析构。
                let servers = app_handle.state::<AppState>().servers.clone();
                let locked = servers.lock();
                if let Ok(mut manager) = locked {
                    manager.shutdown_all();
                }
            }
            _ => {}
        });
}
