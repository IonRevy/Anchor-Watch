//! Notices what breaks a connection before silence shows it: this PC's address changing
//! (Wi-Fi to Ethernet, a new DHCP lease, a VPN coming up), the network going away and
//! coming back, and the PC waking from sleep. Viewers then rejoin at once instead of
//! after seconds of silence and a backoff; the host moves its media to the new address.

use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// How often the watcher looks.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// A look this much later than due means the app stalled that long (the PC was awake).
const WAKE_GAP: Duration = Duration::from_secs(5);
/// Asleep for at least this long between two looks counts as having slept.
const SLEPT_AT_LEAST: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetEvent {
    /// The address this PC reaches the internet from changed.
    AddressChanged { from: IpAddr, to: IpAddr },
    /// No network any more: no route but loopback.
    Lost,
    /// The network is back, on this address.
    Back(IpAddr),
    /// The PC slept, or stalled, for about this long.
    Woke(Duration),
}

/// Two clocks that only go forward, read at the same moment: one that counts while the
/// PC sleeps and one that does not. What the first gained on the second is how long the
/// PC slept. Neither follows the wall clock, so setting the time (or a time sync) is not
/// mistaken for a wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clocks {
    /// Since the PC started, sleep included.
    pub total: Duration,
    /// Since the PC started, sleep left out.
    pub awake: Duration,
}

impl Clocks {
    #[cfg(windows)]
    pub fn now() -> Self {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Milliseconds since the PC started, counting through sleep.
            fn GetTickCount64() -> u64;
            /// 100 ns units since the PC started, not counting sleep.
            fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
        }
        let mut awake = 0u64;
        // SAFETY: both take no input but the pointer to `awake`, which is valid.
        let (total, ok) = unsafe { (GetTickCount64(), QueryUnbiasedInterruptTime(&mut awake)) };
        let total = Duration::from_millis(total);
        Self {
            total,
            // Without the second clock nothing can be told of sleep: as if there was none.
            awake: if ok != 0 {
                Duration::from_nanos(awake.saturating_mul(100))
            } else {
                total
            },
        }
    }

    #[cfg(target_os = "macos")]
    pub fn now() -> Self {
        #[repr(C)]
        struct Timespec {
            seconds: i64,
            nanoseconds: i64,
        }
        /// Since the Mac started, counting through sleep.
        const CLOCK_MONOTONIC: u32 = 6;
        /// Since the Mac started, not counting sleep.
        const CLOCK_UPTIME_RAW: u32 = 8;
        unsafe extern "C" {
            fn clock_gettime(clock: u32, time: *mut Timespec) -> i32;
        }
        let read = |clock| {
            let mut time = Timespec { seconds: 0, nanoseconds: 0 };
            // SAFETY: it takes no input but the pointer to `time`, which is valid.
            let ok = unsafe { clock_gettime(clock, &mut time) } == 0;
            ok.then(|| Duration::new(time.seconds.max(0) as u64, time.nanoseconds.clamp(0, 999_999_999) as u32))
        };
        let total = read(CLOCK_MONOTONIC).unwrap_or_default();
        Self {
            total,
            // Without the second clock nothing can be told of sleep: as if there was none.
            awake: read(CLOCK_UPTIME_RAW).unwrap_or(total),
        }
    }
}

/// Spots events between one look at the clocks and the address and the next.
pub struct Detector {
    address: IpAddr,
    clocks: Clocks,
    interval: Duration,
}

impl Detector {
    pub fn new(address: IpAddr, clocks: Clocks, interval: Duration) -> Self {
        Self {
            address,
            clocks,
            interval,
        }
    }

    pub fn look(&mut self, address: IpAddr, clocks: Clocks) -> Vec<NetEvent> {
        let mut events = Vec::new();
        let total = clocks.total.saturating_sub(self.clocks.total);
        let awake = clocks.awake.saturating_sub(self.clocks.awake);
        // Slept: the clock that counts through sleep moved further than the one that
        // does not. Stalled: awake, but this look came long after it was due.
        let slept = total.saturating_sub(awake);
        if slept >= SLEPT_AT_LEAST {
            events.push(NetEvent::Woke(slept));
        } else if awake > self.interval + WAKE_GAP {
            events.push(NetEvent::Woke(awake));
        }
        let (was_up, is_up) = (!self.address.is_loopback(), !address.is_loopback());
        match (was_up, is_up) {
            (true, false) => events.push(NetEvent::Lost),
            (false, true) => events.push(NetEvent::Back(address)),
            (true, true) if address != self.address => events.push(NetEvent::AddressChanged {
                from: self.address,
                to: address,
            }),
            _ => {}
        }
        self.address = address;
        self.clocks = clocks;
        events
    }
}

/// A thread that looks every second and tells every listener.
pub struct NetWatch {
    listeners: Arc<Mutex<Vec<Sender<NetEvent>>>>,
}

impl NetWatch {
    fn start() -> Self {
        let listeners: Arc<Mutex<Vec<Sender<NetEvent>>>> = Arc::default();
        {
            let listeners = listeners.clone();
            let _ = thread::Builder::new()
                .name("network watch".into())
                .spawn(move || {
                    let mut detector =
                        Detector::new(crate::rtc::host_ip(), Clocks::now(), LOOK_EVERY);
                    // For as long as the app runs: the watcher is the process's one.
                    loop {
                        thread::sleep(LOOK_EVERY);
                        let events = detector.look(crate::rtc::host_ip(), Clocks::now());
                        for event in events {
                            listeners.lock().unwrap().retain(|l| l.send(event).is_ok());
                        }
                    }
                });
        }
        Self { listeners }
    }

    /// The one watcher for this process, started on first use.
    pub fn global() -> &'static NetWatch {
        static WATCH: OnceLock<NetWatch> = OnceLock::new();
        WATCH.get_or_init(NetWatch::start)
    }

    /// Every event from now on. Dropping the receiver unsubscribes.
    pub fn subscribe(&self) -> Receiver<NetEvent> {
        let (tx, rx) = mpsc::channel();
        self.listeners.lock().unwrap().push(tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(total_ms: u64, awake_ms: u64) -> Clocks {
        Clocks {
            total: Duration::from_millis(total_ms),
            awake: Duration::from_millis(awake_ms),
        }
    }

    #[test]
    fn address_changes_loss_and_return_are_told_apart() {
        let (lan, wifi, none): (IpAddr, IpAddr, IpAddr) = (
            "192.168.1.20".parse().unwrap(),
            "10.0.0.82".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
        );
        let mut now = 50_000;
        let mut d = Detector::new(lan, at(now, now), LOOK_EVERY);
        let mut step = |address| {
            now += 1000;
            d.look(address, at(now, now))
        };
        assert_eq!(step(lan), []);
        assert_eq!(
            step(wifi),
            [NetEvent::AddressChanged {
                from: lan,
                to: wifi
            }]
        );
        assert_eq!(step(none), [NetEvent::Lost]);
        assert_eq!(step(none), []);
        assert_eq!(step(lan), [NetEvent::Back(lan)]);
    }

    #[test]
    fn sleep_and_a_stall_are_wakes_and_nothing_else_is() {
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        // Asleep for a minute between two looks: the clock that counts sleep ran on.
        let mut d = Detector::new(lan, at(10_000, 10_000), LOOK_EVERY);
        assert_eq!(
            d.look(lan, at(71_000, 11_000)),
            [NetEvent::Woke(Duration::from_secs(60))]
        );
        // The next look, a second later, is quiet again.
        assert_eq!(d.look(lan, at(72_000, 12_000)), []);
        // Awake, but the look came ten seconds late (the app was starved): a wake too.
        assert_eq!(
            d.look(lan, at(82_000, 22_000)),
            [NetEvent::Woke(Duration::from_secs(10))]
        );
        // A look a little late is not, and the wall clock is no part of it: setting the
        // time changes neither clock.
        assert_eq!(d.look(lan, at(85_000, 25_000)), []);
    }

    #[test]
    fn the_real_clocks_go_forward_together() {
        let a = Clocks::now();
        std::thread::sleep(Duration::from_millis(30));
        let b = Clocks::now();
        assert!(b.total >= a.total && b.awake > a.awake);
        // Awake all the while: the two gained about the same.
        let slept = (b.total - a.total).saturating_sub(b.awake - a.awake);
        assert!(slept < Duration::from_millis(500), "{slept:?}");
    }
}
