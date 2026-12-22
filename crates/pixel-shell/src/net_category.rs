//! What Windows calls the network of an address: private (home), domain or
//! public (café, hotel, university). «Enviar al teléfono» only opens on a
//! network Windows itself marks as private, not just on a `192.168.x.x` address
//! (public Wi-Fi hands those out too).
//!
//! The adapter that owns the address comes from `GetAdaptersAddresses`; its
//! network category from `INetworkListManager`. Anything that cannot be told is
//! treated as public.

use std::net::Ipv4Addr;

use windows::{
    Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::IpHelper::{
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Networking::NetworkListManager::{
            INetworkListManager, NLM_NETWORK_CATEGORY, NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED,
            NLM_NETWORK_CATEGORY_PRIVATE, NetworkListManager,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    },
    core::GUID,
};

/// Whether a network of this category may serve the phone page.
#[must_use]
pub fn category_allows(category: NLM_NETWORK_CATEGORY) -> bool {
    category == NLM_NETWORK_CATEGORY_PRIVATE
        || category == NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED
}

/// The `{GUID}` of the adapter that owns `ip`.
fn adapter_of(ip: Ipv4Addr) -> Option<GUID> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    let mut buffer: Vec<u8>;
    loop {
        buffer = vec![0u8; size as usize];
        // SAFETY: the buffer is `size` bytes long; Windows writes a linked list into it.
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET.0),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &raw mut size,
            )
        };
        if status == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if status != ERROR_SUCCESS.0 {
            return None;
        }
        break;
    }
    let mut adapter = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: walks the list Windows built inside `buffer`, which outlives the loop.
    unsafe {
        while !adapter.is_null() {
            let mut unicast = (*adapter).FirstUnicastAddress;
            while !unicast.is_null() {
                let socket = (*unicast).Address.lpSockaddr;
                if !socket.is_null() && (*socket).sa_family == AF_INET {
                    let v4 = &*socket.cast::<SOCKADDR_IN>();
                    if Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr)) == ip {
                        let name = (*adapter).AdapterName.to_string().ok()?;
                        return GUID::try_from(name.trim_matches(|c| c == '{' || c == '}')).ok();
                    }
                }
                unicast = (*unicast).Next;
            }
            adapter = (*adapter).Next;
        }
    }
    None
}

/// Asks Windows (on a fresh thread, so the caller's COM mode does not matter)
/// whether the network of `ip` is private or a domain. Unknown means no.
#[must_use]
pub fn is_private_network(ip: Ipv4Addr) -> bool {
    std::thread::Builder::new()
        .name("pixel-isla-net-category".into())
        .spawn(move || check(ip))
        .ok()
        .and_then(|handle| handle.join().ok())
        .unwrap_or(false)
}

fn check(ip: Ipv4Addr) -> bool {
    let Some(adapter) = adapter_of(ip) else {
        return false;
    };
    // SAFETY: COM is started on this thread and ended after every object is dropped.
    unsafe {
        let started = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let allowed = (|| -> windows::core::Result<bool> {
            let manager: INetworkListManager =
                CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let connections = manager.GetNetworkConnections()?;
            let mut found = false;
            loop {
                let mut slot = [None];
                let mut fetched = 0u32;
                connections.Next(&mut slot, Some(&raw mut fetched))?;
                let Some(connection) = slot[0].take() else {
                    break;
                };
                if connection.GetAdapterId()? != adapter {
                    continue;
                }
                // A connection of the adapter that is not connected is not the one in use.
                if !connection.IsConnected()?.as_bool() {
                    continue;
                }
                if !category_allows(connection.GetNetwork()?.GetCategory()?) {
                    // One public network on the adapter is enough to refuse.
                    return Ok(false);
                }
                found = true;
            }
            Ok(found)
        })()
        .unwrap_or(false);
        if started {
            CoUninitialize();
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Networking::NetworkListManager::NLM_NETWORK_CATEGORY_PUBLIC;

    #[test]
    fn only_private_and_domain_networks_are_allowed() {
        assert!(category_allows(NLM_NETWORK_CATEGORY_PRIVATE));
        assert!(category_allows(NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED));
        assert!(!category_allows(NLM_NETWORK_CATEGORY_PUBLIC));
    }

    #[test]
    fn an_address_that_no_adapter_owns_is_never_private() {
        assert!(adapter_of(Ipv4Addr::new(203, 0, 113, 77)).is_none());
        assert!(!is_private_network(Ipv4Addr::new(203, 0, 113, 77)));
    }
}
