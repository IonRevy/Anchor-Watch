//! What this PC's network offers for viewers on the internet.
//!
//! `cargo run -p aw-transport --example reach` only looks: this PC's address, the router,
//! the address the internet sees (one STUN request), and what the router says over UPnP
//! and NAT-PMP. Nothing on the router changes.
//!
//! `cargo run -p aw-transport --example reach -- --forward` also asks the router to
//! forward TCP and UDP port 47800 here, as going live with internet viewers on does,
//! holds them for 30 seconds, and removes them.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use aw_transport::nat::{self, Protocol, Routers, Verdict, natpmp, stun, upnp};
use aw_transport::rtc;

fn main() {
    let forward = std::env::args().any(|a| a == "--forward");
    let local = rtc::host_ip();
    println!("This PC:            {local}");
    match natpmp::default_gateway() {
        Ok(g) => println!("Default gateway:    {g}"),
        Err(e) => println!("Default gateway:    none ({e:#})"),
    }
    let servers: Vec<String> = stun::DEFAULT_SERVERS
        .iter()
        .map(|s| s.to_string())
        .collect();
    let started = Instant::now();
    match stun::public_address(local, &servers, Duration::from_secs(3)) {
        Ok(a) => println!(
            "Internet sees:      {} (STUN, {} ms)",
            a.ip(),
            started.elapsed().as_millis()
        ),
        Err(e) => println!("Internet sees:      unknown ({e:#})"),
    }
    let started = Instant::now();
    match upnp::discover(local, Duration::from_secs(3)) {
        Ok(g) => {
            let address = g
                .external_ip()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|e| format!("not given ({e})"));
            println!(
                "UPnP router:        {} at {}, its internet address {address} ({} ms)",
                g.name,
                g.local_ip,
                started.elapsed().as_millis()
            );
            for protocol in [Protocol::Tcp, Protocol::Udp] {
                let state = match g.forwarded_to(protocol, 47800) {
                    Ok(Some(to)) => format!("forwarded to {to}"),
                    Ok(None) => "not forwarded".into(),
                    Err(e) => format!("unknown ({e})"),
                };
                println!("  {protocol} 47800:          {state}");
            }
        }
        Err(e) => println!("UPnP router:        none ({e:#})"),
    }
    if let Ok(g) = natpmp::default_gateway() {
        match natpmp::external_ip(
            SocketAddr::new(g.into(), natpmp::PORT),
            Duration::from_secs(2),
        ) {
            Ok(ip) => println!("NAT-PMP:            the router's internet address is {ip}"),
            Err(e) => println!("NAT-PMP:            {e:#}"),
        }
    }
    if !forward {
        println!(
            "\nNothing was changed. Add --forward to try forwarding TCP and UDP 47800 for 30 s."
        );
        return;
    }
    println!("\nForwarding TCP and UDP 47800 to {local}…");
    let started = Instant::now();
    let opened = nat::open(local, 47800, 47800, &[], &servers, &Routers::default());
    println!(
        "Took {} ms: {:?}",
        started.elapsed().as_millis(),
        opened.verdict
    );
    let gateway = upnp::discover(local, Duration::from_secs(3)).ok();
    let held = |protocol: Protocol, port: u16| match &gateway {
        Some(g) => match g.forwarded_to(protocol, port) {
            Ok(Some(to)) => format!("forwarded to {to}"),
            Ok(None) => "not forwarded".into(),
            Err(e) => format!("unknown ({e})"),
        },
        None => "unknown (no UPnP router to ask)".into(),
    };
    let mut ports = Vec::new();
    if let Verdict::Open { signal, media, .. } = &opened.verdict {
        ports = vec![
            (Protocol::Tcp, signal.port()),
            (Protocol::Udp, media.port()),
        ];
        for &(protocol, port) in &ports {
            println!(
                "The router says {protocol} {port} is {}",
                held(protocol, port)
            );
        }
        // NAT loopback: many routers let a LAN PC reach its own public address.
        let listener = std::net::TcpListener::bind((local, 47800));
        let hairpin = std::net::TcpStream::connect_timeout(signal, Duration::from_secs(2));
        println!(
            "Reaching {signal} from here (router loopback): {}",
            match (&listener, &hairpin) {
                (Ok(_), Ok(_)) => "works".to_string(),
                (Err(e), _) => format!("not tried, port 47800 is busy here ({e})"),
                (_, Err(e)) => format!("no ({e}); many routers do not loop back, which is fine"),
            }
        );
        drop((listener, hairpin));
        println!("Holding the forwards for 30 s…");
        std::thread::sleep(Duration::from_secs(30));
    }
    drop(opened);
    println!("Forwards removed.");
    for (protocol, port) in ports {
        println!(
            "The router says {protocol} {port} is now {}",
            held(protocol, port)
        );
    }
}
