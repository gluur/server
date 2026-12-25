//! Sends several packets to one address with one call, which is much less work for the kernel than one call for each (UDP GSO).

use std::io::{self, IoSlice};
use std::net::SocketAddr;

use socket2::{MsgHdr, SockAddr, SockRef};
use tokio::io::Interest;
use tokio::net::UdpSocket;

const SOL_UDP: i32 = 17;
const UDP_SEGMENT: i32 = 103;
const WORD: usize = size_of::<usize>();
/// Length, level and type.
const HEAD: usize = WORD + 8;

/// The control message that tells the kernel where to cut.
fn cut(size: u16) -> [u8; (HEAD + 2).next_multiple_of(WORD)] {
    let mut m = [0; _];
    m[..WORD].copy_from_slice(&(HEAD + 2).to_ne_bytes());
    m[WORD..WORD + 4].copy_from_slice(&SOL_UDP.to_ne_bytes());
    m[WORD + 4..HEAD].copy_from_slice(&UDP_SEGMENT.to_ne_bytes());
    m[HEAD..HEAD + 2].copy_from_slice(&size.to_ne_bytes());
    m
}

/// All packets must have the size of the first one, only the last one may be shorter.
pub fn group(udp: &UdpSocket, packets: &[&[u8]], to: SocketAddr) -> io::Result<()> {
    let size = packets.first().map_or(0, |p| p.len());
    let size = u16::try_from(size).map_err(io::Error::other)?;
    let to = SockAddr::from(to);
    let parts: Vec<IoSlice<'_>> = packets.iter().map(|p| IoSlice::new(p)).collect();
    let control = cut(size);
    let message = MsgHdr::new()
        .with_addr(&to)
        .with_buffers(&parts)
        .with_control(&control);
    udp.try_io(Interest::WRITABLE, || {
        SockRef::from(udp).sendmsg(&message, 0)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_group_arrives_as_single_packets() {
        let to = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        for from in ["127.0.0.1:0", "[::]:0"] {
            let udp = UdpSocket::bind(from).await.unwrap();
            udp.writable().await.unwrap();
            let sent: Vec<Vec<u8>> = (0..16)
                .map(|i| vec![i; if i == 15 { 7 } else { 1200 }])
                .collect();
            let parts: Vec<&[u8]> = sent.iter().map(Vec::as_slice).collect();
            let mut address = to.local_addr().unwrap();
            if from.starts_with('[') {
                let SocketAddr::V4(a) = address else { panic!() };
                address = (a.ip().to_ipv6_mapped(), a.port()).into();
            }
            group(&udp, &parts, address).unwrap();
            for p in &sent {
                let mut buf = [0; 2000];
                let n = to.recv(&mut buf).await.unwrap();
                assert_eq!(buf[..n], p[..]);
            }
        }
    }
}
