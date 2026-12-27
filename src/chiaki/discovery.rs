//! Finding the consoles on the network, and waking a sleeping one.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::net::Ipv4Addr;
use std::ptr;
use std::sync::{Arc, Mutex};

use super::{Log, Result, c_string, check, sys, text};
use crate::console::{Console, Kind, State};

const HOSTS_MAX: usize = 16;
const HOST_DROP_PINGS: u64 = 3;
const PING_MS: u64 = 500;

/// Watches the network for consoles and hands every change to the callback on
/// the library's own thread, until the discovery is dropped.
pub(crate) struct Discovery {
    _services: Vec<Service>,
}

impl Discovery {
    /// Ping every network this computer is on, each at its own broadcast address, since some
    /// systems refuse the global one when they have more than one network.
    pub(crate) fn start(
        log: &Arc<Log>,
        on_change: impl FnMut(Vec<Console>) + Send + 'static,
    ) -> Result<Self> {
        let addresses = broadcast_addresses();
        let merged = Arc::new(Mutex::new(Merged {
            found: vec![Vec::new(); addresses.len()],
            on_change: Box::new(on_change),
        }));
        let services = addresses
            .into_iter()
            .enumerate()
            .map(|(index, address)| {
                let merged = Arc::clone(&merged);
                Service::start(Arc::clone(log), address, move |consoles| {
                    if let Ok(mut merged) = merged.lock() {
                        merged.report(index, consoles);
                    }
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            _services: services,
        })
    }
}

/// What each network found, and the callback that hears about all of them together.
struct Merged {
    found: Vec<Vec<Console>>,
    on_change: Box<dyn FnMut(Vec<Console>) + Send>,
}

impl Merged {
    fn report(&mut self, network: usize, consoles: Vec<Console>) {
        if let Some(slot) = self.found.get_mut(network) {
            *slot = consoles;
        }
        let mut all: Vec<Console> = Vec::new();
        for console in self.found.iter().flatten() {
            if !all.iter().any(|seen| seen.address == console.address) {
                all.push(console.clone());
            }
        }
        (self.on_change)(all);
    }
}

/// One libchiaki discovery service, pinging one broadcast address.
struct Service {
    raw: Box<sys::ChiakiDiscoveryService>,
    // We hold these so the pointers libchiaki keeps stay valid.
    _log: Arc<Log>,
    _callback: Box<Callback>,
}

/// A concrete type, so the library can hold a plain pointer to the closure.
struct Callback(Box<dyn FnMut(Vec<Console>) + Send>);

// SAFETY: only the owning thread calls into the service, chiaki reaches it from its own thread
// under the service's lock, and the closure it calls is Send.
unsafe impl Send for Service {}

impl Service {
    fn start(
        log: Arc<Log>,
        address: Ipv4Addr,
        on_change: impl FnMut(Vec<Console>) + Send + 'static,
    ) -> Result<Self> {
        let mut callback = Box::new(Callback(Box::new(on_change)));
        let mut send_addr = socket_address(address);
        // SAFETY: chiaki_discovery_service_init expects an all-zero service and fills it in.
        let mut service = Box::new(unsafe { zeroed::<sys::ChiakiDiscoveryService>() });
        // SAFETY: an all-zero options struct is what chiaki's own discovery manager starts from.
        let empty = unsafe { zeroed::<sys::ChiakiDiscoveryServiceOptions>() };
        let options = sys::ChiakiDiscoveryServiceOptions {
            hosts_max: HOSTS_MAX,
            host_drop_pings: HOST_DROP_PINGS,
            ping_ms: PING_MS,
            send_addr: ptr::from_mut(&mut send_addr),
            send_addr_size: size_of::<libc::sockaddr_in>(),
            cb: Some(changed),
            // We box the callback so its pointer stays valid however the structs move.
            cb_user: ptr::from_mut(&mut *callback).cast(),
            ..empty
        };
        // SAFETY: `service` is zeroed as required, `options` is filled in above, and chiaki only copies it.
        check(unsafe {
            sys::chiaki_discovery_service_init(
                ptr::from_mut(&mut *service),
                ptr::from_ref(&options).cast_mut(),
                log.raw(),
            )
        })?;
        Ok(Self {
            raw: service,
            _log: log,
            _callback: callback,
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: `start` initialized the service, and nothing touches it after this.
        unsafe { sys::chiaki_discovery_service_fini(ptr::from_mut(&mut *self.raw)) };
    }
}

/// Asks the console at `host` to wake from rest. `credential` is the
/// registration key read as a hex number.
pub(crate) fn wake(log: &Log, host: &str, credential: u64, ps5: bool) -> Result<()> {
    let host = c_string(host, "console address")?;
    // SAFETY: `log` and `host` are live, and a NULL discovery makes the function use a temporary one.
    check(unsafe {
        sys::chiaki_discovery_wakeup(log.raw(), ptr::null_mut(), host.as_ptr(), credential, ps5)
    })
}

/// The broadcast address of every IPv4 network this computer is on, or the global broadcast
/// address when none can be read.
fn broadcast_addresses() -> Vec<Ipv4Addr> {
    let mut addresses: Vec<Ipv4Addr> = Vec::new();
    for (address, netmask) in networks() {
        let broadcast = broadcast_of(address, netmask);
        if !addresses.contains(&broadcast) {
            addresses.push(broadcast);
        }
    }
    if addresses.is_empty() {
        addresses.push(Ipv4Addr::BROADCAST);
    }
    addresses
}

/// The address and netmask of every IPv4 network that is up, can broadcast and leaves this
/// computer.
fn networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut first: *mut libc::ifaddrs = ptr::null_mut();
    // SAFETY: getifaddrs fills `first` with a list we free below.
    if unsafe { libc::getifaddrs(&raw mut first) } != 0 {
        return Vec::new();
    }
    let mut networks = Vec::new();
    let mut next = first;
    // SAFETY: getifaddrs returned a valid list ending in NULL, freed only after this loop.
    while let Some(interface) = unsafe { next.as_ref() } {
        next = interface.ifa_next;
        let flags = interface.ifa_flags;
        let wanted = flags & libc::IFF_UP as u32 != 0
            && flags & libc::IFF_BROADCAST as u32 != 0
            && flags & libc::IFF_LOOPBACK as u32 == 0;
        // SAFETY: the list's addresses are live until freeifaddrs.
        let (address, netmask) = unsafe { (ipv4(interface.ifa_addr), ipv4(interface.ifa_netmask)) };
        if let (true, Some(address), Some(netmask)) = (wanted, address, netmask) {
            networks.push((address, netmask));
        }
    }
    // SAFETY: `first` came from getifaddrs and nothing reads the list after this.
    unsafe { libc::freeifaddrs(first) };
    networks
}

/// # Safety
/// `address` is NULL or points at a live socket address.
unsafe fn ipv4(address: *const libc::sockaddr) -> Option<Ipv4Addr> {
    // SAFETY: the caller holds the contract above.
    let family = unsafe { address.as_ref() }?.sa_family;
    if i32::from(family) != libc::AF_INET {
        return None;
    }
    // SAFETY: an AF_INET address is a sockaddr_in.
    let inet = unsafe { &*address.cast::<libc::sockaddr_in>() };
    Some(Ipv4Addr::from(u32::from_be(inet.sin_addr.s_addr)))
}

/// The broadcast address of the network `address` is on under `netmask`.
fn broadcast_of(address: Ipv4Addr, netmask: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(address) | !u32::from(netmask))
}

/// `address` as the socket address chiaki sends its pings to. The service fills in the port.
fn socket_address(address: Ipv4Addr) -> sys::sockaddr_storage {
    // SAFETY: sockaddr_in is a plain struct of integers, so all zeros is a valid unset address.
    let unset: libc::sockaddr_in = unsafe { zeroed() };
    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_addr: libc::in_addr {
            s_addr: u32::from(address).to_be(),
        },
        ..unset
    };
    // SAFETY: sockaddr_storage is a plain struct of integers and at least as large as sockaddr_in.
    let mut storage: sys::sockaddr_storage = unsafe { zeroed() };
    // SAFETY: the two structs do not overlap and the copy reads exactly one sockaddr_in.
    unsafe {
        ptr::copy_nonoverlapping(
            ptr::from_ref(&address).cast::<u8>(),
            ptr::from_mut(&mut storage).cast::<u8>(),
            size_of::<libc::sockaddr_in>(),
        );
    }
    storage
}

/// # Safety
/// `host` is a live host chiaki handed to the discovery callback.
unsafe fn console(host: &sys::ChiakiDiscoveryHost) -> Option<Console> {
    // SAFETY: the caller holds the contract above, and every call only reads the host.
    unsafe {
        Some(Console {
            address: text(host.host_addr)?,
            name: text(host.host_name).unwrap_or_default(),
            kind: Kind::of(sys::chiaki_discovery_host_is_ps5(
                ptr::from_ref(host).cast_mut(),
            )),
            state: state(host.state),
            running_app: text(host.running_app_name),
        })
    }
}

fn state(raw: sys::ChiakiDiscoveryHostState) -> State {
    match raw {
        sys::CHIAKI_DISCOVERY_HOST_STATE_READY => State::Ready,
        sys::CHIAKI_DISCOVERY_HOST_STATE_STANDBY => State::Standby,
        _ => State::Unknown,
    }
}

unsafe extern "C" fn changed(
    hosts: *mut sys::ChiakiDiscoveryHost,
    count: usize,
    user: *mut c_void,
) {
    // SAFETY: `user` is the `Callback` boxed in `start`, which lives until the service is dropped.
    let callback = unsafe { &mut *user.cast::<Callback>() };
    let consoles = (0..count)
        .filter_map(|index| {
            // SAFETY: chiaki passes `count` live hosts.
            unsafe { console(&*hosts.add(index)) }
        })
        .collect();
    (callback.0)(consoles);
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use std::net::Ipv4Addr;

    use super::{broadcast_of, socket_address, state, sys};
    use crate::console::State;

    #[test]
    fn every_discovery_state_has_its_own_variant() {
        assert_eq!(
            state(sys::CHIAKI_DISCOVERY_HOST_STATE_UNKNOWN),
            State::Unknown
        );
        assert_eq!(state(sys::CHIAKI_DISCOVERY_HOST_STATE_READY), State::Ready);
        assert_eq!(
            state(sys::CHIAKI_DISCOVERY_HOST_STATE_STANDBY),
            State::Standby
        );
    }

    #[test]
    fn discovery_pings_the_broadcast_address_of_each_network() {
        let home = broadcast_of(
            Ipv4Addr::new(192, 168, 2, 178),
            Ipv4Addr::new(255, 255, 255, 0),
        );
        assert_eq!(home, Ipv4Addr::new(192, 168, 2, 255));
        let storage = socket_address(home);
        // SAFETY: `socket_address` wrote one sockaddr_in into the storage.
        let address = unsafe { &*ptr::from_ref(&storage).cast::<libc::sockaddr_in>() };
        assert_eq!(i32::from(address.sin_family), libc::AF_INET);
        assert_eq!(Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)), home);
        assert_eq!(address.sin_port, 0, "the service picks the port");
    }
}
