//! `aw-rendezvous [--listen 0.0.0.0:47900] [--trust-proxy] [--relay <public-ip>]`
//!
//! Runs the rendezvous server until stopped. On the internet, put it behind HTTPS, for
//! example with Caddy: `caddy reverse-proxy --from rdv.example.com --to localhost:47900`,
//! and pass `--trust-proxy` so viewers' addresses come from the proxy's header. The last
//! address in `X-Forwarded-For` is taken, the one the proxy added for the connection it
//! took, so there must be exactly one proxy in front and it must add that address (Caddy
//! does; for nginx use `proxy_set_header X-Forwarded-For $remote_addr;`).
//!
//! `--relay <public-ip>` also runs a TURN relay on UDP 3478 (`--relay-port` to change),
//! for host and viewer pairs that cannot reach each other directly; its relayed addresses
//! use ports the system picks, so the firewall must let UDP in. `--turn <host:port>
//! --turn-secret <secret>` hands out credentials for another relay instead, such as
//! coturn with `use-auth-secret` and the same secret.

use std::net::{IpAddr, SocketAddr};

use aw_rendezvous::{Options, RelayOffer, Server};
use aw_turn::server::{RelayConfig, RelayServer};

fn main() -> anyhow::Result<()> {
    let mut listen: SocketAddr = "0.0.0.0:47900".parse()?;
    let mut options = Options::default();
    let mut relay_ip: Option<IpAddr> = None;
    let mut relay_port: u16 = 3478;
    let mut turn: Option<String> = None;
    let mut turn_secret: Option<String> = None;
    let mut args = std::env::args().skip(1);
    let value = |name: &str, args: &mut dyn Iterator<Item = String>| {
        args.next()
            .ok_or_else(|| anyhow::anyhow!("{name} needs a value"))
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = value("--listen", &mut args)?.parse()?,
            "--trust-proxy" => options.trust_proxy = true,
            "--relay" => relay_ip = Some(value("--relay", &mut args)?.parse()?),
            "--relay-port" => relay_port = value("--relay-port", &mut args)?.parse()?,
            "--turn" => turn = Some(value("--turn", &mut args)?),
            "--turn-secret" => turn_secret = Some(value("--turn-secret", &mut args)?),
            "--help" | "-h" => {
                println!(
                    "aw-rendezvous [--listen 0.0.0.0:47900] [--trust-proxy] [--relay <public-ip> [--relay-port 3478]] [--turn <host:port> --turn-secret <secret>]"
                );
                return Ok(());
            }
            other => anyhow::bail!("unknown option '{other}' (try --help)"),
        }
    }
    let mut relay_server = None;
    if let Some(public_ip) = relay_ip {
        let mut secret = [0u8; 32];
        for chunk in secret.chunks_mut(12) {
            let t = aw_turn::message::new_transaction();
            chunk.copy_from_slice(&t[..chunk.len()]);
        }
        let relay = RelayServer::start(RelayConfig {
            listen: SocketAddr::new(listen.ip(), relay_port),
            public_ip,
            realm: "anchorwatch".into(),
            secret: secret.to_vec(),
            max_allocations: 200,
            // A relay on the internet must never reach the machines next to it.
            peers: aw_turn::server::PeerPolicy::InternetOnly,
        })?;
        println!(
            "Relay listening on {}, relaying from {public_ip}",
            relay.address
        );
        options.relay = Some(RelayOffer {
            server: SocketAddr::new(public_ip, relay.address.port()).to_string(),
            secret: secret.to_vec(),
        });
        relay_server = Some(relay);
    } else {
        match (turn, turn_secret) {
            (Some(server), Some(secret)) => {
                options.relay = Some(RelayOffer {
                    server,
                    secret: secret.into_bytes(),
                });
            }
            (None, None) => {}
            // One without the other offers no relay, which is not what was asked for:
            // said at start, not found out when a viewer cannot connect.
            _ => anyhow::bail!("--turn and --turn-secret go together: give both, or neither"),
        }
    }
    let server = Server::start(listen, options)?;
    println!("Anchor Watch rendezvous listening on {}", server.address);
    let _relay = relay_server;
    loop {
        std::thread::park();
    }
}
