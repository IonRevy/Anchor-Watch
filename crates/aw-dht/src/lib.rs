//! Finding friends through the BitTorrent Mainline DHT, which nobody runs and every
//! torrent client takes part in. No server of ours is involved.
//!
//! Every profile has a **discovery key** (ed25519, which is what the DHT's signed
//! records use; BEP 44). Under it the node publishes its address record: where it can
//! be reached, encrypted so that only its friends can read it, signed by the key so
//! nobody can plant a false one, with a number that only ever goes up so an older copy
//! never wins. A friend who cannot reach the node any other way looks the record up by
//! the key, which it got with the friendship.
//!
//! The same mechanism, with a **salt** per pair of nodes, is a mailbox: a node that
//! wants another to send to it right now (so both routers open at once) leaves a note
//! under its own key and a salt made from both IDs; the other side looks there every
//! so often while it cannot reach the first.
//!
//! Records last a couple of hours on the DHT, so they are published again every hour
//! and whenever they change. The client starts in client mode and serves nothing; the
//! library it is built on (`mainline`) may switch to serving other nodes' queries and
//! records after a while, when it finds this PC reachable from the internet, which a
//! PC behind a home router usually is not. There is no setting against that in the
//! library today.

use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use futures_executor::block_on;
use mainline::async_dht::AsyncDht;
use mainline::{Dht as Mainline, MutableItem, SigningKey};

/// Records are at most this long on the DHT (BEP 44).
/// (BEP 44 allows 1000 bytes of the value as it is encoded, which for a byte string
/// includes its length prefix, `996:`; nodes built on libtorrent count it that way.)
pub const MAX_VALUE: usize = 996;
/// How often a record is published again while nothing changed (records last a couple
/// of hours on the DHT).
pub const REPUBLISH_EVERY: Duration = Duration::from_secs(3600);

/// A node's discovery key: the ed25519 pair its records are signed with, made from a
/// 32-byte seed kept with the node's other keys.
pub struct DiscoveryKey {
    signing: SigningKey,
}

impl DiscoveryKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(seed),
        }
    }

    /// The public half: what friends look a node up by.
    pub fn public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }
}

/// What was found under a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub seq: i64,
    pub value: Vec<u8>,
}

/// How the client is started.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// Nodes to join the network through, instead of the well-known ones (tests).
    pub bootstrap: Option<Vec<String>>,
    /// Bind to this address only (tests use 127.0.0.1).
    pub bind: Option<Ipv4Addr>,
}

/// A client on the Mainline DHT. Starting one joins the network, which takes a few
/// seconds; dropping it leaves.
pub struct Dht {
    inner: AsyncDht,
}

impl Dht {
    pub fn start(settings: &Settings) -> Result<Self> {
        let mut builder = Mainline::builder();
        if let Some(nodes) = &settings.bootstrap {
            builder.bootstrap(nodes);
        }
        if let Some(bind) = settings.bind {
            builder.bind_address(bind);
        }
        let inner = builder.build().context("could not start the DHT client")?;
        Ok(Self {
            inner: inner.as_async(),
        })
    }

    /// Publishes `value` under `key` (and `salt`, for a mailbox), as record number
    /// `seq`: a later number replaces an earlier one everywhere. `value` must be at
    /// most [`MAX_VALUE`] bytes. Blocks until enough nodes have it, or it fails.
    pub fn publish(
        &self,
        key: &DiscoveryKey,
        seq: i64,
        value: &[u8],
        salt: Option<&[u8]>,
    ) -> Result<()> {
        if value.len() > MAX_VALUE {
            return Err(anyhow!(
                "the record is {} bytes; the DHT takes at most {MAX_VALUE}",
                value.len()
            ));
        }
        let item = MutableItem::new(key.signing.clone(), value, seq, salt);
        // No compare-and-swap: this key has one writer, and the nodes take whichever
        // number is highest. Naming the record this one replaces would make them refuse
        // it whenever they still hold an older one (a publish that failed, or that was
        // never made, in between), and go on refusing until that one runs out.
        block_on(self.inner.put_mutable(item, None))
            .map_err(|e| anyhow!("the DHT did not take the record: {e}"))?;
        Ok(())
    }

    /// The latest record under `public` (and `salt`), if any node of the network has
    /// one. Blocks for up to a few seconds.
    pub fn lookup(&self, public: &[u8; 32], salt: Option<&[u8]>) -> Option<Found> {
        let item = block_on(self.inner.get_mutable_most_recent(public, salt))?;
        Some(Found {
            seq: item.seq(),
            value: item.value().to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use mainline::Testnet;

    use super::*;

    fn client(testnet: &Testnet) -> Dht {
        Dht::start(&Settings {
            bootstrap: Some(testnet.bootstrap.clone()),
            bind: Some(Ipv4Addr::LOCALHOST),
        })
        .unwrap()
    }

    #[test]
    fn a_record_published_by_one_client_is_found_by_another_and_the_latest_wins() {
        let testnet = Testnet::builder(4).build().unwrap();
        let (a, b) = (client(&testnet), client(&testnet));
        let key = DiscoveryKey::from_seed(&[7; 32]);
        assert_ne!(key.public(), DiscoveryKey::from_seed(&[8; 32]).public());
        assert!(
            b.lookup(&key.public(), None).is_none(),
            "nothing published yet"
        );
        a.publish(&key, 1, b"at 203.0.113.7", None).unwrap();
        let found = b.lookup(&key.public(), None).expect("the record");
        assert_eq!(
            found,
            Found {
                seq: 1,
                value: b"at 203.0.113.7".to_vec()
            }
        );
        a.publish(&key, 2, b"moved to 198.51.100.9", None).unwrap();
        let found = b.lookup(&key.public(), None).expect("the record");
        assert_eq!(found.seq, 2);
        assert_eq!(found.value, b"moved to 198.51.100.9");
        // A mailbox under a salt is kept apart from the record.
        a.publish(&key, 1, b"punch me", Some(b"for b")).unwrap();
        assert_eq!(
            b.lookup(&key.public(), Some(b"for b")).map(|f| f.value),
            Some(b"punch me".to_vec())
        );
        assert_eq!(b.lookup(&key.public(), None).map(|f| f.seq), Some(2));
        // Too long a record is refused before it goes anywhere.
        assert!(a.publish(&key, 3, &[0u8; MAX_VALUE + 1], None).is_err());
    }
}
