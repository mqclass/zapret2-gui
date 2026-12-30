//! A broad route on an up tunnel is a warning, not proof that any particular
//! request uses it. Keep interface names and indices inside the backend.
use std::collections::BTreeSet;
use windows_sys::Win32::{
    NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
    Networking::WinSock::AF_UNSPEC,
};

fn tunnel_adapter(kind: u32, name: &str) -> bool {
    if kind == IF_TYPE_TUNNEL {
        return true;
    }
    name.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
        matches!(word.to_ascii_lowercase().as_str(),
            "happ" | "xray" | "wintun" | "wireguard" | "warp" | "openvpn" |
            "tailscale" | "tun" | "vpn" | "singbox")
    })
}

fn name(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

struct Table(*mut MIB_IPFORWARD_TABLE2);
impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: only created for a successful GetIpForwardTable2 allocation.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

/// Both address families, including the /1 routes used by some VPN clients.
/// None means the snapshot was incomplete; never treat it as permission to connect.
pub(crate) fn routes() -> Option<Vec<u32>> {
    let mut ptr = std::ptr::null_mut();
    // SAFETY: the OS fills the out pointer. Table owns the allocation until
    // the last access to its variable-length array (NumEntries rows).
    if unsafe { GetIpForwardTable2(AF_UNSPEC, &mut ptr) } != 0 || ptr.is_null() {
        return None;
    }
    let table = Table(ptr);
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table.0).Table).cast::<MIB_IPFORWARD_ROW2>(),
            (*table.0).NumEntries as usize,
        )
    };
    let indices: BTreeSet<_> = rows.iter()
        .filter(|r| !r.Loopback && r.DestinationPrefix.PrefixLength <= 1 && r.ValidLifetime != 0)
        .map(|r| r.InterfaceIndex).collect();
    let mut tunnels = Vec::new();
    for index in indices {
        let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
        // SAFETY: initialized query row with an index from the routing table.
        if unsafe { GetIfEntry2(&mut row) } != 0 {
            return None;
        }
        if row.OperStatus == IfOperStatusUp && (tunnel_adapter(row.Type, &name(&row.Description))
            || tunnel_adapter(row.Type, &name(&row.Alias))) {
            tunnels.push(index);
        }
    }
    Some(tunnels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_tunnel_names_without_treating_every_virtual_adapter_as_a_vpn() {
        for label in ["Happ Tunnel", "happ-xray", "Cloudflare WARP", "WireGuard Tunnel", "Wintun Userspace Tunnel"] {
            assert!(tunnel_adapter(IF_TYPE_PROP_VIRTUAL, label));
        }
        for label in ["Happy Ethernet", "Hyper-V Virtual Ethernet Adapter", "Broadband PPPoE"] {
            assert!(!tunnel_adapter(IF_TYPE_ETHERNET_CSMACD, label));
        }
        assert!(tunnel_adapter(IF_TYPE_TUNNEL, ""));
    }
}
