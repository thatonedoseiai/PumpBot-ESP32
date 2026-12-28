#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

use global_settings::{
    Theme,
    rgb::RGB,
    rgb,
    lang::Lang,
    ledmode::LedMode,
    PB_GLOBAL_SETTINGS
};
use embassy_executor::Spawner;
use embassy_sync::{
    channel::{Channel, Sender, Receiver},
    watch::{Watch, Sender as WSender, Receiver as WReceiver},
    pubsub::{PubSubChannel, Subscriber, Publisher, Error as PSError, WaitResult},
    blocking_mutex::raw::CriticalSectionRawMutex,
};
use embassy_net::Stack;
use picoserve::{AppBuilder, AppRouter, make_static, routing::{get, post}, response::IntoResponse, Config, Router, Timeouts};
use littlefs2::fs::{Filesystem};
use littlefs2::path;
use littlefs2::path::Path;
use flash_storage::PbFlashStorage;
use alloc::sync::Arc;
use alloc::string::String;
use alloc::format;
use picoserve::response::{Response, StatusCode};
use core::fmt;
use alloc::vec::Vec;
use core::num::ParseIntError;

#[derive(Debug)]
pub enum AppError {
    Utf8Error,
    FilesystemError,
    PubSubChannelError(PSError),
}

impl core::error::Error for AppError {}
impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Utf8Error => write!(f, "[AppError::Utf8Error]"),
            AppError::FilesystemError => write!(f, "[AppError::FilesystemError]"),
            AppError::PubSubChannelError(e) => write!(f, "[AppError::PubSubChannelError({:?})]", e),
        }
    }
}

impl From<PSError> for AppError {
    fn from(val: PSError) -> AppError {
        AppError::PubSubChannelError(val)
    }
}

#[derive(Debug, serde::Deserialize)]
struct ConfigForm {
    ws: u8,
    wp: String,
    t: u8,
    tc: String,
    b: u8,
    rb: u8,
    rs: u8,
    rm: u8,
    rc: String,
    rc2: String,
    p: u8,
    l: u8,
}

impl TryFrom<ConfigForm> for ConfigChange {
    type Error = ParseIntError;
    fn try_from(cf: ConfigForm) -> Result<ConfigChange, ParseIntError> {
        Ok(ConfigChange {
            wifi_selection: if cf.ws > 0 { Some(cf.ws - 1) } else { None },
            wifi_pass: cf.wp,
            theme: match cf.t {
                0 => Theme::Dark,
                1 => Theme::Light,
                2 => Theme::Custom(todo!("add RGB parsing here")),
                _ => Theme::Dark,
            },
            screen_brightness: cf.b,
            led_brightness: cf.rb,
            led_speed: cf.rs,
            led_mode: match cf.rm {
                0 => LedMode::Off,
                1 => LedMode::Solid(RGB::from_hex_string(&cf.rc)?),
                2 => LedMode::Fade(RGB::from_hex_string(&cf.rc)?, RGB::from_hex_string(&cf.rc2)?),
                3 => LedMode::Rainbow,
                _ => LedMode::Off,
            },
            _pressure_units: cf.p,
            lang: Lang::from(cf.l),
        })
    }
}

impl From<ConfigChange> for ConfigForm {
    fn from(cc: ConfigChange) -> ConfigForm {
        let (t, theme_col) = match cc.theme {
            Theme::Dark => (0, rgb![0]),
            Theme::Light => (1, rgb![255]),
            Theme::Custom(c) => (2, c),
        };
        let (rm, led_col_1, led_col_2) = match cc.led_mode {
            LedMode::Off => (0, rgb![0], rgb![0]),
            LedMode::Solid(a) => (1, a, rgb![0]),
            LedMode::Fade(a, b) => (2, a, b),
            LedMode::Rainbow => (3, rgb![0], rgb![0]),
        };
        ConfigForm {
            ws: if let Some(k) = cc.wifi_selection { k+1 } else { 0 },
            wp: cc.wifi_pass,
            t,
            tc: theme_col.to_hex_string(),
            b: cc.screen_brightness,
            rb: cc.led_brightness,
            rs: cc.led_speed,
            rm,
            rc: led_col_1.to_hex_string(),
            rc2: led_col_2.to_hex_string(),
            p: cc._pressure_units,
            l: cc.lang.into(),
        }
    }
}

struct AppProps {
    fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>,
}

impl AppProps {
    async fn root_handler(g: Arc<Filesystem<'static, PbFlashStorage<'static>>>) -> impl IntoResponse {
        // let g = Arc::clone(&index_get);
        let k: Result<String, AppError> = (|index_get: Arc<Filesystem<'static, PbFlashStorage<'static>>>| {
            let bytes = index_get.read::<8196>(INDEX_HTML_PATH).map_err(|_| AppError::FilesystemError)?;
            let decoded = str::from_utf8(&bytes).map_err(|_| AppError::Utf8Error)?;
            Ok(String::from(decoded))
        })(g);
        let html = k.unwrap_or_else(|e| String::from(format!("<body><p>Http server error: GET / {:?}</p></body>", e)));
        Response::ok(html).with_content_type("text/html; charset=utf-8")
    }

    async fn get_language_handler() -> impl IntoResponse {
        let lang = PB_GLOBAL_SETTINGS.read().await.lang;
        Response::ok(format!("{}", Into::<u8>::into(lang))).with_content_type("text/plain; charset=utf-8")
    }

    async fn get_wifis() -> impl IntoResponse {
        CONFIG_CHANGE_CHANNEL.send(HttpRequest::GetWifis).await;
        let mut rec = WIFI_NAMES.receiver().expect("failed to create watch receiver to get current wifis!");
        let mut wifis = rec.changed().await;
        wifis.insert(0, String::from("no wifi"));
        Response::ok(wifis.join(",")).with_content_type("text/plain; charset=utf8")
    }

    async fn get_settings() -> impl IntoResponse {
        CONFIG_CHANGE_CHANNEL.send(HttpRequest::GetConfig).await;
        // let self.commands.next_message().await
        let mut rec = CURRENT_CONFIG.receiver().expect("failed to create watch receiver to get current settings!");
        let new_conf: ConfigForm = rec.changed().await.into();

        Response::ok(format!(
                "{},{},{},{},{},{},{},{},{},{},{},{}", 
                    new_conf.ws,
                    new_conf.wp,
                    new_conf.t,
                    new_conf.tc,
                    new_conf.b,
                    new_conf.rb,
                    new_conf.rs,
                    new_conf.rm,
                    new_conf.rc,
                    new_conf.rc2,
                    new_conf.p,
                    new_conf.l,
                ))
            .with_content_type("text/plain; charset=utf8")
    }

    async fn set_settings(c: ConfigForm) -> impl IntoResponse {
        log::error!("RECEIVED FROM HTTP: {:?}", c);
        let config_parsed = c.try_into().expect("could not parse post request!");
        CONFIG_CHANGE_CHANNEL.send(HttpRequest::ChangeConfig(config_parsed)).await;
        log::info!("CONFIG CHANGE COMPLETE");
        Response::ok("config changed.").with_content_type("text/plain; charset=utf8")
    }
}

const INDEX_HTML_PATH: &Path = path!("/index.html");
impl AppBuilder for AppProps {
    type PathRouter = impl picoserve::routing::PathRouter;

    fn build_app(self) -> picoserve::Router<Self::PathRouter> {
        let index_get = self.fs.clone();

        picoserve::Router::new()
            .route("/", get(async move || { Self::root_handler(Arc::clone(&index_get)).await }))
            .route("/get_language", get(Self::get_language_handler))
            .route("/get_wifi", get(async move || { Self::get_wifis().await }))
            .route("/get_settings", get(async move || { Self::get_settings().await }))
            .route("/set_settings", post(async move |picoserve::extract::Form(e)| { Self::set_settings(e).await }))
    }
}

static CONFIG: picoserve::Config = Config {
    timeouts: Timeouts {
        start_read_request: embassy_time::Duration::from_secs(10),
        persistent_start_read_request: embassy_time::Duration::from_secs(10),
        read_request: embassy_time::Duration::from_secs(10),
        write: embassy_time::Duration::from_secs(10),
    },
    ..Config::const_default()
}.keep_connection_alive();

#[derive(Debug, PartialEq, Clone)]
pub enum HttpCommand {
    Start(ConfigChange),
    Stop,
    Wifis(Vec<String>), // TODO: make this a list of all the endpoints
    Config(ConfigChange),
}

pub enum HttpRequest {
    ChangeConfig(ConfigChange),
    GetConfig,
    GetWifis,
}

const WEB_TASK_POOL_SIZE: usize = 4;
#[embassy_executor::task(pool_size = WEB_TASK_POOL_SIZE)]
async fn http_server_task(
    task_id: usize,
    netstack: Stack<'static>,
    fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>) -> ! {
    let mut listener = STATUS_WATCH.receiver().expect("failed to create http watch listener");
    let app = AppProps { fs }.build_app();
    log::info!("STARTING SERVER TASK #{}", task_id);

    loop {
        let cmd = listener.changed().await;
        match cmd {
            true => {
                run_server(task_id, netstack, &app,
                    async {
                    loop {
                        if listener.changed().await == false { break; }
                    }
                }).await;
            },
            _ => {}
        }
    }
}

// const WEB_TASK_POOL_SIZE: usize = 2;
// #[embassy_executor::task(pool_size = WEB_TASK_POOL_SIZE)]
async fn run_server<ShutdownCondition: Future>(
    task_id: usize,
    stack: Stack<'static>,
    app: &Router<<AppProps as AppBuilder>::PathRouter>,
    shutdown_condition: ShutdownCondition,
) -> () {
    let port = 80;
    let mut tcp_rx_buffer = [0; 1024];
    let mut tcp_tx_buffer = [0; 1024];
    let mut http_buffer = [0; 2048];
    let shutdown_timeout = embassy_time::Duration::from_secs(1);

    picoserve::Server::new(app, &CONFIG, &mut http_buffer)
        .with_graceful_shutdown(shutdown_condition, shutdown_timeout)
        .listen_and_serve(task_id, stack, port, &mut tcp_rx_buffer, &mut tcp_tx_buffer)
        .await;
}

#[derive(Clone, PartialEq, Debug)]
pub struct ConfigChange {
    pub wifi_selection: Option<u8>,
    pub wifi_pass: String,
    pub theme: Theme,
    pub screen_brightness: u8,
    pub led_brightness: u8,
    pub led_speed: u8,
    pub led_mode: LedMode,
    pub _pressure_units: u8,
    pub lang: Lang,
}

pub struct HttpServer;

// 4 subs, 1 pub
static STATUS_WATCH: Watch<CriticalSectionRawMutex, bool, WEB_TASK_POOL_SIZE> = Watch::new();
// static COMMAND_CHANNEL: PubSubChannel<CriticalSectionRawMutex, HttpCommand, 8, WEB_TASK_POOL_SIZE, 1> = PubSubChannel::new();
static CONFIG_CHANGE_CHANNEL: Channel<CriticalSectionRawMutex, HttpRequest, 2> = Channel::new();
static CURRENT_CONFIG: Watch<CriticalSectionRawMutex, ConfigChange, WEB_TASK_POOL_SIZE> = Watch::new();
static WIFI_NAMES: Watch<CriticalSectionRawMutex, Vec<String>, WEB_TASK_POOL_SIZE> = Watch::new();
impl HttpServer {
    pub fn new(spawner: Spawner, stack: Stack<'static>, fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>) -> Result<Self, AppError> {
        for task_num in 0..WEB_TASK_POOL_SIZE {
            log::info!("task {}", task_num);
            spawner.spawn(http_server_task(task_num, stack, fs.clone()).expect("task spawn failed"));
        }
        Ok(HttpServer)
    }

    pub async fn start(&self, cf: ConfigChange) -> Result<(), AppError> {
        // COMMAND_CHANNEL.publisher()?.publish(HttpCommand::Start(cf)).await;
        STATUS_WATCH.sender().send(true);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), AppError> {
        // COMMAND_CHANNEL.publisher()?.publish(HttpCommand::Stop).await;
        STATUS_WATCH.sender().send(false);
        Ok(())
    }

    pub async fn receive(&self) -> HttpRequest {
        CONFIG_CHANGE_CHANNEL.receive().await
    }

    pub fn report_config(&self, conf: ConfigChange) {
        CURRENT_CONFIG.sender().send(conf);
    }

    pub fn report_wifi_names(&self, v: Vec<String>) {
        WIFI_NAMES.sender().send(v);
    }
}
