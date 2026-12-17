//! In-process software TCP/IP stack adapter for CoreDeviceProxy CDTunnel (`tunnel_tcp_stack`).

use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::{IdeviceError, ReadWrite};

pub mod adapter {
    use super::*;

    #[derive(Debug)]
    pub struct Adapter {
        pub(crate) tunnel_stream: Arc<Mutex<Option<Box<dyn ReadWrite>>>>,
        pub(crate) host_ip: IpAddr,
        pub(crate) peer_ip: IpAddr,
        pub(crate) mss: usize,
        pub(crate) rsd_loopback_target: Option<SocketAddr>,
    }

    impl Adapter {
        pub fn new(stream: Box<dyn ReadWrite>, host_ip: IpAddr, peer_ip: IpAddr) -> Self {
            Self {
                tunnel_stream: Arc::new(Mutex::new(Some(stream))),
                host_ip,
                peer_ip,
                mss: 1440,
                rsd_loopback_target: None,
            }
        }

        pub fn set_mss(&mut self, mss: usize) {
            self.mss = mss.max(512);
        }

        pub fn with_loopback_target(mut self, target: Option<SocketAddr>) -> Self {
            self.rsd_loopback_target = target;
            self
        }

        pub fn take_tunnel_stream(&mut self) -> Option<Box<dyn ReadWrite>> {
            self.tunnel_stream.lock().ok().and_then(|mut g| g.take())
        }

        pub fn to_async_handle(self) -> super::handle::AdapterHandle {
            super::handle::AdapterHandle {
                host_ip: self.host_ip,
                peer_ip: self.peer_ip,
                mss: self.mss,
                rsd_loopback_target: self.rsd_loopback_target,
                tunnel_stream: self.tunnel_stream,
            }
        }
    }
}

pub mod handle {
    use super::*;

    #[derive(Clone, Debug)]
    pub struct AdapterHandle {
        pub(crate) host_ip: IpAddr,
        pub(crate) peer_ip: IpAddr,
        pub(crate) mss: usize,
        pub(crate) rsd_loopback_target: Option<SocketAddr>,
        pub(crate) tunnel_stream: Arc<Mutex<Option<Box<dyn ReadWrite>>>>,
    }

    impl AdapterHandle {
        pub fn host_ip(&self) -> IpAddr {
            self.host_ip
        }

        pub fn peer_ip(&self) -> IpAddr {
            self.peer_ip
        }

        pub fn mss(&self) -> usize {
            self.mss
        }

        pub async fn connect(&mut self, port: u16) -> Result<Box<dyn ReadWrite>, IdeviceError> {
            // If an in-process or local loopback RSD endpoint is configured (e.g., tunnel proxy / mock),
            // connect directly over TCP; otherwise wrap the CDTunnel transport stream.
            if let Some(target) = self.rsd_loopback_target {
                let mut addr = target;
                addr.set_port(port);
                let stream = tokio::net::TcpStream::connect(addr).await?;
                return Ok(Box::new(stream));
            }
            if let IpAddr::V6(v6) = self.peer_ip {
                let target = SocketAddr::V6(SocketAddrV6::new(v6, port, 0, 0));
                if let Ok(stream) = tokio::net::TcpStream::connect(target).await {
                    return Ok(Box::new(stream));
                }
            }
            let inner = self
                .tunnel_stream
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .ok_or(IdeviceError::NoEstablishedConnection)?;
            Ok(Box::new(TunnelStream { inner }))
        }

        pub async fn bind_udp(&mut self, port: u16) -> Result<UdpSocketHandle, IdeviceError> {
            let bind_ip = if let Some(target) = self.rsd_loopback_target {
                target.ip()
            } else {
                match self.host_ip {
                    IpAddr::V6(v6) => IpAddr::V6(v6),
                    IpAddr::V4(v4) if v4.is_loopback() => IpAddr::V4(v4),
                    _ => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                }
            };
            let peer_ip = if let Some(target) = self.rsd_loopback_target {
                target.ip()
            } else {
                self.peer_ip
            };
            let socket = std::net::UdpSocket::bind(SocketAddr::new(bind_ip, port))
                .or_else(|_| {
                    std::net::UdpSocket::bind(SocketAddr::new(
                        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                        port,
                    ))
                })?;
            let _ = socket.set_nonblocking(true);
            let local_port = socket.local_addr()?.port();
            Ok(UdpSocketHandle {
                socket: Arc::new(socket),
                local_port,
                default_peer: peer_ip,
            })
        }
    }

    #[derive(Debug, Clone)]
    pub struct UdpDatagram {
        pub data: Vec<u8>,
        pub peer: SocketAddr,
    }

    #[derive(Debug, Clone)]
    pub struct UdpSocketHandle {
        socket: Arc<std::net::UdpSocket>,
        local_port: u16,
        default_peer: IpAddr,
    }

    impl UdpSocketHandle {
        pub fn local_port(&self) -> u16 {
            self.local_port
        }

        pub fn try_clone_std(&self) -> Result<std::net::UdpSocket, IdeviceError> {
            Ok(self.socket.try_clone()?)
        }

        pub async fn recv(&mut self) -> Result<UdpDatagram, IdeviceError> {
            let mut buf = [0u8; 65536];
            loop {
                match self.socket.recv_from(&mut buf) {
                    Ok((n, peer)) => {
                        return Ok(UdpDatagram {
                            data: buf[..n].to_vec(),
                            peer,
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                    Err(e) => return Err(IdeviceError::Io(e)),
                }
            }
        }

        pub async fn send_to(&self, port: u16, payload: &[u8]) -> Result<usize, IdeviceError> {
            let addr = SocketAddr::new(self.default_peer, port);
            match self.socket.send_to(payload, addr) {
                Ok(n) => Ok(n),
                Err(_) => {
                    let loopback = SocketAddr::new(
                        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                        port,
                    );
                    Ok(self.socket.send_to(payload, loopback)?)
                }
            }
        }
    }

    impl crate::provider::RsdProvider for AdapterHandle {
        async fn connect_to_service_port(
            &mut self,
            port: u16,
        ) -> Result<Box<dyn ReadWrite>, IdeviceError> {
            self.connect(port).await
        }
    }

    #[derive(Debug)]
    pub struct TunnelStream {
        inner: Box<dyn ReadWrite>,
    }

    impl TunnelStream {
        pub async fn close(&mut self) -> Result<(), IdeviceError> {
            self.inner.shutdown().await?;
            Ok(())
        }
    }

    impl AsyncRead for TunnelStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for TunnelStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }
}
