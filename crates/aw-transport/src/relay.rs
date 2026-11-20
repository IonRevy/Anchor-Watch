//! A TURN relay on the media socket, for when host and viewer cannot reach each other
//! directly (routers that give every destination a new port, shared addresses). The
//! socket keeps its direct traffic; what str0m sends from the relayed address goes to the
//! relay wrapped in a Send indication, and what the relay passes on comes back as data
//! from the peer, to the relayed address, which is the candidate str0m knows it by.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use aw_turn::Credentials;
use aw_turn::client::{Client, Event};

/// A relay to use: where, and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub server: SocketAddr,
    pub username: String,
    pub password: String,
}

impl RelayConfig {
    /// `credentials` with the relay's name looked up (IPv4, like the media sockets).
    pub fn resolve(credentials: &Credentials) -> Option<Self> {
        let server = credentials
            .server
            .to_socket_addrs()
            .ok()?
            .find(|a| a.is_ipv4())?;
        Some(Self {
            server,
            username: credentials.username.clone(),
            password: credentials.password.clone(),
        })
    }
}

/// What came from the relay server.
pub enum FromRelay {
    /// Data a peer sent to our relayed address.
    Data {
        peer: SocketAddr,
        data: Vec<u8>,
    },
    Allocated(SocketAddr),
    Failed(String),
    /// Something else, e.g. an answer the relay client handled itself.
    Nothing,
}

/// An allocation on a relay, kept alive.
pub struct RelayLink {
    client: Client,
}

impl RelayLink {
    pub fn new(config: &RelayConfig, now: Instant) -> Self {
        Self {
            client: Client::new(config.server, &config.username, &config.password, now),
        }
    }

    /// Allocates on `socket` before anything else reads it: for a viewer, whose offer
    /// must already carry the relayed address.
    pub fn allocate(socket: &UdpSocket, config: &RelayConfig, timeout: Duration) -> Result<Self> {
        let mut link = Self::new(config, Instant::now());
        let deadline = Instant::now() + timeout;
        let mut buf = vec![0u8; 2048];
        let outcome = loop {
            while let Some(out) = link.client.poll(Instant::now()) {
                socket.send_to(&out, config.server)?;
            }
            if Instant::now() >= deadline {
                break Err(anyhow::anyhow!("the relay did not answer in time"));
            }
            socket.set_read_timeout(Some(Duration::from_millis(50)))?;
            let Ok((n, from)) = socket.recv_from(&mut buf) else {
                continue;
            };
            if from != config.server {
                continue;
            }
            match link.client.handle(&buf[..n], Instant::now()) {
                Some(Event::Allocated(_)) => break Ok(()),
                Some(Event::Failed(why)) => break Err(anyhow::anyhow!(why)),
                _ => {}
            }
        };
        let _ = socket.set_read_timeout(None);
        outcome?;
        if link.relayed().is_none() {
            bail!("the relay gave no address");
        }
        Ok(link)
    }

    pub fn server(&self) -> SocketAddr {
        self.client.server()
    }

    pub fn relayed(&self) -> Option<SocketAddr> {
        self.client.relayed()
    }

    /// Why the allocation was lost, if it was: the relay refused, or stopped answering.
    /// Once set, the link is no good: whoever owns it makes a new one.
    pub fn failed(&self) -> Option<&str> {
        self.client.failed()
    }

    pub fn receive(&mut self, contents: &[u8], now: Instant) -> FromRelay {
        match self.client.handle(contents, now) {
            Some(Event::Data { peer, data }) => FromRelay::Data { peer, data },
            Some(Event::Allocated(a)) => FromRelay::Allocated(a),
            Some(Event::Failed(why)) => FromRelay::Failed(why),
            None => FromRelay::Nothing,
        }
    }

    /// `data` for `peer`, ready to send to the relay server.
    pub fn wrap(&mut self, peer: SocketAddr, data: &[u8], now: Instant) -> Option<Vec<u8>> {
        self.client.send(peer, data, now)
    }

    /// Lets `ip` send to the relayed address from now on.
    pub fn permit(&mut self, ip: std::net::IpAddr, now: Instant) {
        self.client.permit(ip, now);
    }

    /// The next message for the relay server, if one is due.
    pub fn poll(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.client.poll(now)
    }

    /// The message that gives the allocation back.
    pub fn close(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.client.close(now)
    }
}
