use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use symphony_core::domain::NodeId;
use symphony_core::protocol::{MdnsTxtRecord, MDNS_SERVICE_TYPE};
use tracing::{debug, info, warn};

use crate::DiscoveredPeer;

/// Discovers the host's primary outbound LAN IPv4 address using a zero-packet UDP routing table lookup.
/// Falls back to `127.0.0.1` when offline.
pub fn detect_primary_lan_ip() -> IpAddr {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        // TEST-NET-1 / Cloudflare IP; UDP `connect` sends zero network packets and purely queries kernel routing.
        if sock.connect("1.1.1.1:80").is_ok() {
            if let Ok(local_addr) = sock.local_addr() {
                if !local_addr.ip().is_unspecified() && !local_addr.ip().is_loopback() {
                    return local_addr.ip();
                }
            }
        }
    }
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

#[derive(Debug, Clone)]
struct DiscoveredEntry {
    txt: MdnsTxtRecord,
    addresses: Vec<SocketAddr>,
    updated_at: DateTime<Utc>,
}

/// Pure-Rust `_symphony._tcp.local.` mDNS-SD advertiser and browser (`PLAN.md` §4.1).
///
/// Only broadcasts minimal pre-authentication TXT records (`node_id`, `protocol_version`, `mesh_fingerprint`).
/// Gracefully degrades to static/manual peer discovery if multicast UDP is unavailable in restricted sandboxes.
pub struct MdnsDiscoveryService {
    local_node_id: NodeId,
    mesh_port: u16,
    daemon: Mutex<Option<ServiceDaemon>>,
    entries: Arc<Mutex<BTreeMap<NodeId, DiscoveredEntry>>>,
}

impl MdnsDiscoveryService {
    pub fn start(txt: MdnsTxtRecord, mesh_port: u16, enabled: bool) -> Self {
        let local_node_id = txt.node_id.clone();
        let entries: Arc<Mutex<BTreeMap<NodeId, DiscoveredEntry>>> =
            Arc::new(Mutex::new(BTreeMap::new()));

        if !enabled {
            return Self {
                local_node_id,
                mesh_port,
                daemon: Mutex::new(None),
                entries,
            };
        }

        let daemon = match ServiceDaemon::new() {
            Ok(d) => d,
            Err(err) => {
                warn!(
                    error = %err,
                    "mDNS multicast daemon unavailable; continuing with static/manual peer discovery"
                );
                return Self {
                    local_node_id,
                    mesh_port,
                    daemon: Mutex::new(None),
                    entries,
                };
            }
        };

        if let Err(err) = register_txt_service(&daemon, &txt, mesh_port) {
            warn!(error = %err, "mDNS service registration failed; continuing without multicast advertisement");
        } else {
            info!(
                node_id = %local_node_id,
                service = MDNS_SERVICE_TYPE,
                port = mesh_port,
                "advertising anonymous Symphony presence over mDNS"
            );
        }

        match daemon.browse(MDNS_SERVICE_TYPE) {
            Ok(receiver) => {
                let entries_bg = entries.clone();
                let self_id = local_node_id.clone();
                tokio::spawn(async move {
                    while let Ok(event) = receiver.recv_async().await {
                        match event {
                            ServiceEvent::ServiceResolved(info) => {
                                let mut pairs = BTreeMap::new();
                                for prop in info.get_properties().iter() {
                                    pairs
                                        .insert(prop.key().to_string(), prop.val_str().to_string());
                                }
                                let Ok(parsed_txt) = MdnsTxtRecord::from_txt_pairs(&pairs) else {
                                    debug!("ignoring mDNS service with invalid or non-minimal TXT record");
                                    continue;
                                };
                                if parsed_txt.node_id == self_id {
                                    continue;
                                }

                                let port = info.get_port();
                                let mut addrs: Vec<SocketAddr> = info
                                    .get_addresses()
                                    .iter()
                                    .copied()
                                    .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
                                    .map(|ip| SocketAddr::new(ip, port))
                                    .collect();
                                // Symphony's mesh listener binds IPv4 (`0.0.0.0`), so if any IPv4
                                // LAN address is present, drop IPv6 addresses to avoid 4s SYN_SENT stalls.
                                if addrs.iter().any(|a| a.is_ipv4()) {
                                    addrs.retain(|a| a.is_ipv4());
                                }
                                addrs.sort();
                                addrs.dedup();

                                if !addrs.is_empty() {
                                    if let Ok(mut guard) = entries_bg.lock() {
                                        guard.insert(
                                            parsed_txt.node_id.clone(),
                                            DiscoveredEntry {
                                                txt: parsed_txt,
                                                addresses: addrs,
                                                updated_at: Utc::now(),
                                            },
                                        );
                                    }
                                }
                            }
                            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                                if let Some(instance) = fullname.split('.').next() {
                                    if let Ok(id) = NodeId::new(instance) {
                                        if let Ok(mut guard) = entries_bg.lock() {
                                            guard.remove(&id);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
            Err(err) => {
                warn!(error = %err, "mDNS browse subscription failed");
            }
        }

        Self {
            local_node_id,
            mesh_port,
            daemon: Mutex::new(Some(daemon)),
            entries,
        }
    }

    pub fn local_node_id(&self) -> &NodeId {
        &self.local_node_id
    }

    /// Re-registers the local mDNS TXT record when `mesh_fingerprint` changes after pairing into a mesh.
    pub fn update_advertisement(&self, txt: &MdnsTxtRecord) {
        if let Ok(guard) = self.daemon.lock() {
            if let Some(ref daemon) = *guard {
                if let Err(err) = register_txt_service(daemon, txt, self.mesh_port) {
                    warn!(error = %err, "failed updating mDNS TXT advertisement");
                }
            }
        }
    }

    /// Injects or updates a synthetic/manual mDNS discovery entry (useful for deterministic tests).
    pub fn inject_discovered_peer(&self, txt: MdnsTxtRecord, addresses: Vec<SocketAddr>) {
        if txt.node_id == self.local_node_id {
            return;
        }
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert(
                txt.node_id.clone(),
                DiscoveredEntry {
                    txt,
                    addresses,
                    updated_at: Utc::now(),
                },
            );
        }
    }

    pub fn snapshot(&self, is_paired: impl Fn(&NodeId, &str) -> bool) -> Vec<DiscoveredPeer> {
        let Ok(guard) = self.entries.lock() else {
            return Vec::new();
        };
        guard
            .values()
            .map(|entry| {
                let _ = entry.updated_at;
                DiscoveredPeer {
                    paired: is_paired(&entry.txt.node_id, &entry.txt.mesh_fingerprint),
                    txt: entry.txt.clone(),
                    addresses: entry.addresses.clone(),
                }
            })
            .collect()
    }

    pub fn shutdown(&self) {
        let daemon = self.daemon.lock().ok().and_then(|mut guard| guard.take());
        let Some(daemon) = daemon else {
            return;
        };

        let status_rx = match daemon.shutdown() {
            Ok(rx) => rx,
            Err(mdns_sd::Error::Again) => {
                std::thread::sleep(Duration::from_millis(20));
                match daemon.shutdown() {
                    Ok(rx) => rx,
                    Err(err) => {
                        debug!(error = %err, "mDNS daemon shutdown retry failed");
                        return;
                    }
                }
            }
            Err(err) => {
                debug!(error = %err, "mDNS daemon shutdown returned error");
                return;
            }
        };

        // Keep `status_rx` alive until `mdns-sd`'s daemon thread acknowledges shutdown.
        // Dropping the receiver immediately causes `mdns-sd` to log an error:
        // `exit: failed to send response of shutdown: sending on a closed channel`.
        if status_rx.recv_timeout(Duration::from_millis(500)).is_err()
            && !status_rx.is_disconnected()
        {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = status_rx.recv_async().await;
                });
            }
        }
    }
}

fn register_txt_service(
    daemon: &ServiceDaemon,
    txt: &MdnsTxtRecord,
    mesh_port: u16,
) -> std::result::Result<(), String> {
    let props: HashMap<String, String> = txt.to_txt_pairs().into_iter().collect();
    // Use anonymous `<node_id>.local.` host label so the OS computer hostname is never broadcast in cleartext.
    let anon_host = format!("{}.local.", txt.node_id.as_str());
    let lan_ip = detect_primary_lan_ip();
    let info = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        txt.node_id.as_str(),
        &anon_host,
        lan_ip,
        mesh_port,
        Some(props),
    )
    .map_err(|e| e.to_string())?
    .enable_addr_auto();

    daemon.register(info).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::protocol::PROTOCOL_VERSION;

    #[tokio::test]
    async fn mdns_shutdown_waits_for_daemon_ack_and_is_idempotent() {
        let txt = MdnsTxtRecord {
            node_id: NodeId::new("mdns-shutdown-test-node").unwrap(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            mesh_fingerprint: "0123456789abcdef".to_string(),
        };
        let svc = MdnsDiscoveryService::start(txt, 0, true);
        svc.shutdown();
        // Second call must be a clean no-op once the daemon handle has been taken.
        svc.shutdown();
        assert!(svc.daemon.lock().unwrap().is_none());
    }
}
