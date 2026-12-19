#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

use global_settings::lang::Lang;
use embassy_executor::Spawner;
use embassy_sync::{
    channel::{Channel, Sender, Receiver},
    blocking_mutex::raw::CriticalSectionRawMutex,
};
use embassy_net::Stack;
use picoserve::{AppBuilder, AppRouter, make_static, routing::get};
use littlefs2::fs::{Filesystem};
use littlefs2::path;
use littlefs2::path::Path;
use flash_storage::PbFlashStorage;
use alloc::sync::Arc;
use alloc::string::String;
use alloc::format;
use picoserve::response::{Response, StatusCode};

#[derive(Debug)]
enum AppError {
    Utf8Error,
    FilesystemError,
}

struct AppProps {
    fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>,
}

const INDEX_HTML_PATH: &Path = path!("/index.html");
impl AppBuilder for AppProps {
    type PathRouter = impl picoserve::routing::PathRouter;

    fn build_app(self) -> picoserve::Router<Self::PathRouter> {
        let index_get = self.fs.clone();
        picoserve::Router::new().route("/", get(async move || { 
            let g = Arc::clone(&index_get);
            let k: Result<String, AppError> = (|index_get: Arc<Filesystem<'static, PbFlashStorage<'static>>>| {
                let bytes = index_get.read::<8196>(INDEX_HTML_PATH).map_err(|_| AppError::FilesystemError)?;
                let decoded = str::from_utf8(&bytes).map_err(|_| AppError::Utf8Error)?;
                Ok(String::from(decoded))
            })(g);
            let html = k.unwrap_or_else(|e| String::from(format!("<body><p>Http server error: GET / {:?}</p></body>", e)));
            Response::new(StatusCode::OK, html).with_content_type("text/html; charset=utf-8")
        }))
    }
}

static CONFIG: picoserve::Config = picoserve::Config::const_default().keep_connection_alive();

#[derive(Debug, PartialEq)]
pub enum HttpCommand {
    Start,
    Stop,
}

#[embassy_executor::task]
async fn http_server_task(
    task_id: usize,
    commands: Receiver<'static, CriticalSectionRawMutex, HttpCommand, 2>,
    response: Receiver<'static, CriticalSectionRawMutex, ConfigChange, 2>,
    netstack: Stack<'static>,
    fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>) -> ! {
    loop {
        let cmd = commands.receive().await;
        match cmd {
            HttpCommand::Start => {
                run_server(task_id, netstack, fs.clone(),
                    async {
                    loop {
                        if commands.receive().await == HttpCommand::Stop { break; }
                    }
                }).await;
            },
            HttpCommand::Stop => {},
        }
    }
}

// const WEB_TASK_POOL_SIZE: usize = 2;
// #[embassy_executor::task(pool_size = WEB_TASK_POOL_SIZE)]
async fn run_server<ShutdownCondition: Future>(
    task_id: usize,
    stack: Stack<'static>,
    fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>,
    shutdown_condition: ShutdownCondition,
) -> () {
    let port = 80;
    let mut tcp_rx_buffer = [0; 1024];
    let mut tcp_tx_buffer = [0; 1024];
    let mut http_buffer = [0; 2048];
    let shutdown_timeout = embassy_time::Duration::from_secs(1);
    let app = AppProps { fs }.build_app();

    picoserve::Server::new(&app, &CONFIG, &mut http_buffer)
        .with_graceful_shutdown(shutdown_condition, shutdown_timeout)
        .listen_and_serve(task_id, stack, port, &mut tcp_rx_buffer, &mut tcp_tx_buffer)
        .await;
}

pub struct ConfigChange {
    lang: Lang,
}

pub struct HttpServer;

static COMMAND_CHANNEL: Channel<CriticalSectionRawMutex, HttpCommand, 2> = Channel::new();
static CONFIG_CHANGE_CHANNEL: Channel<CriticalSectionRawMutex, ConfigChange, 2> = Channel::new();
impl HttpServer {
    pub fn new(spawner: Spawner, stack: Stack<'static>, fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>) -> Self {
        spawner.spawn(http_server_task(0, COMMAND_CHANNEL.receiver(), CONFIG_CHANGE_CHANNEL.receiver(), stack, fs).expect("task spawn failed"));
        HttpServer
    }

    pub async fn start(&self) {
        COMMAND_CHANNEL.send(HttpCommand::Start).await;
    }

    pub async fn stop(&self) {
        COMMAND_CHANNEL.send(HttpCommand::Stop).await;
    }

    pub async fn receive(&self) -> ConfigChange {
        CONFIG_CHANGE_CHANNEL.receive().await
    }

    // only one web task
    pub async fn start_server<F: Future>(
        stack: Stack<'static>,
        fs: Arc<Filesystem<'static, PbFlashStorage<'static>>>,
        shutdown_condition: F,
        ) {
        run_server(0, stack, fs, shutdown_condition).await;
    }
}
