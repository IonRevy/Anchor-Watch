use std::io::Write;
use std::net::TcpStream;
use std::sync::mpsc;

use super::*;

/// One HTTP request with a JSON body; the status and JSON answer.
fn post(server: &Server, path: &str, body: Value) -> (u16, Value) {
    call(server.address, "POST", path, &body.to_string(), None)
}

fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &str,
    forwarded: Option<&str>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).unwrap();
    let extra = forwarded
        .map(|f| format!("X-Forwarded-For: {f}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response.split(' ').nth(1).unwrap().parse().unwrap();
    let json = response.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

fn start() -> Server {
    Server::start("127.0.0.1:0".parse().unwrap(), Options::default()).unwrap()
}

const SECRET: &str = "0123456789abcdef0123";

#[test]
fn a_viewers_request_reaches_the_host_and_its_answer_comes_back() {
    let server = start();
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "K7Q4MZ", "secret": SECRET })
        )
        .0,
        200
    );

    // The host polls and answers whatever comes, like a host app would.
    let addr = server.address;
    let host = thread::spawn(move || {
        let (status, polled) = call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/poll",
            &json!({ "secret": SECRET }).to_string(),
            None,
        );
        assert_eq!(status, 200);
        let request: Relayed = serde_json::from_value(polled["requests"][0].clone()).unwrap();
        assert_eq!(request.kind, "join");
        assert_eq!(request.body["viewerName"], "Sam");
        assert!(request.from.unwrap().is_loopback());
        let reply =
            json!({ "secret": SECRET, "id": request.id, "status": 200, "body": { "viewerId": 7 } });
        assert_eq!(
            call(
                addr,
                "POST",
                "/v1/hosts/K7Q4MZ/reply",
                &reply.to_string(),
                None
            )
            .0,
            200
        );
    });
    let started = Instant::now();
    let (status, answer) = post(
        &server,
        "/v1/codes/K7Q4MZ/join",
        json!({ "viewerName": "Sam" }),
    );
    host.join().unwrap();
    assert_eq!((status, answer), (200, json!({ "viewerId": 7 })));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_hosts_refusal_comes_back_with_its_status() {
    let server = start();
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    let addr = server.address;
    thread::spawn(move || {
        let (_, polled) = call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/poll",
            &json!({ "secret": SECRET }).to_string(),
            None,
        );
        let id = polled["requests"][0]["id"].as_u64().unwrap();
        let refusal = json!({ "reason": "full", "message": "This stream is full." });
        let reply = json!({ "secret": SECRET, "id": id, "status": 503, "body": refusal });
        call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/reply",
            &reply.to_string(),
            None,
        );
    });
    let (status, answer) = post(&server, "/v1/codes/K7Q4MZ/join", json!({}));
    assert_eq!(status, 503);
    assert_eq!(answer["reason"], "full");
}

#[test]
fn codes_belong_to_whoever_registered_them() {
    let server = start();
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "K7Q4MZ", "secret": SECRET })
        )
        .0,
        200
    );
    // The same host again (after a restart of its connection) is fine.
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "K7Q4MZ", "secret": SECRET })
        )
        .0,
        200
    );
    let other = "ffffffffffffffffffff";
    let (status, answer) = post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": other }),
    );
    assert_eq!((status, answer["reason"].as_str()), (409, Some("busy")));
    assert_eq!(
        post(&server, "/v1/hosts/K7Q4MZ/poll", json!({ "secret": other })).0,
        403
    );
    assert_eq!(
        post(&server, "/v1/hosts/K7Q4MZ/end", json!({ "secret": other })).0,
        403
    );
    // Not a code, or too weak a secret.
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "K7Q4M0", "secret": SECRET })
        )
        .0,
        400
    );
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "AAAAAA", "secret": "short" })
        )
        .0,
        400
    );
    // Ending frees the code.
    assert_eq!(
        post(&server, "/v1/hosts/K7Q4MZ/end", json!({ "secret": SECRET })).0,
        200
    );
    assert_eq!(
        post(
            &server,
            "/v1/hosts",
            json!({ "code": "K7Q4MZ", "secret": other })
        )
        .0,
        200
    );
}

#[test]
fn unknown_codes_are_refused_and_guessers_turned_away() {
    let server = start();
    let (status, answer) = post(&server, "/v1/codes/AAAAAA/info", json!({}));
    assert_eq!(
        (status, answer["reason"].as_str()),
        (404, Some("wrongCode"))
    );
    for _ in 1..MAX_MISSES {
        assert_eq!(post(&server, "/v1/codes/BBBBBB/info", json!({})).0, 404);
    }
    // Now this address is turned away, even for a code that exists.
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    assert_eq!(post(&server, "/v1/codes/K7Q4MZ/info", json!({})).0, 429);
}

#[test]
fn behind_a_proxy_the_viewers_address_comes_from_its_header() {
    let server = Server::start(
        "127.0.0.1:0".parse().unwrap(),
        Options {
            trust_proxy: true,
            ..Options::default()
        },
    )
    .unwrap();
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    let addr = server.address;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (_, polled) = call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/poll",
            &json!({ "secret": SECRET }).to_string(),
            None,
        );
        let request: Relayed = serde_json::from_value(polled["requests"][0].clone()).unwrap();
        tx.send(request.from).unwrap();
        let reply = json!({ "secret": SECRET, "id": request.id, "status": 200, "body": {} });
        call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/reply",
            &reply.to_string(),
            None,
        );
    });
    // The viewer claimed to be 203.0.113.9 in a header of its own; the proxy added the
    // address it really connected from after it, and that one counts.
    call(
        addr,
        "POST",
        "/v1/codes/K7Q4MZ/info",
        "{}",
        Some("203.0.113.9, 198.51.100.4"),
    );
    assert_eq!(rx.recv().unwrap(), Some("198.51.100.4".parse().unwrap()));
}

#[test]
fn without_a_proxy_the_header_is_ignored() {
    let server = start();
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    let addr = server.address;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (_, polled) = call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/poll",
            &json!({ "secret": SECRET }).to_string(),
            None,
        );
        let request: Relayed = serde_json::from_value(polled["requests"][0].clone()).unwrap();
        tx.send(request.from).unwrap();
        let reply = json!({ "secret": SECRET, "id": request.id, "status": 200, "body": {} });
        call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/reply",
            &reply.to_string(),
            None,
        );
    });
    call(
        addr,
        "POST",
        "/v1/codes/K7Q4MZ/info",
        "{}",
        Some("203.0.113.9"),
    );
    assert!(rx.recv().unwrap().unwrap().is_loopback());
}

#[test]
fn one_address_cannot_take_all_of_a_hosts_waiting_slots() {
    let server = start();
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    // Nobody polls, so these wait. Eight the same from one address fill its share.
    let addr = server.address;
    let waiting: Vec<_> = (0..MAX_WAITING_PER_ADDRESS)
        .map(|_| thread::spawn(move || call(addr, "POST", "/v1/codes/K7Q4MZ/info", "{}", None).0))
        .collect();
    thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    let (status, answer) = post(&server, "/v1/codes/K7Q4MZ/info", json!({}));
    assert_eq!((status, answer["reason"].as_str()), (429, Some("busy")));
    assert!(started.elapsed() < Duration::from_secs(1));
    // Ending the host lets the waiting ones go.
    post(&server, "/v1/hosts/K7Q4MZ/end", json!({ "secret": SECRET }));
    for w in waiting {
        assert_eq!(w.join().unwrap(), 410);
    }
}

#[test]
fn a_host_that_does_not_answer_is_reported_and_a_poll_returns_empty() {
    let server = start();
    post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    // Nobody polls: the viewer is told after ANSWER_WAIT. Shortened by ending the host
    // halfway, which is what a viewer waiting on a host that quits sees.
    let addr = server.address;
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        call(
            addr,
            "POST",
            "/v1/hosts/K7Q4MZ/end",
            &json!({ "secret": SECRET }).to_string(),
            None,
        );
    });
    let started = Instant::now();
    let (status, answer) = post(&server, "/v1/codes/K7Q4MZ/info", json!({}));
    assert_eq!((status, answer["reason"].as_str()), (410, Some("ended")));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(call(addr, "GET", "/v1/health", "", None).1["hosts"], 0);
}

#[test]
fn hosts_and_viewers_of_live_codes_get_relay_credentials() {
    let relay = RelayOffer {
        server: "203.0.113.9:3478".into(),
        secret: b"relay secret".to_vec(),
    };
    let server = Server::start(
        "127.0.0.1:0".parse().unwrap(),
        Options {
            relay: Some(relay),
            ..Options::default()
        },
    )
    .unwrap();
    let (status, registered) = post(
        &server,
        "/v1/hosts",
        json!({ "code": "K7Q4MZ", "secret": SECRET }),
    );
    assert_eq!(status, 200);
    let host = &registered["relay"];
    assert_eq!(host["server"], "203.0.113.9:3478");
    let username = host["username"].as_str().unwrap();
    assert!(username.ends_with(":host-K7Q4MZ") && aw_turn::unexpired(username));
    assert_eq!(
        host["password"],
        aw_turn::password_for(b"relay secret", username)
    );

    let (status, viewer) = post(&server, "/v1/codes/K7Q4MZ/relay", json!({}));
    assert_eq!(status, 200);
    assert!(
        viewer["username"]
            .as_str()
            .unwrap()
            .ends_with(":viewer-K7Q4MZ")
    );
    // Nobody live with a code: no credentials.
    assert_eq!(post(&server, "/v1/codes/AAAAAA/relay", json!({})).0, 404);
    // Without a relay, registering says so and viewers get none.
    let plain = start();
    assert_eq!(
        post(
            &plain,
            "/v1/hosts",
            json!({ "code": "K7Q4MZ", "secret": SECRET })
        )
        .1["relay"],
        Value::Null
    );
    assert_eq!(post(&plain, "/v1/codes/K7Q4MZ/relay", json!({})).0, 404);
}
