// SPDX-License-Identifier: GPL-3.0-or-later

//! This computer's own addresses, by which a sender, or where a message goes, is this computer or
//! another device. Read on a thread of its own, as a system call about the network can take long; the
//! OSC listeners and the senders of Network cues look at a copy.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// How often the addresses are read again.
const READ_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct OwnAddresses {
    list: Mutex<Vec<IpAddr>>,
    /// Raised by each change of `list`.
    changes: AtomicU64,
    /// Test support: the loopback address stands for another device.
    #[cfg(feature = "test-support")]
    loopback_is_a_device: std::sync::atomic::AtomicBool,
}

impl OwnAddresses {
    /// Reads them now and then on a thread of its own, until no one holds `self` any more.
    pub(super) fn follow(self: &Arc<Self>) -> io::Result<()> {
        let own = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("openlab-own-ips".into())
            .spawn(move || {
                while read_into(&own) {
                    std::thread::sleep(READ_EVERY);
                }
            })
            .map(drop)
    }

    /// Takes what was read; a list that could not be read leaves the last one.
    fn take(&self, read: io::Result<Vec<IpAddr>>) {
        let Ok(mut read) = read else { return };
        read.sort_unstable();
        read.dedup();
        let mut list = crate::lock(&self.list);
        if *list != read {
            *list = read;
            self.changes.fetch_add(1, Ordering::Release);
        }
    }

    /// Whether `ip` is in the list by now.
    #[cfg(feature = "test-support")]
    pub fn lists(&self, ip: IpAddr) -> bool {
        crate::lock(&self.list).contains(&ip)
    }

    /// The loopback address counts as another device's from now on, or no longer.
    #[cfg(feature = "test-support")]
    pub fn count_loopback_as_a_device(&self, on: bool) {
        self.loopback_is_a_device.store(on, Ordering::Release);
        self.changes.fetch_add(1, Ordering::Release);
    }
}

/// `false`: no one wants them any more.
fn read_into(own: &Weak<OwnAddresses>) -> bool {
    if own.strong_count() == 0 {
        return false;
    }
    // Not held while the system is asked.
    let read = read();
    own.upgrade().map(|own| own.take(read)).is_some()
}

fn read() -> io::Result<Vec<IpAddr>> {
    Ok(if_addrs::get_if_addrs()?
        .iter()
        .map(|interface| interface.ip())
        .collect())
}

/// A copy of [`OwnAddresses`] of whoever asks.
#[derive(Debug, Default)]
pub(crate) struct OwnCopy {
    list: Vec<IpAddr>,
    seen: u64,
    loopback_is_a_device: bool,
}

impl OwnCopy {
    /// Takes over a change, if there was one: one read of a number otherwise.
    pub(crate) fn follow(&mut self, own: &OwnAddresses) {
        let changes = own.changes.load(Ordering::Acquire);
        if changes != self.seen {
            self.take(own, changes, &crate::lock(&own.list));
        }
    }

    /// As [`Self::follow`], for the control thread: a list that is just being changed is left for the
    /// next time.
    pub(crate) fn follow_unless_busy(&mut self, own: &OwnAddresses) {
        let changes = own.changes.load(Ordering::Acquire);
        if changes != self.seen
            && let Ok(list) = own.list.try_lock()
        {
            self.take(own, changes, &list);
        }
    }

    #[cfg_attr(not(feature = "test-support"), allow(unused_variables))]
    fn take(&mut self, own: &OwnAddresses, changes: u64, list: &Vec<IpAddr>) {
        self.seen = changes;
        self.list.clone_from(list);
        #[cfg(feature = "test-support")]
        {
            self.loopback_is_a_device = own.loopback_is_a_device.load(Ordering::Acquire);
        }
    }

    /// Which change it has: another number, another list.
    pub(crate) fn seen(&self) -> u64 {
        self.seen
    }

    /// Whether `ip` is this computer. The unspecified address is no sender's, and what is sent to it
    /// stays here.
    pub(crate) fn holds(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        if ip.is_unspecified() {
            return true;
        }
        if ip.is_loopback() {
            return !self.loopback_is_a_device;
        }
        self.list.contains(&ip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_address_counts_and_a_failed_read_keeps_the_last_list() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let own = OwnAddresses::default();
        let mut copy = OwnCopy::default();
        assert!(copy.holds(ip("127.0.0.1")) && copy.holds(ip("127.0.0.9")));
        assert!(copy.holds(ip("::1")) && !copy.holds(ip("10.0.0.5")));
        // Where a message may go: to this computer, and to every device of a network or group.
        assert!(copy.holds(ip("0.0.0.0")));
        assert!(!copy.holds(ip("255.255.255.255")) && !copy.holds(ip("239.1.2.3")));

        own.take(Ok(vec![ip("10.0.0.5"), ip("127.0.0.1")]));
        copy.follow(&own);
        assert!(copy.holds(ip("10.0.0.5")) && copy.holds(ip("::ffff:10.0.0.5")));
        assert!(!copy.holds(ip("10.0.0.6")));

        own.take(Err(io::Error::other("no")));
        copy.follow(&own);
        assert!(copy.holds(ip("10.0.0.5")), "the last list is kept");

        own.take(Ok(vec![ip("10.0.0.6")]));
        copy.follow(&own);
        assert!(copy.holds(ip("10.0.0.6")) && !copy.holds(ip("10.0.0.5")));
    }

    #[test]
    fn the_system_gives_the_loopback_address_and_the_thread_ends_with_its_owner() {
        assert!(read().unwrap().iter().any(IpAddr::is_loopback));
        let own = Arc::new(OwnAddresses::default());
        let weak = Arc::downgrade(&own);
        assert!(read_into(&weak));
        assert!(own.changes.load(Ordering::Acquire) > 0);
        drop(own);
        assert!(!read_into(&weak));
    }
}
