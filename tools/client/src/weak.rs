//! A weak network for tests, without root: a small proxy that carries TCP connections and holds up what goes through it. As in a real network, TCP keeps the order and loses
//! nothing. The same seed gives the same delays.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use gluur_core::random::Random;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::time::{Instant, sleep_until};

/// What the network does in each direction.
#[derive(Debug, Clone, Copy)]
pub struct Link {
    /// Each piece takes from the first to the second time, in milliseconds.
    pub delay: (u64, u64),
    /// It stands still for 1 to 2 s, again and again, both directions together.
    pub pauses: bool,
    /// Bytes per second.
    pub rate: f64,
    /// So many bytes can be on their way or wait in the network. The sender keeps the rest.
    pub room: usize,
    pub seed: u64,
}

impl Link {
    pub const GOOD: Link = Link {
        delay: (0, 0),
        pauses: false,
        rate: f64::INFINITY,
        room: 256 * 1024,
        seed: 1,
    };

    /// Over a real Wi-Fi, pings took 2 to 400 ms. Nobody knows in which direction, so each can take all of it.
    pub fn jumpy(seed: u64) -> Link {
        Link {
            delay: (2, 400),
            seed,
            ..Link::GOOD
        }
    }

    /// 100 ms there and back, and pauses.
    pub fn pausing(seed: u64) -> Link {
        Link {
            delay: (50, 50),
            pauses: true,
            seed,
            ..Link::GOOD
        }
    }

    /// When it carries something again, so long after the start.
    fn open_at(&self, time: Duration) -> Duration {
        if !self.pauses {
            return time;
        }
        let mut random = Random::new(self.seed);
        let mut at = Duration::ZERO;
        loop {
            at += Duration::from_millis(1000 + random.below(2000));
            let end = at + Duration::from_millis(1000 + random.below(1000));
            if time < end {
                return if time < at { time } else { end };
            }
            at = end;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Works,
    /// Nothing comes through, and nobody hears why.
    Silent,
    /// All connections are broken, and new ones too.
    Broken,
}

pub struct Weak {
    pub address: SocketAddr,
    state: watch::Sender<State>,
}

/// The largest piece, as in a packet.
const PIECE: usize = 1400;
/// The kernel must not hide how full the network is.
const KERNEL: u32 = 16 * 1024;

impl Weak {
    /// Whoever connects to its address reaches the server over this network. It has a thread of its own, so a test that waits does not
    /// hold it up.
    pub fn new(listen: SocketAddr, server: SocketAddr, link: Link) -> io::Result<Weak> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _inside = runtime.enter();
            let socket = small(listen)?;
            socket.set_reuseaddr(true)?;
            socket.bind(listen)?;
            socket.listen(64)?
        };
        let address = listener.local_addr()?;
        let (state, states) = watch::channel(State::Works);
        std::thread::spawn(move || {
            runtime.block_on(async {
                let mut end = states.clone();
                let start = Instant::now();
                let mut number = 0;
                loop {
                    let client = tokio::select! {
                        c = listener.accept() => c,
                        // The test is over.
                        _ = end.wait_for(|_| false) => return,
                    };
                    let Ok((client, _)) = client else { continue };
                    number += 2;
                    let states = states.clone();
                    tokio::spawn(async move {
                        let _ = connection(client, server, link, number, start, states).await;
                    });
                }
            });
        });
        Ok(Weak { address, state })
    }

    /// Breaks all connections, until [`Weak::works`].
    pub fn breaks(&self) {
        self.state.send_replace(State::Broken);
    }

    /// Nothing comes through until [`Weak::works`]. The connections stay.
    pub fn is_silent(&self) {
        self.state.send_replace(State::Silent);
    }

    pub fn works(&self) {
        self.state.send_replace(State::Works);
    }
}

fn small(address: SocketAddr) -> io::Result<TcpSocket> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_recv_buffer_size(KERNEL)?;
    socket.set_send_buffer_size(KERNEL)?;
    Ok(socket)
}

async fn connection(
    client: TcpStream,
    server: SocketAddr,
    link: Link,
    number: u64,
    start: Instant,
    states: watch::Receiver<State>,
) -> io::Result<()> {
    let mut broken = states.clone();
    let both = async {
        let server = small(server)?.connect(server).await?;
        client.set_nodelay(true)?;
        server.set_nodelay(true)?;
        let (from_client, to_client) = client.into_split();
        let (from_server, to_server) = server.into_split();
        let there = carry(from_client, to_server, link, number, start, states.clone());
        let back = carry(from_server, to_client, link, number + 1, start, states);
        tokio::try_join!(there, back).map(|_| ())
    };
    tokio::select! {
        biased;
        _ = broken.wait_for(|s| *s == State::Broken) => Ok(()),
        r = both => r,
    }
}

async fn carry(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    link: Link,
    number: u64,
    start: Instant,
    mut states: watch::Receiver<State>,
) -> io::Result<()> {
    let room = Arc::new(Semaphore::new(link.room));
    let (pieces_in, mut pieces) = mpsc::unbounded_channel();
    let read = async move {
        let mut random = Random::new(link.seed.wrapping_mul(1000).wrapping_add(number));
        let (least, most) = link.delay;
        let mut last = start;
        let mut piece = [0; PIECE];
        loop {
            let place = room.clone().acquire_many_owned(PIECE as u32).await;
            let mut place = place.map_err(io::Error::other)?;
            let n = from.read(&mut piece).await?;
            drop(place.split(PIECE - n));
            let delay = Duration::from_millis(least + random.below(most - least + 1));
            // Nothing overtakes.
            last = last.max(Instant::now() + delay);
            if n == 0 || pieces_in.send((last, piece[..n].to_vec(), place)).is_err() {
                return Ok::<_, io::Error>(());
            }
        }
    };
    let write = async move {
        let mut free = start;
        while let Some((due, piece, place)) = pieces.recv().await {
            // The time that the piece needs on the wire.
            free = free.max(due) + Duration::from_secs_f64(piece.len() as f64 / link.rate);
            sleep_until(free).await;
            let open = start + link.open_at(start.elapsed());
            if open > Instant::now() {
                free = open;
                sleep_until(open).await;
            }
            let _ = states.wait_for(|s| *s != State::Silent).await;
            to.write_all(&piece).await?;
            drop(place);
        }
        to.shutdown().await
    };
    tokio::try_join!(read, write).map(|_| ())
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    const ANY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

    async fn through(link: Link) -> (Weak, TcpStream, TcpStream) {
        let end = TcpListener::bind(ANY).await.unwrap();
        let weak = Weak::new(ANY, end.local_addr().unwrap(), link).unwrap();
        let near = TcpStream::connect(weak.address).await.unwrap();
        near.set_nodelay(true).unwrap();
        let (far, _) = end.accept().await.unwrap();
        (weak, near, far)
    }

    /// Sends something every 10 ms and gives how late each arrived.
    async fn late(link: Link, count: u64) -> Vec<Duration> {
        let (_weak, mut near, mut far) = through(link).await;
        let start = Instant::now();
        let at = |i: u64| start + Duration::from_millis(i * 10);
        let send = async {
            for i in 0..count {
                sleep_until(at(i)).await;
                near.write_all(&i.to_le_bytes()).await.unwrap();
            }
        };
        let hear = async {
            let mut all = Vec::new();
            for i in 0..count {
                assert_eq!(far.read_u64_le().await.unwrap(), i, "out of order");
                all.push(at(i).elapsed());
            }
            all
        };
        tokio::join!(send, hear).1
    }

    #[tokio::test]
    async fn it_delays_and_keeps_the_order() {
        let ms = Duration::from_millis;
        let (jumpy, still, good) = tokio::join!(
            late(Link::jumpy(1), 300),
            late(Link::pausing(1), 500),
            late(Link::GOOD, 100)
        );
        assert!(jumpy.iter().max().unwrap() > &ms(150), "{jumpy:?}");
        assert!(still.iter().min().unwrap() >= &ms(49), "{still:?}");
        assert!(still.iter().max().unwrap() > &ms(900), "{still:?}");
        assert!(good.iter().max().unwrap() < &ms(100), "{good:?}");
    }

    #[tokio::test]
    async fn it_carries_only_so_much_and_breaks() {
        let (weak, mut near, mut far) = through(Link {
            rate: 100_000.0,
            room: 20_000,
            ..Link::GOOD
        })
        .await;
        let start = Instant::now();
        let mut all = vec![0; 100_000];
        let (sent, got) = tokio::join!(near.write_all(&[1; 100_000]), far.read_exact(&mut all));
        sent.unwrap();
        got.unwrap();
        let time = start.elapsed().as_secs_f64();
        assert!((0.95..1.5).contains(&time), "{time}");
        weak.is_silent();
        near.write_all(&[1]).await.unwrap();
        let nothing = tokio::time::timeout(Duration::from_millis(300), far.read_u8()).await;
        assert!(nothing.is_err());
        weak.works();
        assert_eq!(far.read_u8().await.unwrap(), 1);
        weak.breaks();
        assert!(matches!(far.read(&mut [0; 9]).await, Ok(0) | Err(_)));
        assert!(matches!(near.read(&mut [0; 9]).await, Ok(0) | Err(_)));
    }
}
