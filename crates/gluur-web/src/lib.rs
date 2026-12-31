//! The web role: the only part of Gluur that talks to the network.
//!
//! It has no rights to any hardware. The video and input roles are reached through sockets that the starting process hands over,
//! and they check everything this role asks.

mod acme;
mod agent;
mod auth;
mod cert;
mod codes;
mod crowd;
mod files;
mod hostname;
mod http;
mod hub;
mod hybrid;
pub mod import;
mod jpeg;
mod keys;
mod known;
mod layouts;
mod live;
mod look;
mod mcp;
mod media;
mod network;
mod panel;
mod passkey;
mod quality;
mod redirect;
mod rights;
mod send;
mod still;
mod system;
mod typing;
mod update;
mod usb_speed;
mod wiggle;

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::sync::Arc;

use gluur_core::board::OpenPacketCrypto;
use gluur_core::handoff::{self, ToRole};
use socket2::{Domain, Socket, Type};
use tokio::io::Interest;
use tokio::net::{TcpListener, UdpSocket, UnixStream};
use tokio::sync::{mpsc, watch};

use auth::{Auth, Cost};
use cert::Certificate;
use hub::{Hub, ToHub};

pub use http::API;
/// For the bench, which measures the same one.
pub use hybrid::X25519_MLKEM768;
pub use look::HOUR;
pub use rights::{Need, Rights};

pub struct Config {
    /// Where to listen, for HTTPS.
    pub listen: SocketAddr,
    /// The port for plain HTTP, which only leads to the page.
    pub http_port: Option<u16>,
    /// The UDP port for WebRTC. See [`rtc_port`].
    pub rtc_port: Option<u16>,
    /// A folder that only this role can read, by the name it has once the role has given up its rights.
    pub state: PathBuf,
    /// Where the images for the virtual drive are. `None`: their storage cannot be used.
    pub images: Option<PathBuf>,
    /// The link to the process that started us.
    pub control: OwnedFd,
    /// The name of the board, as in an update.
    pub board: String,
    /// How long an hour is between two looks for updates. Only tests change it.
    pub hour: std::time::Duration,
    /// What the starting process says about this version.
    pub info: gluur_update::link::Info,
    /// The system lets us turn SSH on and set the password of root.
    pub system: bool,
    /// Updates count when they are signed with test keys. Only a build for tests can do that, and the page says so.
    pub test_keys: bool,
    /// The board can have buttons for power and reset. Without that nothing here speaks of them.
    pub power: bool,
    /// There is a role for the network settings.
    pub network: bool,
    /// There is a tiny screen on the device, with a role of its own.
    pub screen: bool,
    /// It has a button.
    pub screen_button: bool,
    /// It has colours and can be touched.
    pub screen_touch: bool,
    /// Somebody can choose the quality of the video.
    pub quality: bool,
    /// Protects video packets, if the board has something for that.
    pub crypto: Option<OpenPacketCrypto>,
    /// Hand several video packets to the kernel at once, if it can do that.
    pub groups: bool,
}

struct App {
    auth: Auth,
    certificate: Arc<Certificate>,
    hub: mpsc::Sender<ToHub>,
    screen: watch::Receiver<hub::Screen>,
    desk: watch::Receiver<hub::Desk>,
    used: watch::Receiver<hub::Used>,
    made: Arc<hub::Made>,
    small: watch::Receiver<Option<Arc<gluur_core::video::Small>>>,
    updates: update::Updates,
    system: system::System,
    usb_speed: usb_speed::UsbSpeed,
    look: look::Look,
    test_keys: bool,
    images: media::Images,
    network: network::Net,
    /// The tiny screen on the device.
    panel: panel::Panel,
    wiggle: wiggle::Wiggle,
    /// Whether programs may come in.
    mcp: mcp::Switch,
    agents: agent::Agents,
    acme: acme::Acme,
}

pub(crate) fn log(text: &str) {
    gluur_core::log!("web: {text}");
}

/// Viewers that can exist at the same moment, for a short time also more than pages.
pub const VIEWERS: usize = hub::PAGES_MAX + 2;

/// The web role with everything open that it cannot open once it has given up its rights.
pub struct Web {
    config: Config,
    runtime: tokio::runtime::Runtime,
    listener: std::net::TcpListener,
    /// It is no fault if this one is not there.
    plain: Option<std::net::TcpListener>,
    udp: std::net::UdpSocket,
}

impl Web {
    pub fn new(config: Config) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            // For one password check, one upload, and other work with images.
            .max_blocking_threads(3)
            .build()?;
        let (listener, udp) = match sockets(config.listen, config.rtc_port) {
            // The kernel may have no IPv6.
            Err(e) if config.listen.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED) => {
                log(&format!("only IPv4: {e}"));
                sockets(
                    (Ipv4Addr::UNSPECIFIED, config.listen.port()).into(),
                    config.rtc_port,
                )
            }
            r => r,
        }?;
        let at = listener.local_addr()?.ip();
        let plain = config.http_port.and_then(|port| {
            open(Type::STREAM, (at, port).into())
                .and_then(|s| s.listen(64).map(|()| s.into()))
                .map_err(|e| {
                    log(&format!(
                        "nothing leads from HTTP to HTTPS, port {port}: {e}"
                    ))
                })
                .ok()
        });
        let _ = rustix::net::sockopt::set_socket_send_buffer_size(&udp, 1 << 20);
        Ok(Web {
            config,
            runtime,
            listener,
            plain,
            udp,
        })
    }

    /// Runs until the starting process closes its link.
    pub fn run(self) -> io::Result<()> {
        self.runtime
            .block_on(web(self.config, self.listener, self.plain, self.udp))
    }
}

/// The lowest UDP port at which a browser looks for WebRTC. It ignores lower ones on private addresses without an error, and 443 too.
pub const RTC_PORT_MIN: u16 = 1024;

/// The UDP port for WebRTC: the number of the page if browsers take it, so that there is only one to remember.
fn rtc_port(given: Option<u16>, page: u16) -> u16 {
    given.unwrap_or(if page < RTC_PORT_MIN { 8443 } else { page })
}

/// `[::]` takes IPv4 too, whatever the system normally does.
fn open(kind: Type, at: SocketAddr) -> io::Result<Socket> {
    let s = Socket::new(Domain::for_address(at), kind, None)?;
    if at.is_ipv6() {
        s.set_only_v6(false)?;
    }
    if kind == Type::STREAM {
        // The port is usable at once after a restart.
        s.set_reuse_address(true)?;
    }
    s.set_nonblocking(true)?;
    s.bind(&at.into())?;
    Ok(s)
}

/// For HTTPS, and for WebRTC.
fn sockets(
    at: SocketAddr,
    rtc: Option<u16>,
) -> io::Result<(std::net::TcpListener, std::net::UdpSocket)> {
    let tcp = open(Type::STREAM, at)?;
    tcp.listen(1024)?;
    let tcp = std::net::TcpListener::from(tcp);
    let mut at = tcp.local_addr()?;
    at.set_port(rtc_port(rtc, at.port()));
    let udp = open(Type::DGRAM, at)
        .map_err(|e| io::Error::new(e.kind(), format!("UDP port {} for WebRTC: {e}", at.port())))?;
    Ok((tcp, udp.into()))
}

/// Names for the first certificate. It follows later ones, see `hostname.rs`.
fn names() -> Vec<String> {
    let mut names = vec!["gluur.local".to_owned(), "gluur".to_owned()];
    let host = rustix::system::uname();
    if let Ok(host) = host.nodename().to_str()
        && !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        names.push(host.to_owned());
        names.push(format!("{host}.local"));
    }
    names
}

async fn web(
    config: Config,
    listener: std::net::TcpListener,
    plain: Option<std::net::TcpListener>,
    udp: std::net::UdpSocket,
) -> io::Result<()> {
    let certificate = Arc::new(Certificate::load(&config.state, names())?);
    let images = media::Images::load(config.images.as_deref());
    let offered = match config.power {
        true => Rights::ALL,
        false => Rights::ALL.without(Rights::POWER),
    };
    let auth = Auth::load(
        &config.state,
        Cost::default(),
        config.system,
        offered,
        config.info.damaged,
    )?;
    let new = config.info.trial || config.info.system_trial;
    let listener = TcpListener::from_std(listener)?;
    let address = listener.local_addr()?;
    let udp = UdpSocket::from_std(udp)?;

    // It keeps the borders between messages, unlike a real stream, but waiting for it works the same.
    let control = Arc::new(stream(config.control)?);
    log(&format!(
        "the picture goes over UDP port {}",
        udp.local_addr()?.port()
    ));
    log(&format!("listening on https://{address}"));
    if let Some(plain) = plain {
        let plain = TcpListener::from_std(plain)?;
        log(&format!("http://{} leads there", plain.local_addr()?));
        tokio::spawn(redirect::serve(plain, address.port()));
    }
    log(&format!("certificate SHA-256 {}", certificate.info().0));
    // An update from the page always comes from an administrator who was logged in. One by hand, which can start a trial too, needs the first
    // setup before it: see notes/system-updates.md.
    if new && auth.needs_setup() {
        return Err(io::Error::other(
            "the users of this device are not there, so this is no clean start",
        ));
    }
    if auth.closed() == Some(import::Closed::Lost) {
        log("the settings of this device cannot be read, so nobody can log in or do the setup");
    } else if let Some(why) = auth.closed() {
        let why = why.word();
        log(&format!(
            "there is no user, and nobody can do the setup: the settings on the card did not work ({why})"
        ));
    } else if auth.needs_setup() {
        log("there is no user yet: the first visitor of the page makes the administrator");
    }

    let (to_hub, commands) = mpsc::channel(256);
    let (screen_in, screen) = watch::channel(hub::Screen::default());
    let quality = config.quality.then(|| quality::load(&config.state));
    let (desk_in, desk) = watch::channel(hub::Desk {
        quality,
        ..hub::Desk::default()
    });
    if let Some(q) = quality {
        tokio::spawn(quality::keep(config.state.clone(), q, desk.clone()));
    }
    let (used_in, used) = watch::channel(hub::Used::default());
    let sending = (config.crypto, config.groups);
    let wiggle = wiggle::Wiggle::load(&config.state);
    let clock = wiggle.clock();
    let hub = Hub::new(commands, udp, screen_in, desk_in, used_in, sending, clock)?;
    let (made, small) = (hub.made.clone(), hub.small.subscribe());
    tokio::spawn(hub.run());
    let (panel, panel_links) = panel::Panel::load(
        &config.state,
        config.screen,
        config.screen_button,
        config.screen_touch,
        config.power,
    );
    let (look, look_links) =
        look::Look::load(&config.state, config.info, config.hour, control.clone());
    let app = Arc::new(App {
        auth,
        certificate: certificate.clone(),
        hub: to_hub.clone(),
        screen,
        desk,
        used,
        made,
        small,
        updates: update::Updates::new(&config.state, config.board, config.info, control.clone()),
        system: system::System::new(config.system.then(|| control.clone())),
        usb_speed: usb_speed::UsbSpeed::new(control.clone()),
        look,
        test_keys: config.test_keys,
        images,
        network: network::Net::new(config.network),
        panel,
        wiggle,
        mcp: mcp::Switch::load(&config.state),
        agents: agent::Agents::new(),
        acme: acme::Acme::load(&config.state, config.hour, control.clone()),
    });
    tokio::spawn(system::keep(app.clone()));
    tokio::spawn(hostname::keep(app.clone()));
    tokio::spawn(acme::keep(app.clone()));
    tokio::spawn(panel::run(app.clone(), panel_links));
    let looking = app.clone();
    tokio::spawn(async move { looking.look.run(look_links).await });
    let router = http::router(app.clone());
    // This is what a clean start means: the settings and users are read, the port is open, and the next line serves the page.
    app.updates.started();
    tokio::select! {
        r = http::serve(listener, certificate, router) => r,
        r = links(control, to_hub, &app) => r,
    }
}

fn stream(fd: OwnedFd) -> io::Result<UnixStream> {
    let s = StdUnixStream::from(fd);
    s.set_nonblocking(true)?;
    UnixStream::from_std(s)
}

/// Takes the connections to the other roles.
async fn links(control: Arc<UnixStream>, hub: mpsc::Sender<ToHub>, app: &App) -> io::Result<()> {
    loop {
        control.readable().await?;
        let message =
            match control.try_io(Interest::READABLE, || handoff::receive_in_role(&*control)) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                m => m?,
            };
        let command = match message {
            None => return Ok(()),
            Some(ToRole::Video(fd)) => ToHub::VideoRole(stream(fd)?),
            Some(ToRole::VideoStuck(is)) => ToHub::VideoStuck(is),
            Some(ToRole::Input(fd)) => ToHub::InputRole(stream(fd)?),
            Some(ToRole::Drive(fd)) => ToHub::DriveRole(stream(fd)?),
            Some(ToRole::Update(fd)) => {
                app.updates.connected(stream(fd)?);
                continue;
            }
            Some(ToRole::Fetch(fd)) => {
                app.updates.comes(stream(fd)?);
                continue;
            }
            Some(ToRole::System(state)) => {
                app.system.told(*state);
                continue;
            }
            Some(ToRole::Kept) => {
                app.updates.kept();
                continue;
            }
            Some(ToRole::UsbSpeed(state)) => {
                app.usb_speed.told(state);
                continue;
            }
            Some(ToRole::Look(fd)) => {
                app.look.connected(stream(fd)?);
                continue;
            }
            Some(ToRole::Acme(fd)) => {
                app.acme.connected(stream(fd)?);
                continue;
            }
            Some(ToRole::Net(fd)) => {
                app.network.connected(stream(fd)?);
                continue;
            }
            Some(ToRole::Screen(fd)) => {
                app.panel.connected(stream(fd)?);
                continue;
            }
            // Not for this role.
            Some(
                ToRole::Buttons(_)
                | ToRole::Place(_)
                | ToRole::Part(_)
                | ToRole::Answer(_)
                | ToRole::Task(_),
            ) => {
                continue;
            }
        };
        hub.send(command).await.map_err(io::Error::other)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webrtc_never_gets_a_port_that_browsers_ignore() {
        for page in [1, 80, 443, 1023] {
            assert_eq!(rtc_port(None, page), 8443);
        }
        for page in [1024, 3478, 8443, 65535] {
            assert_eq!(rtc_port(None, page), page);
        }
        assert_eq!(rtc_port(Some(5000), 443), 5000);
        assert_eq!(rtc_port(Some(5000), 8443), 5000);
    }
}
