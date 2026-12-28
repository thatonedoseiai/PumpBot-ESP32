//! This module defines the functionality that uses the ESP32 radio.
//!
//! This includes connecting and disconnecting from Wifi, any BLE stuff, or even the HTTP server.
//! Server logic DOES NOT GO HERE. 
#![no_std]
#![no_main]
// #![feature(str_split_remainder)]

mod wget;

extern crate alloc;

// mod http_server;

// use esp_idf_svc::{
//     hal::modem::WifiModemPeripheral,
//     eventloop::EspSystemEventLoop,
//     nvs::EspDefaultNvsPartition,
//     sys::EspError,
//     wifi::{AuthMethod, BlockingWifi, ClientConfiguration, EspWifi, AccessPointInfo},
//     wifi,
// };

use embassy_executor::Spawner;
use embassy_net::{Config as EConfig, StackResources, DhcpConfig, Stack, Runner, Ipv4Cidr, StaticConfigV4, ConfigV4};
use embassy_sync::signal::Signal;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_futures::select::{select, Either};
use core::net::Ipv4Addr;
// use static_cell::make_static;
// use embassy_futures::block_on;
use esp_radio::wifi::{ControllerConfig, WifiController, Config, ap::{AccessPointConfig}, sta::{StationConfig, ConnectedInfo}, AuthenticationMethod, WifiError, Interface, ap::AccessPointInfo, scan::{ScanConfig, ScanTypeConfig}};
use esp_hal::rng::Rng;
use esp_hal::peripherals::WIFI;
use esp_hal::efuse::{interface_mac_address, InterfaceMacAddress};
// pub use crate::http_server::{PbHttpServer, PbHttpServerError};
use log::{info, warn};
use alloc::string::{ToString, String};
use alloc::vec::Vec;
use alloc::format;
use core::cell::{RefCell, Ref};
use core::str::FromStr;
use alloc::rc::Rc;
use esp_hal::time::Duration;
use wget::wget;
use embedded_io_async::ErrorKind;
// use std::cell::RefCell;

// When you are okay with using a nightly compiler it's better to use https://docs.rs/static_cell/2.1.0/static_cell/macro.make_static.html
macro_rules! mk_static {
    ($t:ty,$val:expr) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        #[deny(unused_attributes)]
        let x = STATIC_CELL.uninit().write(($val));
        x
    }};
}

#[derive(PartialEq)]
pub enum WifiStatus {
    Connected(ConnectedInfo),
    Disconnected,
}

#[derive(PartialEq)]
pub enum WifiMode {
    AccessPointStation,
    Station,
}

#[derive(Clone)]
enum DhcpCmd {
    On,
    Off,
}

/// Represents the state of the ESP32 radio. Currently only supports blocking wifi modes.
pub struct PbWifi<'a> {
    // wifi_mod: BlockingWifi<EspWifi<'a>>, // NOTE: Does this need to be blocking? Might need interior mutability
    // http_config: server::Configuration,
    wifi_mod: WifiController<'a>,
    pub netstack: Stack<'a>, // Runner<'a, Interface<'a>>,
    pub apstack: Stack<'a>,
    pub status: WifiStatus,
    mode: WifiMode,
    station_config: StationConfig,
    ap_cache: Rc<RefCell<Vec<AccessPointInfo>>>,
    hostname: String,
}

static DHCP_CMDS: Signal<CriticalSectionRawMutex, DhcpCmd> = Signal::new();

impl<'a> PbWifi<'a> {
    /// Turn on the radio and initialize it to a blank state.
    /// We require the modem peripheral, the event loop and default partition for the board to
    /// initialize the wifi radio to the right state.
    // pub fn new<M: WifiModemPeripheral + 'a>(modem: M, sys_loop: EspSystemEventLoop, nvs: EspDefaultNvsPartition) -> Result<Self, EspError> {
        // let wifi_mod = BlockingWifi::wrap(
        //     EspWifi::new(modem, sys_loop.clone(), Some(nvs))?, 
        //     sys_loop)?;
    fn ap_config() -> AccessPointConfig {
        AccessPointConfig::default()
                .with_ssid(Self::SSID_NAME)
    }

    pub fn new(spawner: Spawner, wifi: WIFI<'a>) -> Result<Self, WifiError> {
        let wifi_mod = WifiController::new(wifi, ControllerConfig::default())?;

        let name = String::from("PB-") + &format!("{}", interface_mac_address(InterfaceMacAddress::Station))[9..];
        let dhcpv4_config = EConfig::dhcpv4(Self::sta_econfig(&name)?);
        let rng = Rng::new();
        let seed = (rng.random() as u64) << 32 | rng.random() as u64;

        let ap_config = StaticConfigV4 {
            address: Ipv4Cidr::new(Self::PB_AP_IP, 24),
            gateway: Some(Self::PB_AP_IP),
            dns_servers: Default::default(),
        };

        let (netstack, runner) = embassy_net::new(Interface::station(), dhcpv4_config, mk_static!(StackResources<12>, StackResources::<12>::new()), seed);
        let (apstack, runner_ap) = embassy_net::new(Interface::access_point(), EConfig::ipv4_static(ap_config), mk_static!(StackResources<10>, StackResources::<10>::new()), seed);

        spawner.spawn(run_netstack(runner).unwrap());
        spawner.spawn(run_apstack(runner_ap).unwrap());
        spawner.spawn(run_dhcp(apstack).unwrap());

        Ok(PbWifi {
            wifi_mod,
            netstack,
            apstack,
            status: WifiStatus::Disconnected,
            mode: WifiMode::Station,
            station_config: StationConfig::default(),
            ap_cache: Rc::new(RefCell::new(Vec::new())),
            hostname: name,
        })
    }

    fn sta_econfig(name: &str) -> Result<DhcpConfig, WifiError> {
        let mut dhcp_config = DhcpConfig::default();
        dhcp_config.hostname = Some(heapless::String::<32>::from_str(name).map_err(|_| WifiError::InvalidArguments)?);
        log::info!("setting hostname to {:?}", dhcp_config.hostname);

        Ok(dhcp_config)
    }

    const PB_AP_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const SSID_NAME: &'static str = "pb_config_wifi";
    pub async fn open_ap(&mut self) -> Result<(), WifiError> {
        if self.mode == WifiMode::AccessPointStation {
            return Ok(());
        }
        let a = Config::AccessPointStation(
            self.station_config.clone(),
            Self::ap_config());
        self.wifi_mod.set_config(&a)?;
        self.mode = WifiMode::AccessPointStation;
        if let WifiStatus::Connected(_) = self.status {
            // need to reconnect
            self.wifi_mod.connect_async().await?;
            self.netstack.wait_link_up().await;
            self.netstack.wait_config_up().await;
            if let Some(config) = self.netstack.config_v4() {
                match config.gateway {
                    Some(k) => info!("Wifi netif up at IP {} gw {}", config.address, k),
                    None => info!("Wifi netif up at IP {} with no gateway!", config.address),
                }
            }
        }
        DHCP_CMDS.signal(DhcpCmd::On);

        self.apstack.wait_config_up().await;

        log::info!("STACK CONFIG: {:?}", self.netstack.config_v4());

        Ok(())
    }

    pub async fn close_ap(&mut self) -> Result<(), WifiError> {
        self.wifi_mod.set_config(&Config::Station(self.station_config.clone()))?;
        self.mode = WifiMode::Station;
        if let WifiStatus::Connected(_) = self.status {
            self.wifi_mod.connect_async().await?;
            self.netstack.wait_link_up().await;
            self.netstack.wait_config_up().await;
            if let Some(config) = self.netstack.config_v4() {
                match config.gateway {
                    Some(k) => info!("Wifi netif up at IP {} gw {}", config.address, k),
                    None => info!("Wifi netif up at IP {} with no gateway!", config.address),
                }
            }
        }
        DHCP_CMDS.signal(DhcpCmd::Off);
        Ok(())
    }

    /// Connect the ESP radio to an existing wifi network. The network name is given by `ssid` and
    /// the password is given by `pass`. Currently does not support different authentication
    /// methods.
    pub async fn connect(&mut self, ap: &AccessPointInfo, pass: &str) -> Result<(), WifiError> {
        info!("Attempting to connect to {} with password {}.", &ap.ssid.as_str(), &pass);

        let wifi_configuration = if ap.auth_method.unwrap_or(AuthenticationMethod::None) == AuthenticationMethod::None {
            warn!("ignoring password because there is no auth method");
            StationConfig::default()
                .with_ssid(ap.ssid)
                .with_auth_method(AuthenticationMethod::None)
        } else {
            StationConfig::default()
                .with_ssid(ap.ssid)
                .with_password(pass.to_string())
                .with_auth_method(ap.auth_method.unwrap_or(AuthenticationMethod::None))
        };

        let new_config = match self.mode {
            WifiMode::Station => {
                Config::Station(wifi_configuration.clone())
            },
            WifiMode::AccessPointStation => {
                Config::AccessPointStation(wifi_configuration.clone(), Self::ap_config())
            },
        };
        self.wifi_mod.set_config(&new_config)?;
        info!("running connection...");
        self.status = WifiStatus::Connected(self.wifi_mod.connect_async().await?);
        self.station_config = wifi_configuration;
        info!("connect_async connected!");

        self.netstack.wait_link_up().await;

        self.netstack.wait_config_up().await;
        if let Some(config) = self.netstack.config_v4() {
            match config.gateway {
                Some(k) => info!("Wifi netif up at IP {} gw {}", config.address, k),
                None => info!("Wifi netif up at IP {} with no gateway!", config.address),
            }
        }

        Ok(())
    }

    pub async fn wait_for_connected_ap(&self) {
        let ev = self.wifi_mod.wait_for_access_point_connected_event_async().await;
        match ev {
            Ok(esp_radio::wifi::ap::EventInfo::Connected(info)) => {
                log::info!("Station connected: {:?}", info);
            }
            Ok(esp_radio::wifi::ap::EventInfo::Disconnected(info)) => {
                log::info!("Station disconnected: {:?}", info);
            }
            e => {
                log::info!("other info: {:?}", e);
            },
        }
    }

    pub async fn disconnect(&mut self) -> Result<(), WifiError> {
        if self.status == WifiStatus::Disconnected {
            return Ok(())
        }
        self.wifi_mod.disconnect_async().await?;
        self.status = WifiStatus::Disconnected;
        self.station_config = StationConfig::default();
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        match self.status {
            WifiStatus::Connected(_) => true,
            WifiStatus::Disconnected => false,
        }
    }

    pub fn get_wifis(&self) -> Ref<'_, Vec<AccessPointInfo>> {
        self.ap_cache.borrow()
        // Ok(self.wifi_mod.scan_n::<10>()?.0.to_vec())
    }

    pub fn get_hostname(&self) -> &str {
        &self.hostname
    }

    pub async fn scan(&mut self) -> Result<(), WifiError> {
        let scan_config = ScanConfig::default()
            .with_max(10)
            .with_scan_type(ScanTypeConfig::Active {
                min: Duration::from_millis(10), 
                max: Duration::from_millis(300)
            });
        let scan_result = self.wifi_mod.scan_async(&scan_config).await?;
        if !scan_result.is_empty() {
            self.ap_cache.replace(scan_result);
        }
        Ok(())
    }

    pub async fn wget(&self, url: &str) -> anyhow::Result<String> {
        if let WifiStatus::Connected(_) = self.status {
            Ok(wget(self.netstack, url).await?)
        } else {
            Err(reqwless::Error::Network(ErrorKind::NotConnected).into())
        }
    }
}

#[embassy_executor::task]
async fn run_netstack(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

#[embassy_executor::task]
async fn run_apstack(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

#[embassy_executor::task]
async fn run_dhcp(stack: Stack<'static>) {
    use core::net::{Ipv4Addr, SocketAddrV4};

    use edge_dhcp::{
        io::{self, DEFAULT_SERVER_PORT},
        server::{Server, ServerOptions},
    };
    use edge_nal::UdpBind;
    use edge_nal_embassy::{Udp, UdpBuffers};

    let mut run_dhcp = false;
    // let ip = Ipv4Addr::from_str(PB_AP_IP).expect("dhcp task failed to parse gw ip");
    let ip = PbWifi::PB_AP_IP;

    let mut buf = [0u8; 1500];

    let mut gw_buf = [Ipv4Addr::UNSPECIFIED];

    let buffers = UdpBuffers::<3, 1024, 1024, 10>::new();
    let unbound_socket = Udp::new(stack, &buffers);
    let mut bound_socket = unbound_socket
        .bind(core::net::SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            DEFAULT_SERVER_PORT,
        )))
        .await
        .unwrap();

    loop {
        let res = select(DHCP_CMDS.wait(), async {
            if run_dhcp {
                log::info!("running dhcp_server");
                // dhcp_server.run(stack).await
                // dhcp_server.lease_one(&mut socket).await;
                let e = io::server::run(
                    &mut Server::<_, 64>::new_with_et(ip),
                    &ServerOptions::new(ip, Some(&mut gw_buf)),
                    &mut bound_socket,
                    &mut buf,
                )
                .await
                .inspect_err(|e| log::warn!("DHCP server error: {e:?}"));
                e
            } else {
                core::future::pending().await
            }
        }).await;
        match res {
            Either::First(DhcpCmd::On) => {
                run_dhcp = true;
                log::info!("STARTING DHCP");
            },
            Either::First(DhcpCmd::Off) => {
                run_dhcp = false;
                log::info!("STOPPING DHCP");
            },
            Either::Second(e) => {
                log::info!("DHCP RECEIVED: {:?}", e);
            },
        }
    }
}
