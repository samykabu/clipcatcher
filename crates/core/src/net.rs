//! Outbound address policy: feeds, pages and pictures come from untrusted
//! input, so the app only connects to public addresses. The check runs on the
//! literal address in a URL, on every redirect hop, and on what a host name
//! resolves to (the connection uses exactly the addresses that were checked,
//! so a second DNS answer cannot point it somewhere else).
//!
//! A public-looking address can still be this computer or the device next to
//! it: a network with global IPv6 gives every neighbour one. So an address of
//! one of this computer's adapters, or inside the network such an adapter is
//! directly connected to, is refused like a private one.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;

use crate::error::{Error, Result};

const BLOCKED: &str = "this address is on a private network";
const UNREADABLE: &str = "the network addresses of this computer could not be read just now; try again in a moment";

/// A host name led to no public address. Found in the source chain of the
/// `reqwest::Error` when [`PublicResolver`] refuses a name.
#[derive(Debug, thiserror::Error)]
#[error("this address is on a private network")]
pub struct PrivateAddress;

/// Which destinations a client may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkAccess {
    /// Public internet addresses only. Everything the app ships uses this.
    Public,
    /// Any address. For tests that run a server on this computer.
    Any,
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b)))
}

/// The IPv4 address carried inside an IPv6 one (mapped, compatible, NAT64, 6to4).
fn inner_v4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = v6.segments();
    let inner = |hi: u16, lo: u16| {
        let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
        Some(Ipv4Addr::new(a, b, c, d))
    };
    if (s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0)) || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return inner(s[6], s[7]);
    }
    if s[0] == 0x2002 {
        return inner(s[1], s[2]);
    }
    None
}

/// Whether `ip` is a public address. IPv6 forms that carry an IPv4 address
/// (mapped, compatible, NAT64, 6to4) are judged by the address inside.
pub fn is_public_ip(ip: IpAddr) -> bool {
    let v6 = match ip {
        IpAddr::V4(v4) => return public_v4(v4),
        IpAddr::V6(v6) => v6,
    };
    if v6 == Ipv6Addr::UNSPECIFIED || v6.is_loopback() || v6.is_multicast() {
        return false;
    }
    if let Some(v4) = inner_v4(v6) {
        return public_v4(v4);
    }
    let s = v6.segments();
    // fc00::/7 unique local, fe80::/10 link local, fec0::/10 site local.
    (s[0] & 0xfe00) != 0xfc00 && (s[0] & 0xff80) != 0xfe80
}

/// One address of a network adapter of this computer, with the length of the
/// prefix that the adapter reaches directly, without a router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAddress {
    pub ip: IpAddr,
    pub prefix: u8,
}

/// The shortest prefix that still counts as a neighbourhood. A tunnel or VPN
/// adapter can report prefix 0 or a few bits, meaning "everything goes through
/// here"; taking that literally would refuse the whole internet. No real
/// segment with global addresses is wider than these. The adapter's own
/// address is refused whatever its prefix.
const SHORTEST_V4: u8 = 16;
const SHORTEST_V6: u8 = 48;

impl LocalAddress {
    fn covers(&self, ip: IpAddr) -> bool {
        match (self.ip, ip) {
            (IpAddr::V4(own), IpAddr::V4(ip)) => {
                let near = (SHORTEST_V4..=32).contains(&self.prefix)
                    && (u32::from(own) ^ u32::from(ip)) >> (32 - u32::from(self.prefix)) == 0;
                own == ip || near
            }
            (IpAddr::V6(own), IpAddr::V6(ip)) => {
                let near = (SHORTEST_V6..=128).contains(&self.prefix)
                    && (u128::from(own) ^ u128::from(ip)) >> (128 - u32::from(self.prefix)) == 0;
                own == ip || near
            }
            _ => false,
        }
    }
}

/// Whether `ip` is one of `adapters` or lies in a network one of them is
/// directly connected to. An IPv4 address inside an IPv6 one counts too.
pub fn on_local_network(ip: IpAddr, adapters: &[LocalAddress]) -> bool {
    let inside = match ip {
        IpAddr::V6(v6) => inner_v4(v6).map(IpAddr::V4),
        IpAddr::V4(_) => None,
    };
    adapters.iter().any(|adapter| {
        let adapter = LocalAddress { ip: adapter.ip.to_canonical(), ..*adapter };
        adapter.covers(ip) || inside.is_some_and(|ip| adapter.covers(ip))
    })
}

#[cfg(windows)]
fn read_adapters() -> std::io::Result<Vec<LocalAddress>> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_FRIENDLY_NAME,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
    const SUCCESS: u32 = 0;
    const BUFFER_OVERFLOW: u32 = 111;
    const NO_DATA: u32 = 232;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut size = 16 * 1024u32;
    // The list can grow between two calls, so ask again a few times.
    for _ in 0..4 {
        // u64 units keep the buffer aligned for the structures.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `first` points to `size` writable bytes that live until the end of this block.
        let code = unsafe { GetAdaptersAddresses(u32::from(AF_UNSPEC.0), flags, None, Some(first), &mut size) };
        match code {
            SUCCESS => {}
            BUFFER_OVERFLOW => continue,
            NO_DATA => return Ok(Vec::new()),
            other => return Err(std::io::Error::from_raw_os_error(other as i32)),
        }
        let mut found = Vec::new();
        let mut adapter = first.cast_const();
        // SAFETY: on success Windows filled the buffer with linked lists whose
        // pointers stay inside it; each address is read by its own family.
        unsafe {
            while let Some(a) = adapter.as_ref() {
                let mut unicast = a.FirstUnicastAddress.cast_const();
                while let Some(u) = unicast.as_ref() {
                    let address = u.Address.lpSockaddr;
                    let ip = match address.as_ref().map(|address| address.sa_family) {
                        Some(AF_INET) => Some(IpAddr::from((*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr.to_ne_bytes())),
                        Some(AF_INET6) => Some(IpAddr::from((*address.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte)),
                        _ => None,
                    };
                    if let Some(ip) = ip {
                        found.push(LocalAddress { ip, prefix: u.OnLinkPrefixLength });
                    }
                    unicast = u.Next;
                }
                adapter = a.Next;
            }
        }
        return Ok(found);
    }
    Err(std::io::Error::other("the adapter list kept changing"))
}

#[cfg(unix)]
fn read_adapters() -> std::io::Result<Vec<LocalAddress>> {
    use nix::sys::socket::SockaddrStorage;
    fn ip(addr: SockaddrStorage) -> Option<IpAddr> {
        addr.as_sockaddr_in().map(|a| IpAddr::V4(a.ip()))
            .or_else(|| addr.as_sockaddr_in6().map(|a| IpAddr::V6(a.ip())))
    }
    Ok(nix::ifaddrs::getifaddrs()?.filter_map(|adapter| {
        let prefix = match adapter.netmask.and_then(ip) {
            Some(IpAddr::V4(mask)) => u32::from(mask).leading_ones(),
            Some(IpAddr::V6(mask)) => u128::from(mask).leading_ones(),
            None => 0,
        };
        Some(LocalAddress { ip: ip(adapter.address?)?, prefix: prefix as u8 })
    }).collect())
}

/// How long one reading of the adapters is used. Adapters come and go while
/// the app runs (VPN, Wi-Fi), so the list is never kept for long; a refresh of
/// many feeds still reads it once, not once per feed.
const ADAPTERS_FRESH: Duration = Duration::from_secs(2);

/// How old the last reading may be when Windows cannot be asked again. A
/// reading can fail for a moment while the network changes, and a refresh
/// that is under way should not fail for that. But the network that changed is
/// exactly the one an old list no longer describes, so past this age the list
/// is not trusted and requests are refused until Windows answers again.
const ADAPTERS_OLDEST: Duration = Duration::from_secs(30);

/// The last reading of the adapters and when it was made.
struct Adapters(Option<(Instant, Arc<[LocalAddress]>)>);

impl Adapters {
    /// The adapters at `now`. `read` is asked when the last reading is older
    /// than [`ADAPTERS_FRESH`]. When it fails, the last reading stays in force
    /// until it is [`ADAPTERS_OLDEST`] old; after that, and with no reading at
    /// all, the caller gets the error. Every later call asks `read` again, so
    /// the first reading that works ends the refusal.
    fn at(&mut self, now: Instant, read: impl FnOnce() -> std::io::Result<Vec<LocalAddress>>) -> std::io::Result<Arc<[LocalAddress]>> {
        let age = |at: &Instant| now.saturating_duration_since(*at);
        if let Some((_, list)) = self.0.as_ref().filter(|(at, _)| age(at) < ADAPTERS_FRESH) {
            return Ok(list.clone());
        }
        match read() {
            Ok(list) => {
                let list: Arc<[LocalAddress]> = list.into();
                self.0 = Some((now, list.clone()));
                Ok(list)
            }
            Err(error) => match self.0.as_ref().filter(|(at, _)| age(at) < ADAPTERS_OLDEST) {
                Some((_, list)) => Ok(list.clone()),
                None => {
                    self.0 = None;
                    Err(error)
                }
            },
        }
    }
}

/// The adapters of this computer, read at most every [`ADAPTERS_FRESH`].
/// With no list that is recent enough the caller gets the error and refuses
/// the request: a failed feed refresh is retried later, a request sent to a
/// neighbour is not undone.
fn local_addresses() -> std::io::Result<Arc<[LocalAddress]>> {
    static SEEN: Mutex<Adapters> = Mutex::new(Adapters(None));
    let mut seen = SEEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    seen.at(Instant::now(), read_adapters)
}

/// Whether the app may connect to `ip`: public, and neither this computer nor
/// a neighbour on one of its networks. The adapters are only read for an
/// address that passed the range rules.
fn may_connect(ip: IpAddr) -> std::io::Result<bool> {
    Ok(is_public_ip(ip) && !on_local_network(ip, &local_addresses()?))
}

/// Refuse URLs that are not HTTP(S) or that name a private address outright.
pub fn check_url(url: &Url) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::NotSupported("only http and https addresses are supported".into()));
    }
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    // The live Windows test owns one loopback HTTP fixture. Never allow other ports.
    #[cfg(debug_assertions)]
    if host == "127.0.0.1" && url.scheme() == "http"
        && url.port().is_some_and(|port| std::env::var("CF_PROBE_PORT").ok() == Some(port.to_string()))
        && std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--probe"))
        && matches!(crate::paths::profile(), Ok(Some(_)))
    {
        return Ok(());
    }
    let local_name = host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost");
    if local_name {
        return Err(Error::NotSupported(BLOCKED.into()));
    }
    match bare.parse::<IpAddr>().map(may_connect) {
        Ok(Ok(false)) => Err(Error::NotSupported(BLOCKED.into())),
        Ok(Err(_)) => Err(Error::NotSupported(UNREADABLE.into())),
        _ => Ok(()),
    }
}

/// Asks the system for the addresses of a name.
pub struct SystemDns;

impl Resolve for SystemDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Hands reqwest only the public addresses of a name that are not on this
/// computer's own networks. reqwest connects to exactly these, so what was
/// checked is what is connected to.
pub struct PublicResolver<R = SystemDns>(pub R);

impl<R: Resolve> Resolve for PublicResolver<R> {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.0.resolve(name);
        Box::pin(async move {
            let mut public = Vec::new();
            for address in lookup.await? {
                if may_connect(address.ip())? {
                    public.push(address);
                }
            }
            if public.is_empty() {
                return Err(PrivateAddress.into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// A bounded HTTP client that applies [`NetworkAccess`] to every request.
#[derive(Debug, Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    access: NetworkAccess,
}

impl HttpClient {
    /// Bounded redirects with the address re-checked on every hop, no cookies.
    pub fn new(access: NetworkAccess, max_redirects: usize) -> Result<Self> {
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= max_redirects {
                return attempt.error("too many redirects");
            }
            let allowed = match access {
                NetworkAccess::Public => check_url(attempt.url()).is_ok(),
                NetworkAccess::Any => matches!(attempt.url().scheme(), "http" | "https"),
            };
            if allowed {
                attempt.follow()
            } else {
                attempt.error("redirect to an address that is not allowed")
            }
        });
        let mut builder = reqwest::Client::builder()
            .redirect(policy)
            // Feed servers see this name in their logs.
            .user_agent(concat!("ClipCatcher/", env!("CARGO_PKG_VERSION")));
        if access == NetworkAccess::Public {
            builder = builder.no_proxy().dns_resolver(std::sync::Arc::new(PublicResolver(SystemDns)));
        }
        let inner = builder
            .build()
            .map_err(|e| Error::NotSupported(format!("http client build failed: {e}")))?;
        Ok(Self { inner, access })
    }

    /// Start a GET request, refusing a disallowed address before any traffic.
    pub fn get(&self, url: &str) -> Result<reqwest::RequestBuilder> {
        let url = Url::parse(url).map_err(|e| Error::NotSupported(format!("invalid address: {e}")))?;
        if self.access == NetworkAccess::Public {
            check_url(&url)?;
        }
        Ok(self.inner.get(url))
    }

    /// Wrap a specially built client (tests with their own transport limits).
    #[doc(hidden)]
    pub fn unrestricted(inner: reqwest::Client) -> Self {
        Self { inner, access: NetworkAccess::Any }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn review_public_ignores_proxy() {
        // Isolate proxy environment variables from other tests.
        if std::env::var_os("CF_PROXY_CHILD").is_some() {
            let client = HttpClient::new(NetworkAccess::Public, 3).unwrap();
            let _ = client.get("http://proxy-test.invalid/").unwrap()
                .timeout(std::time::Duration::from_secs(2)).send().await;
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("review_public_ignores_proxy").env("CF_PROXY_CHILD", "1")
            .env("HTTP_PROXY", format!("http://{}", listener.local_addr().unwrap()))
            .env_remove("NO_PROXY").status().unwrap();
        assert!(status.success());
        assert!(listener.accept().is_err());
    }

    #[test]
    fn private_and_special_addresses_are_not_public() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "0.0.0.0",
            "100.64.0.1", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "fd00::1",
            "fec0::1", "ff02::1", "::ffff:192.168.1.1", "::127.0.0.1", "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} must be blocked");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111", "::ffff:1.1.1.1"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} must be allowed");
        }
    }

    #[test]
    fn urls_naming_private_hosts_are_refused_in_every_spelling() {
        for url in [
            "http://127.0.0.1/feed", "http://2130706433/", "http://0x7f.1/", "http://[::1]/",
            "http://LOCALHOST./", "http://a.localhost/", "https://192.168.0.10/rss", "ftp://example.com/",
        ] {
            assert!(check_url(&Url::parse(url).unwrap()).is_err(), "{url}");
        }
        assert!(check_url(&Url::parse("https://example.com/feed").unwrap()).is_ok());
    }

    fn adapters(list: &[(&str, u8)]) -> Vec<LocalAddress> {
        list.iter().map(|(ip, prefix)| LocalAddress { ip: ip.parse().unwrap(), prefix: *prefix }).collect()
    }

    #[test]
    fn own_addresses_and_neighbours_are_local_even_when_they_look_public() {
        let home = adapters(&[("192.168.3.135", 24), ("2001:16a2:f6e2:ac00:c0a4:f2b3:32ac:e1eb", 64),
            ("203.0.113.10", 28), ("fe80::1", 64)]);
        for ip in [
            "2001:16a2:f6e2:ac00:c0a4:f2b3:32ac:e1eb", "2001:16a2:f6e2:ac00::1", "2001:16a2:f6e2:ac00:ffff:ffff:ffff:ffff",
            "203.0.113.10", "203.0.113.1", "203.0.113.15", "::ffff:203.0.113.1", "64:ff9b::cb00:7101", "2002:cb00:7101::1",
        ] {
            assert!(on_local_network(ip.parse().unwrap(), &home), "{ip} is here");
        }
        for ip in ["2001:16a2:f6e2:ac01::1", "2001:16a2:f6e3::1", "203.0.113.16", "203.0.114.10", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(!on_local_network(ip.parse().unwrap(), &home), "{ip} is elsewhere");
        }
    }

    #[test]
    fn a_tunnel_with_a_short_prefix_refuses_only_itself() {
        let tunnels = adapters(&[("198.51.100.7", 0), ("198.51.100.9", 8), ("2001:db8::7", 0), ("2001:db8:1::9", 32),
            ("192.0.2.1", 255), ("192.0.2.77", 32), ("2001:db8:5::1", 128)]);
        for ip in ["198.51.100.7", "198.51.100.9", "2001:db8::7", "2001:db8:1::9", "192.0.2.1", "192.0.2.77", "2001:db8:5::1"] {
            assert!(on_local_network(ip.parse().unwrap(), &tunnels), "{ip} is this computer");
        }
        for ip in ["198.51.100.8", "198.1.2.3", "1.1.1.1", "2001:db8::8", "2001:db8:1::1", "2606:4700:4700::1111",
            "192.0.2.2", "192.0.2.76", "2001:db8:5::2"] {
            assert!(!on_local_network(ip.parse().unwrap(), &tunnels), "{ip} is elsewhere");
        }
        let widest = adapters(&[("198.51.100.7", 16), ("2001:db8:1::9", 48)]);
        assert!(on_local_network("198.51.255.1".parse().unwrap(), &widest));
        assert!(!on_local_network("198.52.0.1".parse().unwrap(), &widest));
        assert!(on_local_network("2001:db8:1:ffff::1".parse().unwrap(), &widest));
        assert!(!on_local_network("2001:db8:2::1".parse().unwrap(), &widest));
    }

    #[test]
    fn an_old_adapter_list_is_not_used_for_ever_when_windows_cannot_be_asked() {
        let (start, lan) = (Instant::now(), adapters(&[("203.0.113.10", 28)]));
        let broken = || Err(std::io::Error::other("no adapters today"));
        let mut seen = Adapters(None);
        assert!(seen.at(start, broken).is_err(), "nothing to fall back on");
        assert_eq!(&*seen.at(start, || Ok(lan.clone())).unwrap(), &lan[..]);
        // A fresh list is used as it is, without asking again.
        let unasked = || -> std::io::Result<Vec<LocalAddress>> { panic!("asked too soon") };
        assert_eq!(&*seen.at(start + ADAPTERS_FRESH - Duration::from_millis(1), unasked).unwrap(), &lan[..]);
        // A short failure keeps the last list.
        assert_eq!(&*seen.at(start + ADAPTERS_FRESH, broken).unwrap(), &lan[..]);
        assert_eq!(&*seen.at(start + ADAPTERS_OLDEST - Duration::from_millis(1), broken).unwrap(), &lan[..]);
        // A long one does not: the request is refused, not guessed.
        assert!(seen.at(start + ADAPTERS_OLDEST, broken).is_err(), "an old list must not stay in force");
        assert!(seen.at(start + ADAPTERS_OLDEST * 100, broken).is_err());
        // The first reading that works ends the refusal, with the new network.
        let moved = adapters(&[("198.51.100.7", 24)]);
        let later = start + ADAPTERS_OLDEST * 101;
        assert_eq!(&*seen.at(later, || Ok(moved.clone())).unwrap(), &moved[..]);
        assert_eq!(&*seen.at(later + ADAPTERS_FRESH, broken).unwrap(), &moved[..]);
        // A list that worked again counts from that reading, not from the first one.
        assert_eq!(&*seen.at(later + ADAPTERS_FRESH, || Ok(lan.clone())).unwrap(), &lan[..]);
        assert_eq!(&*seen.at(later + ADAPTERS_OLDEST, broken).unwrap(), &lan[..]);
    }

    #[test]
    fn without_adapters_nothing_is_local() {
        for ip in ["1.1.1.1", "192.168.1.1", "2606:4700:4700::1111", "::1"] {
            assert!(!on_local_network(ip.parse().unwrap(), &[]), "{ip}");
        }
    }

    /// The real adapters of this computer, through the same path the app uses.
    #[cfg(windows)]
    #[tokio::test]
    async fn every_address_of_this_computer_is_refused_by_name_and_by_number() {
        let own = local_addresses().unwrap();
        assert!(!own.is_empty(), "this computer has adapters");
        for adapter in own.iter() {
            assert!(!may_connect(adapter.ip).unwrap(), "{adapter:?}");
            let host = match adapter.ip {
                IpAddr::V4(ip) => ip.to_string(),
                IpAddr::V6(ip) => format!("[{ip}]"),
            };
            assert!(check_url(&Url::parse(&format!("http://{host}/")).unwrap()).is_err(), "{host}");
        }
        let name: Name = std::env::var("COMPUTERNAME").unwrap().parse().unwrap();
        assert!(PublicResolver(SystemDns).resolve(name).await.is_err());
        assert!(may_connect("1.1.1.1".parse().unwrap()).unwrap());
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_this_computer_is_refused() {
        let name: Name = "localhost".parse().unwrap();
        assert!(PublicResolver(SystemDns).resolve(name).await.is_err());
        let client = HttpClient::new(NetworkAccess::Public, 3).unwrap();
        assert!(client.get("http://127.0.0.1:1/").is_err());
    }
}
