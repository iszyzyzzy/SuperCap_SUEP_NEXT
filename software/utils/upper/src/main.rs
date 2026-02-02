use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::UdpSocket;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{Receiver, Sender};
use iced::font;
use iced::widget::{
    Column, Row, button, checkbox, column, container, pick_list, row, scrollable, text, text_input
};
use iced::{Alignment, Element, Font, Length, Task};
use iced_plot::{
    AxisLink, Color, LineStyle, PlotUiMessage, PlotWidget, PlotWidgetBuilder, Series,
};
use peak_can::bus::UsbBus;
use peak_can::socket::{Baudrate, CanFrame, MessageType, usb::UsbCanSocket, RecvCan, SendCan};
use tracing::{error, warn, info, debug};

const SARASA_BYTES: &[u8] = include_bytes!("../SarasaMonoSC-Regular.ttf");
const UI_FONT: Font = Font::with_name("SarasaMonoSC-Regular");

const CAN_ID_HOST_COMMAND: u32 = 0x061;
const CAN_ID_FEEDBACK_NEW: u32 = 0x052;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Slcan,
    Pcan,
    Udp,
}

impl std::fmt::Display for SourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceKind::Slcan => write!(f, "SLCAN"),
            SourceKind::Pcan => write!(f, "PCAN"),
            SourceKind::Udp => write!(f, "UDP"),
        }
    }
}

#[derive(Debug, Clone)]
struct Flags {
    source: SourceKind,
    slcan_port: String,
    slcan_baud: u32,
    can_bitrate: u32,
    pcan_channel: String,
    udp_bind: String,
    send_enabled: bool,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            source: SourceKind::Slcan,
            slcan_port: "".to_string(),
            slcan_baud: 115200,
            can_bitrate: 1_000_000,
            pcan_channel: "usb1".to_string(),
            udp_bind: "0.0.0.0:2345".to_string(),
            send_enabled: true,
        }
    }
}

#[derive(Debug, Clone)]
struct StatusInfo {
    dcdc_on: bool,
    error: String,
    limit_source: String,
}

#[derive(Debug, Clone)]
struct FeedbackSample {
    ts: f64,
    time_diff: f64,
    chassis_power: f64,
    referee_power: f64,
    power_limit: f64,
    cap_energy: f64,
    status: StatusInfo,
}

#[derive(Debug, Clone)]
struct ControlCommand {
    enable_dcdc: bool,
    system_restart: bool,
    clear_error: bool,
    enable_active_charging_limit: bool,
    referee_power_limit: u16,
    referee_energy_buffer: u16,
    active_charging_limit_ratio: u8,
}

impl Default for ControlCommand {
    fn default() -> Self {
        Self {
            enable_dcdc: true,
            system_restart: false,
            clear_error: false,
            enable_active_charging_limit: false,
            referee_power_limit: 37,
            referee_energy_buffer: 57,
            active_charging_limit_ratio: 255,
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    Tick(Instant),
    PowerPlot(PlotUiMessage),
    EnergyPlot(PlotUiMessage),
    WindowChanged(f32),
    ToggleSend(bool),
    ToggleChassisLimitPlot(bool),
    FontLoaded(Result<(), font::Error>),
    EnableDcdcChanged(bool),
    RestartPressed,
    ClearPressed,
    ActiveLimitChanged(bool),
    RefPowerLimitChanged(String),
    RefEnergyBufferChanged(String),
    ActiveLimitRatioChanged(f32),
    SourceChanged(SourceKind),
    SlcanPortChanged(String),
    SlcanBaudChanged(String),
    CanBitrateChanged(String),
    PcanChannelChanged(String),
    UdpBindChanged(String),
    ToggleConnection,
    RefreshSlcanPorts,
}

struct App {
    _start: Instant,
    samples: VecDeque<FeedbackSample>,
    latest: Option<FeedbackSample>,
    rolling: bool,
    show_chassis_power_limit_plot: bool,
    window_secs: f64,
    power_plot: PlotWidget,
    energy_plot: PlotWidget,
    x_link: AxisLink,
    rx: Receiver<FeedbackSample>,
    log_rx: Receiver<String>,
    logs: VecDeque<String>,
    csv_writer: Option<csv::Writer<std::fs::File>>,
    send_enabled: Arc<AtomicBool>,
    control: Arc<Mutex<ControlCommand>>,
    control_enable_dcdc: bool,
    control_active_limit: bool,
    control_ref_power_limit: String,
    control_ref_energy_buffer: String,
    control_active_limit_ratio: u8,
    restart_queued_at: Option<Instant>,
    clear_queued_at: Option<Instant>,
    thread_running: Arc<AtomicBool>,
    config_source: SourceKind,
    config_slcan_port: String,
    config_slcan_baud: String,
    config_can_bitrate: String,
    config_pcan_channel: String,
    config_udp_bind: String,
    fps: f64,
    last_tick_instant: Instant,
    mspt: f64,
    connected: bool,
    slcan_ports: Vec<String>,
}

impl App {
    fn push_log(&mut self, line: String) {
        self.logs.push_back(line);
        while self.logs.len() > 200 {
            self.logs.pop_front();
        }
    }

    fn rebuild_plots(&mut self) {
        let ref_limit = self.current_ref_power_limit();
        let (power_plot, energy_plot) = build_plots(
            &self.samples,
            self.rolling,
            self.window_secs,
            &self.x_link,
            self.show_chassis_power_limit_plot,
            ref_limit,
        );
        self.power_plot = power_plot;
        self.energy_plot = energy_plot;
    }

    fn current_ref_power_limit(&self) -> f64 {
        self.control_ref_power_limit
            .trim()
            .parse::<f64>()
            .ok()
            .unwrap_or_else(|| self.control.lock().unwrap().referee_power_limit as f64)
    }

    fn update_series_positions(&mut self) {
        let mut chassis = Vec::with_capacity(self.samples.len());
        let mut referee = Vec::with_capacity(self.samples.len());
        let mut limit = Vec::with_capacity(self.samples.len());
        let mut ref_limit = Vec::with_capacity(self.samples.len().max(1));
        let mut energy = Vec::with_capacity(self.samples.len());

        let show_chassis_limit = self.show_chassis_power_limit_plot;
        let ref_limit_value = self.current_ref_power_limit();

        for s in &self.samples {
            chassis.push([s.ts, s.chassis_power]);
            referee.push([s.ts, s.referee_power]);
            if show_chassis_limit {
                limit.push([s.ts, s.power_limit]);
            }
            ref_limit.push([s.ts, ref_limit_value]);
            energy.push([s.ts, s.cap_energy]);
        }

        if self.samples.is_empty() {
            if show_chassis_limit {
                limit.push([0.0, 0.0]);
            }
            ref_limit.push([0.0, ref_limit_value]);
        }

        self.power_plot
            .set_series_positions("底盘功率", &chassis);
        self.power_plot
            .set_series_positions("裁判系统功率", &referee);
        self.power_plot
            .set_series_positions("底盘功率限制", &limit);
        self.power_plot
            .set_series_positions("裁判功率限制", &ref_limit);
        self.energy_plot
            .set_series_positions("电容能量", &energy);
        self.energy_plot
            .set_y_lim(0.0, 110.0);

        if self.rolling {
            if let Some(last) = self.samples.back() {
                let min_x = (last.ts - self.window_secs).max(0.0);
                let max_x = last.ts.max(self.window_secs);
                self.power_plot.set_x_lim(min_x, max_x);
                self.energy_plot.set_x_lim(min_x, max_x);
            }
        }
    }

    fn flags_from_config(&self) -> Flags {
        let slcan_baud = self
            .config_slcan_baud
            .trim()
            .parse::<u32>()
            .unwrap_or(115200);
        let can_bitrate = self
            .config_can_bitrate
            .trim()
            .parse::<u32>()
            .unwrap_or(1_000_000);

        Flags {
            source: self.config_source,
            slcan_port: self.config_slcan_port.trim().to_string(),
            slcan_baud,
            can_bitrate,
            pcan_channel: self.config_pcan_channel.trim().to_string(),
            udp_bind: self.config_udp_bind.trim().to_string(),
            send_enabled: self.send_enabled.load(Ordering::Relaxed),
        }
    }

    fn refresh_slcan_ports(&mut self) {
        self.slcan_ports = scan_slcan_ports();
    }

    fn connect(&mut self) {
        let (sample_tx, sample_rx) = crossbeam_channel::unbounded();
        let (log_tx, log_rx) = crossbeam_channel::unbounded();
        self.rx = sample_rx;
        self.log_rx = log_rx;

        let flags = self.flags_from_config();

        self.thread_running = start_data_threads(
            flags,
            sample_tx,
            log_tx,
            Arc::clone(&self.send_enabled),
            Arc::clone(&self.control),
        );
        self.csv_writer = create_csv_writer();
        self.connected = true;
        self.push_log(format!("[{}]已连接", now_hms()));
    }

    fn disconnect(&mut self) {
        self.thread_running.store(false, Ordering::Relaxed);
        self.connected = false;
        self.csv_writer = None;

        let (_sample_tx, sample_rx) = crossbeam_channel::unbounded();
        let (_log_tx, log_rx) = crossbeam_channel::unbounded();
        self.rx = sample_rx;
        self.log_rx = log_rx;
        self.push_log(format!("[{}]已断开连接", now_hms()));
    }
}

fn boot() -> (App, Task<Message>) {
    tracing_subscriber::fmt().with_target(false).init();

    let flags = Flags::default();
    let (_, sample_rx) = crossbeam_channel::unbounded();
    let (_, log_rx) = crossbeam_channel::unbounded();

    let send_enabled = Arc::new(AtomicBool::new(flags.send_enabled));
    let control = Arc::new(Mutex::new(ControlCommand::default()));
    let control_snapshot = control.lock().unwrap().clone();

    // let thread_running = start_data_threads(
    //     flags.clone(),
    //     sample_tx,
    //     log_tx,
    //     Arc::clone(&send_enabled),
    //     Arc::clone(&control),
    // );
    let thread_running = Arc::new(AtomicBool::new(false));

    let slcan_ports = scan_slcan_ports();

    let start = Instant::now();
    let samples = VecDeque::new();
    let x_link = AxisLink::new();
    let (power_plot, energy_plot) = build_plots(
        &samples,
        true,
        10.0,
        &x_link,
        true,
        control_snapshot.referee_power_limit as f64,
    );

    let csv_writer = create_csv_writer();

    let app = App {
        _start: start,
        samples,
        latest: None,
        rolling: true,
        show_chassis_power_limit_plot: true,
        window_secs: 10.0,
        power_plot,
        energy_plot,
        x_link,
        rx: sample_rx,
        log_rx,
        logs: VecDeque::new(),
        csv_writer,
        send_enabled,
        control,
        control_enable_dcdc: control_snapshot.enable_dcdc,
        control_active_limit: control_snapshot.enable_active_charging_limit,
        control_ref_power_limit: control_snapshot.referee_power_limit.to_string(),
        control_ref_energy_buffer: control_snapshot.referee_energy_buffer.to_string(),
        control_active_limit_ratio: control_snapshot.active_charging_limit_ratio,
        restart_queued_at: None,
        clear_queued_at: None,
        thread_running,
        config_source: flags.source,
        config_slcan_port: flags.slcan_port,
        config_slcan_baud: flags.slcan_baud.to_string(),
        config_can_bitrate: flags.can_bitrate.to_string(),
        config_pcan_channel: flags.pcan_channel,
        config_udp_bind: flags.udp_bind,
        fps: 0.0,
        last_tick_instant: Instant::now(),
        mspt: 0.0,
        connected: false,
        slcan_ports,
    };

    let font_task = font::load(SARASA_BYTES).map(Message::FontLoaded);
    (app, font_task)
}

fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick(t) => {
            let log_lines = app.log_rx.try_iter().collect::<Vec<_>>();
            for log_line in log_lines {
                app.push_log(log_line);
            }
            let mut received = false;
            for sample in app.rx.try_iter() {
                if app.samples.len() > 10_000 {
                    app.samples.pop_front();
                }
                app.latest = Some(sample.clone());
                app.samples.push_back(sample.clone());
                write_csv(&mut app.csv_writer, &sample);
                received = true;
            }

            if received {
                app.update_series_positions();
            }

            let now = Instant::now();
            if let Some(started) = app.restart_queued_at {
                if now.duration_since(started) >= Duration::from_millis(300) {
                    app.control.lock().unwrap().system_restart = false;
                    app.restart_queued_at = None;
                }
            }
            if let Some(started) = app.clear_queued_at {
                if now.duration_since(started) >= Duration::from_millis(300) {
                    app.control.lock().unwrap().clear_error = false;
                    app.clear_queued_at = None;
                }
            }
            let tick_time = now.duration_since(t).as_secs_f64();
            let frame_time = now.duration_since(app.last_tick_instant).as_secs_f64();
            
            // 只在合理范围内更新 fps/mspt，避免异常值（期望 50ms，允许 10ms-500ms）
            if frame_time >= 0.01 && frame_time <= 0.5 {
                app.fps = 0.9 * app.fps + 0.1 * (1.0 / frame_time);
                app.mspt = 0.9 * app.mspt + 0.1 * (tick_time * 1000.0);
            }
            app.last_tick_instant = now;
        }
        Message::PowerPlot(msg) => {
            app.power_plot.update(msg);
        }
        Message::EnergyPlot(msg) => {
            app.energy_plot.update(msg);
        }
        Message::WindowChanged(value) => {
            app.window_secs = value as f64;
            if app.rolling {
                app.rebuild_plots();
            }
        }
        Message::ToggleSend(value) => {
            app.send_enabled.store(value, Ordering::Relaxed);
            let tip = if value {
                "已开启控制帧发送"
            } else {
                "已关闭控制帧发送"
            };
            app.push_log(format!("[{}]{}", now_hms(), tip));
        }
        Message::ToggleChassisLimitPlot(value) => {
            app.show_chassis_power_limit_plot = value;
            app.rebuild_plots();
        }
        Message::FontLoaded(result) => {
            if let Err(err) = result {
                error!("字体加载失败: {err:?}");
                app.push_log(format!("[{}]字体加载失败", now_hms()));
            }
        }
        Message::EnableDcdcChanged(value) => {
            app.control_enable_dcdc = value;
            app.control.lock().unwrap().enable_dcdc = value;
        }
        Message::RestartPressed => {
            app.control.lock().unwrap().system_restart = true;
            app.restart_queued_at = Some(Instant::now());
            app.push_log(format!("[{}]已发送重启指令", now_hms()));
        }
        Message::ClearPressed => {
            app.control.lock().unwrap().clear_error = true;
            app.clear_queued_at = Some(Instant::now());
            app.push_log(format!("[{}]已发送清错指令", now_hms()));
        }
        Message::ActiveLimitChanged(value) => {
            app.control_active_limit = value;
            app.control.lock().unwrap().enable_active_charging_limit = value;
        }
        Message::RefPowerLimitChanged(value) => {
            app.control_ref_power_limit = value.clone();
            if let Ok(parsed) = value.trim().parse::<u16>() {
                app.control.lock().unwrap().referee_power_limit = parsed;
            }
        }
        Message::RefEnergyBufferChanged(value) => {
            app.control_ref_energy_buffer = value.clone();
            if let Ok(parsed) = value.trim().parse::<u16>() {
                app.control.lock().unwrap().referee_energy_buffer = parsed;
            }
        }
        Message::ActiveLimitRatioChanged(value) => {
            let ratio = value.round().clamp(0.0, 255.0) as u8;
            app.control_active_limit_ratio = ratio;
            app.control.lock().unwrap().active_charging_limit_ratio = ratio;
        }
        Message::SourceChanged(value) => {
            app.config_source = value;
        }
        Message::SlcanPortChanged(value) => {
            app.config_slcan_port = value;
        }
        Message::SlcanBaudChanged(value) => {
            app.config_slcan_baud = value
                .replace("k", "000")
                .replace("K", "000")
                .replace("m", "000000")
                .replace("M", "000000");
        }
        Message::CanBitrateChanged(value) => {
            app.config_can_bitrate = value;
        }
        Message::PcanChannelChanged(value) => {
            app.config_pcan_channel = value;
        }
        Message::UdpBindChanged(value) => {
            app.config_udp_bind = value;
        }
        Message::ToggleConnection => {
            if app.connected {
                app.disconnect();
            } else {
                app.connect();
            }
        }
        Message::RefreshSlcanPorts => {
            app.refresh_slcan_ports();
        }
    }

    Task::none()
}

fn view(app: &App) -> Element<'_, Message> {
    let header = text("超级电容监控").size(28).font(UI_FONT);

    let fps = text(format!("FPS: {:.1}, MSPT: {:.2}", app.fps, app.mspt)).font(UI_FONT);

    let status = if let Some(sample) = &app.latest {
        column![
            text(format!("最新时间: {:.2}ms", sample.time_diff * 1000.0)).font(UI_FONT),
            text(format!("底盘功率: {:.2} W", sample.chassis_power)).font(UI_FONT),
            text(format!("裁判系统功率: {:.2} W", sample.referee_power)).font(UI_FONT),
            text(format!(
                "底盘功率限制: {:.2} W",
                sample.power_limit
            )).font(UI_FONT),
            text(format!("电容能量: {:.2}%", sample.cap_energy)).font(UI_FONT),
            text(format!(
                "DCDC: {}  错误: {}",
                if sample.status.dcdc_on { "开启" } else { "关闭" },
                sample.status.error,
            )).font(UI_FONT),
            text(format!("限制来源: {}", sample.status.limit_source)).font(UI_FONT),
        ].spacing(4)
    } else {
        column![text("等待数据...").font(UI_FONT)].spacing(4)
    };

    // let rolling_toggle = checkbox(app.rolling)
    //     .label("滚动模式")
    //     .on_toggle(Message::ToggleRolling);
    // let window_slider = slider(2.0..=60.0, app.window_secs as f32, Message::WindowChanged);
    // 
    // let mut controls = Column::new().spacing(10);
    // controls = controls
    //     .push(text("显示设置").size(20).font(UI_FONT))
    //     .push(
    //         Row::new()
    //             .spacing(12)
    //             .align_y(Alignment::Center)
    //             .push(rolling_toggle)
    //             .push(text(format!("窗口: {:.0}s", app.window_secs)).font(UI_FONT)),
    //     )
    //     .push(window_slider);
    let controls = column![
        row![
            checkbox(app.show_chassis_power_limit_plot)
                .label("显示底盘功率限制曲线")
                .on_toggle(Message::ToggleChassisLimitPlot)
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        row![
            text("窗口大小(s)").font(UI_FONT),
            text_input(
                "10",
                &format!("{:.0}", app.window_secs)
            ).on_input(|s| {
                if let Ok(v) = s.parse::<f32>() {
                    Message::WindowChanged(v)
                } else {
                    Message::WindowChanged(10.0)
                }
            })
        ].spacing(12).align_y(Alignment::Center),
    ].spacing(8);

    let control_panel = column![
        text("控制参数").size(20).font(UI_FONT),
        row![
            checkbox(app.send_enabled.load(Ordering::Relaxed))
                .label("发送控制帧")
                .on_toggle(Message::ToggleSend)
        ].padding(6),
        checkbox(app.control_enable_dcdc)
            .label("启用 DCDC")
            .on_toggle(Message::EnableDcdcChanged),
        checkbox(app.control_active_limit)
            .label("启用主动充电限制")
            .on_toggle(Message::ActiveLimitChanged),
        row![
            text("裁判功率限制(W)").font(UI_FONT),
            text_input("33", &app.control_ref_power_limit)
                .on_input(Message::RefPowerLimitChanged)
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        row![
            text("裁判能量缓冲(J)").font(UI_FONT),
            text_input("57", &app.control_ref_energy_buffer)
                .on_input(Message::RefEnergyBufferChanged)
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        row![
            text("主动充电比例").font(UI_FONT),
            text_input(
                "255",
                &app.control_active_limit_ratio.to_string()
            ).on_input(|s| {
                if let Ok(v) = s.parse::<f32>() {
                    Message::ActiveLimitRatioChanged(v)
                } else {
                    Message::ActiveLimitRatioChanged(255.0)
                }
            })
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        row![
            button("发送重启").on_press(Message::RestartPressed),
            button("清除错误").on_press(Message::ClearPressed)
        ]
        .spacing(12)
    ]
    .spacing(8);

    let source_options = [SourceKind::Slcan, SourceKind::Pcan, SourceKind::Udp];

    let config_fields = match app.config_source {
        SourceKind::Slcan => column![
            row![
                text("SLCAN 端口").font(UI_FONT),
                pick_list(
                    app.slcan_ports.clone(),
                    if app.slcan_ports.contains(&app.config_slcan_port) {
                        Some(app.config_slcan_port.clone())
                    } else {
                        None
                    },
                    Message::SlcanPortChanged,
                )
                .placeholder("选择串口"),
                button("刷新").on_press(Message::RefreshSlcanPorts)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text("SLCAN 波特率").font(UI_FONT),
                text_input("115200", &app.config_slcan_baud).on_input(Message::SlcanBaudChanged)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text("CAN 比特率").font(UI_FONT),
                text_input("1000000", &app.config_can_bitrate).on_input(Message::CanBitrateChanged)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(8),
        SourceKind::Pcan => column![
            row![
                text("PCAN 通道").font(UI_FONT),
                text_input("usb1", &app.config_pcan_channel).on_input(Message::PcanChannelChanged)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text("CAN 比特率").font(UI_FONT),
                text_input("1000000", &app.config_can_bitrate).on_input(Message::CanBitrateChanged)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(8),
        SourceKind::Udp => column![
            row![
                text("UDP 监听").font(UI_FONT),
                text_input("0.0.0.0:23450", &app.config_udp_bind).on_input(Message::UdpBindChanged)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    };

    let connection_label = if app.connected { "断开连接" } else { "连接" };
    let connection_status = if app.connected { "连接中" } else { "已断开" };

    let config_panel = Column::new()
        .spacing(8)
        .push(text("连接配置").size(20).font(UI_FONT))
        .push(
            pick_list(
                source_options,
                Some(app.config_source),
                Message::SourceChanged,
            )
            .placeholder("选择来源"),
        )
        .push(text(format!("状态: {}", connection_status)).font(UI_FONT))
        .push(config_fields)
        .push(button(connection_label).on_press(Message::ToggleConnection));

    let power_plot = app.power_plot.view().map(Message::PowerPlot);
    let energy_plot = app.energy_plot.view().map(Message::EnergyPlot);

    let plots = Column::new()
        .spacing(10)
        .height(Length::Fill)
        .push(controls)
        .push(container(power_plot).height(Length::FillPortion(2)).padding(6))
        .push(container(energy_plot).height(Length::FillPortion(1)).padding(6));

    let log_text = app.logs.iter().cloned().collect::<Vec<_>>().join("\n");
    let log_panel = container(scrollable(
        text(if log_text.is_empty() { "日志输出".to_string() } else { log_text })
            .font(UI_FONT)
            .size(14),
    ))
    .height(Length::Fill)
    .padding(8);

    let left_column = Column::new()
        .spacing(10)
        .width(Length::FillPortion(1))
        .push(header)
        .push(fps)
        .push(status)
        //.push(controls)
        .push(config_panel)
        .push(control_panel);

    let main_row = Row::new()
        .spacing(12)
        .height(Length::Fill)
        .push(left_column)
        .push(Column::new().width(Length::FillPortion(3)).push(plots))
        .push(Column::new().width(Length::FillPortion(1)).push(log_panel));

    container(main_row)
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn main() -> iced::Result {
    iced::application(boot, update, view)
        .title("超级电容监控")
        .subscription(|_| iced::time::every(Duration::from_millis(1000 / 20)).map(Message::Tick))
    .default_font(UI_FONT)
        .run()
}

fn start_data_threads(
    flags: Flags,
    sample_tx: Sender<FeedbackSample>,
    log_tx: Sender<String>,
    send_enabled: Arc<AtomicBool>,
    control: Arc<Mutex<ControlCommand>>,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    match flags.source {
        SourceKind::Slcan => {
            let running = Arc::clone(&running);
            thread::spawn(move || {
                slcan_thread(flags, sample_tx, log_tx, send_enabled, control, running)
            });
        }
        SourceKind::Pcan => {
            let running = Arc::clone(&running);
            thread::spawn(move || {
                pcan_thread(flags, sample_tx, log_tx, send_enabled, control, running)
            });
        }
        SourceKind::Udp => {
            let running = Arc::clone(&running);
            thread::spawn(move || udp_thread(flags, sample_tx, log_tx, running));
        }
    }
    running
}

fn build_plots(
    samples: &VecDeque<FeedbackSample>,
    rolling: bool,
    window_secs: f64,
    x_link: &AxisLink,
    show_chassis_limit: bool,
    referee_limit_value: f64,
) -> (PlotWidget, PlotWidget) {
    let mut chassis = Vec::with_capacity(samples.len().max(1));
    let mut referee = Vec::with_capacity(samples.len().max(1));
    let mut limit = Vec::with_capacity(samples.len().max(1));
    let mut referee_limit = Vec::with_capacity(samples.len().max(1));
    let mut energy = Vec::with_capacity(samples.len().max(1));
    if samples.is_empty() {
        chassis.push([0.0, 0.0]);
        referee.push([0.0, 0.0]);
        if show_chassis_limit {
            limit.push([0.0, 0.0]);
        }
        referee_limit.push([0.0, referee_limit_value]);
        energy.push([0.0, 0.0]);
    } else {
        for s in samples {
            chassis.push([s.ts, s.chassis_power]);
            referee.push([s.ts, s.referee_power]);
            if show_chassis_limit {
                limit.push([s.ts, s.power_limit]);
            }
            referee_limit.push([s.ts, referee_limit_value]);
            energy.push([s.ts, s.cap_energy]);
        }
    }

    let chassis_series = Series::line_only(chassis, LineStyle::Solid)
        .with_label("底盘功率")
        .with_color(Color::from_rgb(0.2, 0.6, 1.0));
    let referee_series = Series::line_only(referee, LineStyle::Solid)
        .with_label("裁判系统功率")
        .with_color(Color::from_rgb(0.2, 0.9, 0.6));
    let limit_series = Series::line_only(limit, LineStyle::Dashed { length: 6.0 })
        .with_label("底盘功率限制")
        .with_color(Color::from_rgb(0.9, 0.6, 0.2));
    let referee_limit_series = Series::line_only(referee_limit, LineStyle::Dashed { length: 4.0 })
        .with_label("裁判功率限制")
        .with_color(Color::from_rgb(0.9, 0.3, 0.5));

    let mut power_builder = PlotWidgetBuilder::new()
        .with_x_label("t")
        .with_y_label("P")
        .with_x_axis_link(x_link.clone())
        .with_autoscale_on_updates(true)
        .add_series(chassis_series)
        .add_series(referee_series)
        .add_series(limit_series)
        .add_series(referee_limit_series);

    if rolling {
        if let Some(last) = samples.back() {
            let min_x = (last.ts - window_secs).max(0.0);
            let max_x = last.ts.max(window_secs);
            power_builder = power_builder.with_x_lim(min_x, max_x);
        }
    }

    let power_plot = power_builder.build().unwrap_or_default();

    let energy_series = Series::line_only(energy, LineStyle::Solid)
        .with_label("电容能量")
        .with_color(Color::from_rgb(0.7, 0.4, 1.0));

    let mut energy_builder = PlotWidgetBuilder::new()
        .with_x_label("t")
        .with_y_label("%")
        .with_x_axis_link(x_link.clone())
        .with_autoscale_on_updates(true)
        .with_y_lim(0.0, 300.0)
        .add_series(energy_series);

    if rolling {
        if let Some(last) = samples.back() {
            let min_x = (last.ts - window_secs).max(0.0);
            let max_x = last.ts.max(window_secs);
            energy_builder = energy_builder.with_x_lim(min_x, max_x);
        }
    }

    let energy_plot = energy_builder.build().unwrap_or_default();

    (power_plot, energy_plot)
}

fn now_hms() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

fn create_csv_writer() -> Option<csv::Writer<std::fs::File>> {
    let file_name = format!(
        "supercap_log_{}.csv",
        Local::now().format("%Y%m%d_%H%M%S")
    );
    match csv::Writer::from_path(&file_name) {
        Ok(mut writer) => {
            let _ = writer.write_record([
                "time_iso",
                "t_s",
                "chassis_power_w",
                "referee_power_w",
                "referee_power_limit_w",
                "cap_energy",
                "dcdc_on",
                "error",
                "limit_source",
            ]);
            Some(writer)
        }
        Err(err) => {
            error!("CSV 文件创建失败: {err:?}");
            None
        }
    }
}

fn write_csv(writer: &mut Option<csv::Writer<std::fs::File>>, sample: &FeedbackSample) {
    let Some(writer) = writer.as_mut() else {
        return;
    };
    let time_iso = Local::now().to_rfc3339();
    let _ = writer.write_record([
        time_iso,
        format!("{:.4}", sample.ts),
        format!("{:.4}", sample.chassis_power),
        format!("{:.4}", sample.referee_power),
        format!("{:.4}", sample.power_limit),
        format!("{:.2}", sample.cap_energy),
        format!("{}", sample.status.dcdc_on),
        sample.status.error.clone(),
        sample.status.limit_source.clone(),
    ]);
}

fn log_event(log_tx: &Sender<String>, text: impl Into<String>) {
    let _ = log_tx.send(format!("[{}]{}", now_hms(), text.into()));
}

fn pack_control(control: &ControlCommand) -> [u8; 8] {
    let mut data = [0u8; 8];
    let mut byte0 = 0u8;
    if control.enable_dcdc {
        byte0 |= 1 << 0;
    }
    if control.system_restart {
        byte0 |= 1 << 1;
    }
    if control.clear_error {
        byte0 |= 1 << 5;
    }
    if control.enable_active_charging_limit {
        byte0 |= 1 << 6;
    }
    byte0 |= 1 << 7; // use_new_msg

    data[0] = byte0;
    data[1..3].copy_from_slice(&control.referee_power_limit.to_le_bytes());
    data[3..5].copy_from_slice(&control.referee_energy_buffer.to_le_bytes());
    data[5] = control.active_charging_limit_ratio;
    data
}

fn parse_feedback_new(start: Instant, last: Instant, data: &[u8]) -> Option<FeedbackSample> {
    if data.len() < 8 {
        return None;
    }
    let status = data[0];
    let chassis_raw = u16::from_le_bytes([data[1], data[2]]);
    let referee_raw = u16::from_le_bytes([data[3], data[4]]);
    let power_limit = u16::from_le_bytes([data[5], data[6]]) as f64;
    let cap_energy = data[7] as f64 / 250.0 * 100.0;

    let chassis_power = (chassis_raw as f64 - 16384.0) / 64.0;
    let referee_power = (referee_raw as f64 - 16384.0) / 64.0;

    let dcdc_on = (status >> 7) & 1 == 1;
    let error_level = status & 0b11;
    let limit_source = (status >> 2) & 0b11;

    let error = match error_level {
        0 => "无错误",
        1 => "自动恢复",
        2 => "手动恢复",
        3 => "不可恢复",
        _ => "未知",
    };

    let limit_source_text = match limit_source {
        0 => "裁判系统",
        1 => "电容过压",
        2 => "电容低压",
        3 => "电流限制",
        _ => "未知",
    };

    let status_info = StatusInfo {
        dcdc_on,
        error: error.to_string(),
        limit_source: limit_source_text.to_string(),
    };

    let res = FeedbackSample {
        ts: start.elapsed().as_secs_f64(),
        time_diff: last.elapsed().as_secs_f64(),
        chassis_power,
        referee_power,
        power_limit,
        cap_energy,
        status: status_info,
    };
    debug!("解析反馈帧: {:?}", res);

    Some(res)
}

fn slcan_thread(
    flags: Flags,
    sample_tx: Sender<FeedbackSample>,
    log_tx: Sender<String>,
    send_enabled: Arc<AtomicBool>,
    control: Arc<Mutex<ControlCommand>>,
    running: Arc<AtomicBool>,
) {
    let mut port = match serialport::new(&flags.slcan_port, flags.slcan_baud)
        .timeout(Duration::from_millis(20))
        .open()
    {
        Ok(port) => port,
        Err(err) => {
            error!("串口打开失败: {err:?}");
            log_event(&log_tx, "串口打开失败");
            return;
        }
    };

    info!("串口已打开: {}", flags.slcan_port);
    log_event(&log_tx, format!("串口已打开: {}", flags.slcan_port));

    if let Some(cmd) = slcan_bitrate_cmd(flags.can_bitrate) {
        let _ = port.write_all(cmd.as_bytes());
        let _ = port.write_all(b"\r");
        let _ = port.write_all(b"O\r");
        info!("设置 CAN 比特率 {}", flags.can_bitrate);
        log_event(&log_tx, format!("设置 CAN 比特率 {}", flags.can_bitrate));
    } else {
        warn!("不支持的 SLCAN 比特率: {}", flags.can_bitrate);
        log_event(&log_tx, "SLCAN 比特率不支持");
    }

    let start = Instant::now();
    let mut buf = Vec::<u8>::new();
    let mut last_send = Instant::now();
    let mut last_read = Instant::now();
    let mut temp = [0u8; 256];

    loop {
        if !running.load(Ordering::Relaxed) {
            break;
        }
        if send_enabled.load(Ordering::Relaxed)
            && last_send.elapsed() >= Duration::from_millis(100)
        {
            let data = pack_control(&control.lock().unwrap());
            let line = encode_slcan_frame(CAN_ID_HOST_COMMAND, &data);
            if let Err(err) = port.write_all(line.as_bytes()) {
                warn!("SLCAN 发送失败: {err:?}");
            }
            last_send = Instant::now();
        }

        match port.read(&mut temp) {
            Ok(n) if n > 0 => {
                debug!("串口读取 {} 字节", n);
                buf.extend_from_slice(&temp[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b'\r') {
                    let line = buf.drain(..=pos).collect::<Vec<_>>();
                    if let Some(frame) = parse_slcan_line(&line) {
                        if frame.id == CAN_ID_FEEDBACK_NEW && frame.data.len() == 8 {
                            if let Some(sample) = parse_feedback_new(start, last_read, &frame.data) {
                                let _ = sample_tx.send(sample);
                                last_read = Instant::now();
                            }
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => {
                warn!("串口读取失败: {err:?}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn pcan_thread(
    flags: Flags,
    sample_tx: Sender<FeedbackSample>,
    log_tx: Sender<String>,
    send_enabled: Arc<AtomicBool>,
    control: Arc<Mutex<ControlCommand>>,
    running: Arc<AtomicBool>,
) {
    let bus = match parse_usb_bus(&flags.pcan_channel) {
        Some(bus) => bus,
        None => {
            warn!("PCAN 通道参数无效: {}", flags.pcan_channel);
            log_event(&log_tx, "PCAN 通道参数无效");
            return;
        }
    };
    let baud = map_pcan_baud(flags.can_bitrate).unwrap_or(Baudrate::Baud1M);

    let socket = match UsbCanSocket::open(bus, baud) {
        Ok(socket) => socket,
        Err(err) => {
            error!("PCAN 打开失败: {err:?}");
            log_event(&log_tx, "PCAN 打开失败");
            return;
        }
    };

    info!("PCAN 已打开: {}", flags.pcan_channel);
    log_event(&log_tx, format!("PCAN 已打开: {}", flags.pcan_channel));

    let start = Instant::now();
    let mut last_send = Instant::now();
    let mut last_read = Instant::now();

    loop {

        if !running.load(Ordering::Relaxed) {
            break;
        }
        if send_enabled.load(Ordering::Relaxed)
            && last_send.elapsed() >= Duration::from_millis(100)
        {
            let data = pack_control(&control.lock().unwrap());
            if let Ok(frame) = CanFrame::new(CAN_ID_HOST_COMMAND, MessageType::Standard, &data) {
                if let Err(err) = socket.send(frame) {
                    warn!("PCAN 发送失败: {err:?}");
                }
            }
            last_send = Instant::now();
        }

        match socket.recv() {
            Ok((msg, _timestamp)) => {
                if msg.can_id() == CAN_ID_FEEDBACK_NEW && msg.dlc() == 8 {
                    if let Some(sample) = parse_feedback_new(start, last_read, msg.data()) {
                        let _ = sample_tx.send(sample);
                        last_read = Instant::now();
                    }
                }
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn udp_thread(
    flags: Flags,
    sample_tx: Sender<FeedbackSample>,
    log_tx: Sender<String>,
    running: Arc<AtomicBool>,
) {
    let socket = match UdpSocket::bind(&flags.udp_bind) {
        Ok(socket) => socket,
        Err(err) => {
            error!("UDP 绑定失败: {err:?}");
            log_event(&log_tx, "UDP 绑定失败");
            return;
        }
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    info!("UDP 已监听: {}", flags.udp_bind);
    log_event(&log_tx, format!("UDP 已监听: {}", flags.udp_bind));

    let start = Instant::now();
    let mut last_read = Instant::now();
    let mut buf = [0u8; 512];
    loop {
        if !running.load(Ordering::Relaxed) {
            break;
        }
        match socket.recv_from(&mut buf) {
            Ok((n, _)) => {
                let payload = &buf[..n];
                if payload.starts_with(b"t") || payload.starts_with(b"T") {
                    if let Some(frame) = parse_slcan_line(payload) {
                        if frame.id == CAN_ID_FEEDBACK_NEW && frame.data.len() == 8 {
                            if let Some(sample) = parse_feedback_new(start, last_read, &frame.data) {
                                let _ = sample_tx.send(sample);
                                last_read = Instant::now(); 
                            }
                        }
                    }
                } else if payload.len() >= 8 {
                    if let Some(sample) = parse_feedback_new(start, last_read, payload) {
                        let _ = sample_tx.send(sample);
                        last_read = Instant::now();
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => {
                warn!("UDP 接收失败: {err:?}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

struct SlcanFrame {
    id: u32,
    data: Vec<u8>,
}

fn parse_slcan_line(line: &[u8]) -> Option<SlcanFrame> {
    let s = String::from_utf8_lossy(line).trim().to_string();
    let mut chars = s.chars();
    let kind = chars.next()?;
    match kind {
        't' => {
            let id_str: String = chars.by_ref().take(3).collect();
            let dlc_str: String = chars.by_ref().take(1).collect();
            let id = u32::from_str_radix(&id_str, 16).ok()?;
            let dlc = u8::from_str_radix(&dlc_str, 16).ok()? as usize;
            let mut data = Vec::with_capacity(dlc);
            for _ in 0..dlc {
                let hi = chars.next()?;
                let lo = chars.next()?;
                let byte = u8::from_str_radix(&format!("{}{}", hi, lo), 16).ok()?;
                data.push(byte);
            }
            Some(SlcanFrame { id, data })
        }
        'T' => {
            let id_str: String = chars.by_ref().take(8).collect();
            let dlc_str: String = chars.by_ref().take(1).collect();
            let id = u32::from_str_radix(&id_str, 16).ok()?;
            let dlc = u8::from_str_radix(&dlc_str, 16).ok()? as usize;
            let mut data = Vec::with_capacity(dlc);
            for _ in 0..dlc {
                let hi = chars.next()?;
                let lo = chars.next()?;
                let byte = u8::from_str_radix(&format!("{}{}", hi, lo), 16).ok()?;
                data.push(byte);
            }
            Some(SlcanFrame { id, data })
        }
        _ => None,
    }
}

fn encode_slcan_frame(id: u32, data: &[u8]) -> String {
    let mut out = format!("t{:03X}{:X}", id, data.len());
    for b in data {
        out.push_str(&format!("{:02X}", b));
    }
    out.push('\r');
    out
}

fn slcan_bitrate_cmd(bitrate: u32) -> Option<&'static str> {
    match bitrate {
        10_000 => Some("S0"),
        20_000 => Some("S1"),
        50_000 => Some("S2"),
        100_000 => Some("S3"),
        125_000 => Some("S4"),
        250_000 => Some("S5"),
        500_000 => Some("S6"),
        800_000 => Some("S7"),
        1_000_000 => Some("S8"),
        _ => None,
    }
}

fn parse_usb_bus(value: &str) -> Option<UsbBus> {
    match value.to_ascii_lowercase().as_str() {
        "usb1" => Some(UsbBus::USB1),
        "usb2" => Some(UsbBus::USB2),
        "usb3" => Some(UsbBus::USB3),
        "usb4" => Some(UsbBus::USB4),
        "usb5" => Some(UsbBus::USB5),
        "usb6" => Some(UsbBus::USB6),
        "usb7" => Some(UsbBus::USB7),
        "usb8" => Some(UsbBus::USB8),
        "usb9" => Some(UsbBus::USB9),
        "usb10" => Some(UsbBus::USB10),
        "usb11" => Some(UsbBus::USB11),
        "usb12" => Some(UsbBus::USB12),
        "usb13" => Some(UsbBus::USB13),
        "usb14" => Some(UsbBus::USB14),
        "usb15" => Some(UsbBus::USB15),
        "usb16" => Some(UsbBus::USB16),
        _ => None,
    }
}

fn map_pcan_baud(bitrate: u32) -> Option<Baudrate> {
    match bitrate {
        1_000_000 => Some(Baudrate::Baud1M),
        800_000 => Some(Baudrate::Baud800K),
        500_000 => Some(Baudrate::Baud500K),
        250_000 => Some(Baudrate::Baud250K),
        125_000 => Some(Baudrate::Baud125K),
        100_000 => Some(Baudrate::Baud100K),
        50_000 => Some(Baudrate::Baud50K),
        20_000 => Some(Baudrate::Baud20K),
        10_000 => Some(Baudrate::Baud10K),
        _ => None,
    }
}

fn scan_slcan_ports() -> Vec<String> {
    match serialport::available_ports() {
        Ok(ports) => ports.into_iter().map(|p| p.port_name).collect(),
        Err(err) => {
            warn!("串口扫描失败: {err:?}");
            Vec::new()
        }
    }
}


