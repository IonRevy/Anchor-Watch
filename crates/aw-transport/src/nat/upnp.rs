//! UPnP Internet Gateway Device: asking the router to forward a port to us. Most home
//! routers support it, usually on by default.
//!
//! Discovery is an SSDP search on the LAN; the router answers with the address of its
//! device description, which names the control URL of its WAN connection service. Port
//! mappings are SOAP calls to that URL.

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use super::Protocol;
use super::http::{Url, request};

/// Where SSDP searches go.
pub const SSDP: SocketAddr = SocketAddr::new(
    IpAddr::V4(std::net::Ipv4Addr::new(239, 255, 255, 250)),
    1900,
);
const SEARCH_TARGETS: &[&str] = &[
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
const SERVICES: &[&str] = &["WANIPConnection", "WANPPPConnection"];

/// A router that forwards ports when asked.
#[derive(Debug, Clone)]
pub struct Gateway {
    control: Url,
    service: String,
    /// The address the router knows us by.
    pub local_ip: IpAddr,
    /// The router's own name for itself, e.g. "FRITZ!Box 7590".
    pub name: String,
}

/// A router's refusal, by its UPnP error code.
#[derive(Debug)]
pub enum UpnpError {
    Fault { code: u32, description: String },
    Failed(anyhow::Error),
}

/// The port is forwarded to another device.
pub const CONFLICT: u32 = 718;
/// The router only keeps mappings until it is told to remove them.
pub const ONLY_PERMANENT: u32 = 725;
/// There is no such mapping.
pub const NO_SUCH_ENTRY: u32 = 714;

impl fmt::Display for UpnpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpnpError::Fault { code, description } => {
                write!(f, "the router refused (UPnP error {code}: {description})")
            }
            UpnpError::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for UpnpError {}

impl From<anyhow::Error> for UpnpError {
    fn from(e: anyhow::Error) -> Self {
        UpnpError::Failed(e)
    }
}

/// Finds the router on `local_ip`'s network, searching for up to `timeout`.
pub fn discover(local_ip: IpAddr, timeout: Duration) -> Result<Gateway> {
    discover_at(local_ip, SSDP, timeout)
}

/// Like [`discover`], with the search sent to `search` (a test's fake router).
pub fn discover_at(local_ip: IpAddr, search: SocketAddr, timeout: Duration) -> Result<Gateway> {
    let socket = UdpSocket::bind((local_ip, 0)).context("could not open a socket for UPnP")?;
    let _ = socket.set_multicast_ttl_v4(2);
    let deadline = Instant::now() + timeout;
    // Each search goes out twice: SSDP is UDP, and routers miss the odd one.
    for _ in 0..2 {
        for target in SEARCH_TARGETS {
            let message = format!(
                "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {target}\r\n\r\n"
            );
            socket.send_to(message.as_bytes(), search)?;
        }
    }
    let mut tried = HashSet::new();
    let mut last_error = anyhow!("no router answered (UPnP may be turned off in its settings)");
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        socket.set_read_timeout(Some(
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1)),
        ))?;
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let Some(location) = header(&String::from_utf8_lossy(&buf[..n]), "location") else {
            continue;
        };
        if !tried.insert(location.clone()) {
            continue;
        }
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(500));
        match gateway(&location, from.ip(), remaining) {
            Ok(g) => return Ok(g),
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

/// The router behind a description URL, if it has a WAN connection service. The
/// description and its control URL must be on `responder`, the address the search was
/// answered from: anything on the LAN can answer a search, and it must not be able to
/// send our requests (and our address and ports) to some other machine.
fn gateway(location: &str, responder: IpAddr, timeout: Duration) -> Result<Gateway> {
    if !super::is_local_network(responder) {
        bail!("a UPnP answer came from {responder}, which is not on this network");
    }
    let url = Url::parse(location, Some(responder))?;
    if url.addr.ip() != responder {
        bail!(
            "the router answered from {responder} but pointed at {}; not following it",
            url.addr
        );
    }
    let (status, description) = request(&url, "GET", &[], "", timeout)?;
    if status != 200 {
        bail!("the router's description answered HTTP {status}");
    }
    let (service, control) = find_service(&description)
        .context("the router answered UPnP but has no WAN connection to forward ports on")?;
    let control = url.join(&control)?;
    if control.addr.ip() != responder {
        bail!(
            "the router's description points its controls at {}, not at the router itself",
            control.addr
        );
    }
    let local_ip = crate::rtc::route_to(control.addr).context("no route to the router")?;
    let name = tag(&description, "friendlyName")
        .or_else(|| tag(&description, "modelName"))
        .unwrap_or("your router")
        .trim()
        .to_string();
    Ok(Gateway {
        control,
        service,
        local_ip,
        name,
    })
}

impl Gateway {
    /// The address the router has on the internet side.
    pub fn external_ip(&self) -> Result<IpAddr, UpnpError> {
        let response = self.soap("GetExternalIPAddress", &[])?;
        let text =
            tag(&response, "NewExternalIPAddress").context("the router did not say its address")?;
        Ok(text
            .trim()
            .parse()
            .with_context(|| format!("the router gave '{text}' as its address"))?)
    }

    /// Forwards `external` on the router to `internal` on this PC, for `lease` seconds
    /// (0: until removed).
    pub fn add_port(
        &self,
        protocol: Protocol,
        external: u16,
        internal: u16,
        lease: u32,
    ) -> Result<(), UpnpError> {
        self.soap(
            "AddPortMapping",
            &[
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", external.to_string()),
                ("NewProtocol", protocol.to_string()),
                ("NewInternalPort", internal.to_string()),
                ("NewInternalClient", self.local_ip.to_string()),
                ("NewEnabled", "1".into()),
                ("NewPortMappingDescription", "Anchor Watch".into()),
                ("NewLeaseDuration", lease.to_string()),
            ],
        )
        .map(|_| ())
    }

    pub fn remove_port(&self, protocol: Protocol, external: u16) -> Result<(), UpnpError> {
        self.soap(
            "DeletePortMapping",
            &[
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", external.to_string()),
                ("NewProtocol", protocol.to_string()),
            ],
        )
        .map(|_| ())
    }

    /// Where the router sends `external` now: a device's address and port, or None if
    /// the port is not forwarded.
    pub fn forwarded_to(
        &self,
        protocol: Protocol,
        external: u16,
    ) -> Result<Option<SocketAddr>, UpnpError> {
        let response = match self.soap(
            "GetSpecificPortMappingEntry",
            &[
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", external.to_string()),
                ("NewProtocol", protocol.to_string()),
            ],
        ) {
            Ok(r) => r,
            Err(UpnpError::Fault {
                code: NO_SUCH_ENTRY,
                ..
            }) => return Ok(None),
            Err(e) => return Err(e),
        };
        let client = tag(&response, "NewInternalClient").unwrap_or("").trim();
        let port = tag(&response, "NewInternalPort").unwrap_or("").trim();
        // Some routers (seen: Netgear RAX54v2) answer an empty entry instead of error 714.
        if client.is_empty() || port.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!("{client}:{port}").parse().with_context(
            || format!("the router said '{client}' port '{port}'"),
        )?))
    }

    fn soap(&self, action: &str, args: &[(&str, String)]) -> Result<String, UpnpError> {
        let arguments: String = args
            .iter()
            .map(|(name, value)| format!("<{name}>{}</{name}>", escape(value)))
            .collect();
        let body = format!(
            "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{service}\">{arguments}</u:{action}></s:Body></s:Envelope>",
            service = self.service
        );
        let soap_action = format!("\"{}#{action}\"", self.service);
        let (status, response) = request(
            &self.control,
            "POST",
            &[
                ("Content-Type", "text/xml; charset=\"utf-8\""),
                ("SOAPAction", &soap_action),
            ],
            &body,
            Duration::from_secs(3),
        )?;
        if status == 200 {
            return Ok(response);
        }
        match tag(&response, "errorCode").and_then(|c| c.trim().parse().ok()) {
            Some(code) => Err(UpnpError::Fault {
                code,
                description: tag(&response, "errorDescription")
                    .unwrap_or("no reason given")
                    .trim()
                    .to_string(),
            }),
            None => Err(UpnpError::Failed(anyhow!(
                "the router answered HTTP {status}"
            ))),
        }
    }
}

/// A header's value in an SSDP answer, by name in any case.
fn header(message: &str, name: &str) -> Option<String> {
    message.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
    })
}

/// The WAN connection service's type and control URL in a device description.
fn find_service(description: &str) -> Option<(String, String)> {
    let services: Vec<&str> = description.split("<service>").skip(1).collect();
    SERVICES.iter().find_map(|wanted| {
        services.iter().find_map(|block| {
            let block = block.split("</service>").next()?;
            let kind = tag(block, "serviceType")?.trim();
            if !kind.contains(wanted) {
                return None;
            }
            Some((
                kind.to_string(),
                tag(block, "controlURL")?.trim().to_string(),
            ))
        })
    })
}

/// The text of the first element called `name`, with or without a namespace prefix.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let end = after.find('>')?;
        let element = after[..end].split_whitespace().next().unwrap_or("");
        let local = element.rsplit(':').next().unwrap_or(element);
        if local == name && !element.starts_with('/') && !after[..end].ends_with('/') {
            let content = &after[end + 1..];
            return content.find("</").map(|close| &content[..close]);
        }
        rest = &after[end + 1..];
    }
    None
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake router for tests: answers SSDP on a UDP socket and UPnP on HTTP, both on
    //! 127.0.0.1, and records the mappings it was asked for.

    use std::collections::HashMap;
    use std::net::{SocketAddr, UdpSocket};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use tiny_http::{Header, Response, Server};

    use super::tag;

    #[derive(Default)]
    pub struct Router {
        /// (protocol, external port) -> (internal port, lease)
        pub mappings: Mutex<HashMap<(String, u16), (u16, u32)>>,
        /// External ports forwarded to another device.
        pub taken: Mutex<Vec<(String, u16)>>,
        pub only_permanent: bool,
        pub external_ip: String,
        /// Answers an empty entry for a port that is not forwarded, as some routers do,
        /// instead of error 714.
        pub empty_entries: bool,
    }

    /// Starts the fake router; returns where to send SSDP searches.
    pub fn start(router: Arc<Router>) -> SocketAddr {
        let http = Server::http("127.0.0.1:0").unwrap();
        let http_port = http.server_addr().to_ip().unwrap().port();
        let ssdp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let ssdp_addr = ssdp.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok((_, from)) = ssdp.recv_from(&mut buf) {
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nLocation: http://127.0.0.1:{http_port}/desc/root.xml\r\n\r\n"
                );
                let _ = ssdp.send_to(answer.as_bytes(), from);
            }
        });
        thread::spawn(move || {
            for mut request in http.incoming_requests() {
                let url = request.url().to_string();
                let mut body = String::new();
                let _ = request.as_reader().read_to_string(&mut body);
                let action = request
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("SOAPAction"))
                    .map(|h| h.value.to_string())
                    .unwrap_or_default();
                let (status, reply) = if url == "/desc/root.xml" {
                    (200, DESCRIPTION.to_string())
                } else {
                    answer(&router, &action, &body)
                };
                let _ = request.respond(
                    Response::from_string(reply)
                        .with_status_code(status)
                        .with_header(Header::from_bytes("Content-Type", "text/xml").unwrap()),
                );
            }
        });
        ssdp_addr
    }

    fn answer(router: &Router, action: &str, body: &str) -> (u16, String) {
        let arg = |name| tag(body, name).unwrap_or("").to_string();
        let fault = |code: u32| {
            (
                500,
                format!(
                    "<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>{code}</errorCode><errorDescription>Fake</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
                ),
            )
        };
        if action.ends_with("#GetExternalIPAddress\"") {
            return (
                200,
                format!(
                    "<s:Envelope><s:Body><u:GetExternalIPAddressResponse><NewExternalIPAddress>{}</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>",
                    router.external_ip
                ),
            );
        }
        let key = (
            arg("NewProtocol"),
            arg("NewExternalPort").parse().unwrap_or(0),
        );
        if action.ends_with("#AddPortMapping\"") {
            let lease: u32 = arg("NewLeaseDuration").parse().unwrap_or(0);
            if router.taken.lock().unwrap().contains(&key) {
                return fault(super::CONFLICT);
            }
            if router.only_permanent && lease != 0 {
                return fault(super::ONLY_PERMANENT);
            }
            let internal = arg("NewInternalPort").parse().unwrap_or(0);
            router
                .mappings
                .lock()
                .unwrap()
                .insert(key, (internal, lease));
            return (200, "<s:Envelope/>".into());
        }
        if action.ends_with("#GetSpecificPortMappingEntry\"") {
            return match router.mappings.lock().unwrap().get(&key) {
                Some((internal, _)) => (
                    200,
                    format!(
                        "<s:Envelope><s:Body><u:GetSpecificPortMappingEntryResponse><NewInternalPort>{internal}</NewInternalPort><NewInternalClient>127.0.0.1</NewInternalClient></u:GetSpecificPortMappingEntryResponse></s:Body></s:Envelope>"
                    ),
                ),
                None if router.empty_entries => (
                    200,
                    "<s:Envelope><s:Body><u:GetSpecificPortMappingEntryResponse><NewInternalPort></NewInternalPort><NewInternalClient></NewInternalClient></u:GetSpecificPortMappingEntryResponse></s:Body></s:Envelope>".into(),
                ),
                None => fault(super::NO_SUCH_ENTRY),
            };
        }
        if action.ends_with("#DeletePortMapping\"") {
            return match router.mappings.lock().unwrap().remove(&key) {
                Some(_) => (200, "<s:Envelope/>".into()),
                None => fault(714),
            };
        }
        fault(401)
    }

    const DESCRIPTION: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
 <device>
  <deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
  <friendlyName>Test Router</friendlyName>
  <deviceList><device>
   <deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType>
   <deviceList><device>
    <deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType>
    <serviceList>
     <service>
      <serviceType>urn:schemas-upnp-org:service:WANCommonInterfaceConfig:1</serviceType>
      <controlURL>/ctl/CmnIfCfg</controlURL>
     </service>
     <service>
      <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>
      <controlURL>/ctl/IPConn</controlURL>
     </service>
    </serviceList>
   </device></deviceList>
  </device></deviceList>
 </device>
</root>"#;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn reads_router_descriptions_and_answers() {
        let description = "<root><device><friendlyName>Box</friendlyName><serviceList>\
            <service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/l3f</controlURL></service>\
            <service><serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType><controlURL>/ppp</controlURL></service>\
            <service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ip</controlURL></service>\
            </serviceList></device></root>";
        // An IP connection is preferred to a PPP one.
        assert_eq!(
            find_service(description),
            Some((
                "urn:schemas-upnp-org:service:WANIPConnection:1".into(),
                "/ip".into()
            ))
        );
        assert_eq!(tag(description, "friendlyName"), Some("Box"));
        let answer = "<s:Envelope><s:Body><u:GetExternalIPAddressResponse xmlns:u=\"x\">\
            <NewExternalIPAddress>203.0.113.7</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>";
        assert_eq!(tag(answer, "NewExternalIPAddress"), Some("203.0.113.7"));
        assert_eq!(
            header("HTTP/1.1 200 OK\r\nlocation: http://x/y\r\n", "LOCATION"),
            Some("http://x/y".into())
        );
    }

    #[test]
    fn finds_a_router_and_forwards_ports() {
        let router = Arc::new(fake::Router {
            external_ip: "203.0.113.7".into(),
            ..Default::default()
        });
        let ssdp = fake::start(router.clone());
        let gateway =
            discover_at("127.0.0.1".parse().unwrap(), ssdp, Duration::from_secs(2)).unwrap();
        assert_eq!(gateway.name, "Test Router");
        assert_eq!(
            gateway.external_ip().unwrap(),
            "203.0.113.7".parse::<IpAddr>().unwrap()
        );
        assert_eq!(gateway.forwarded_to(Protocol::Tcp, 47800).unwrap(), None);
        gateway.add_port(Protocol::Tcp, 47800, 47800, 3600).unwrap();
        assert_eq!(
            gateway.forwarded_to(Protocol::Tcp, 47800).unwrap(),
            Some("127.0.0.1:47800".parse().unwrap())
        );
        assert_eq!(
            router.mappings.lock().unwrap().get(&("TCP".into(), 47800)),
            Some(&(47800, 3600))
        );
        gateway.remove_port(Protocol::Tcp, 47800).unwrap();
        assert!(router.mappings.lock().unwrap().is_empty());
        match gateway.remove_port(Protocol::Tcp, 47800) {
            Err(UpnpError::Fault { code: 714, .. }) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_description_on_another_machine_is_not_followed() {
        // The search was answered from 127.0.0.1, but the description points elsewhere.
        let error = gateway(
            "http://192.0.2.9:49000/desc.xml",
            "127.0.0.1".parse().unwrap(),
            Duration::from_millis(200),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("pointed at"), "{error}");
        // And an answer from outside the LAN is not trusted at all.
        let error = gateway(
            "http://203.0.113.7/desc.xml",
            "203.0.113.7".parse().unwrap(),
            Duration::from_millis(200),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("not on this network"), "{error}");
    }

    #[test]
    fn an_empty_entry_means_not_forwarded() {
        let router = Arc::new(fake::Router {
            external_ip: "203.0.113.7".into(),
            empty_entries: true,
            ..Default::default()
        });
        let ssdp = fake::start(router);
        let gateway =
            discover_at("127.0.0.1".parse().unwrap(), ssdp, Duration::from_secs(2)).unwrap();
        assert_eq!(gateway.forwarded_to(Protocol::Udp, 47800).unwrap(), None);
    }
}
